use std::convert::Infallible;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::config::Config;
use crate::container::private_dir;

const PUBLIC: &str = "https://home.example.test";
const BOAT: &str = "https://origin.example.test";
const PAGE_STREAM: &str =
    "/api/owner-page-files/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA/stall.css";
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const THIRD: &str = "cccccccccccccccccccccccccccccccc";

struct Fixture {
    temp: TempDir,
    home: SocketAddr,
    fake_home: JoinHandle<()>,
    stream: Arc<Notify>,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        private_dir(&root.join("data")).unwrap();
        private_dir(&root.join("state")).unwrap();
        write(root, "runtime.token", TOKEN, 0o600);
        write(root, "vault.key", "synthetic key", 0o600);
        write(
            root,
            "home.env",
            &format!(
                "OMB_CLOUD_ROLE=home\nOMB_CLOUD_MACHINE_ID=4477f563-5d14-4fd0-b512-9327938feedf\n\
            OMB_CLOUD_ADMIN_URL=https://admin.example.test\nOMB_CLOUD_BOOTSTRAP_SECRET={TOKEN}\n\
            OMB_PUBLIC_URL={PUBLIC}\n"
            ),
            0o600,
        );
        write(
            root,
            "docker",
            include_str!("../tests/fixtures/docker.py"),
            0o700,
        );
        write(
            root,
            "vault",
            include_str!("../tests/fixtures/vault.py"),
            0o700,
        );
        write(
            root,
            "runtime.json",
            &json!({
                "publicOrigin": PUBLIC, "boatOrigin": BOAT, "dataDir": root.join("data"),
                "stateDir": root.join("state"), "runtimeTokenFile": root.join("runtime.token"),
                "homeEnvFile": root.join("home.env"), "vaultKeyFile": root.join("vault.key"),
                "vaultBin": root.join("vault"),
            })
            .to_string(),
            0o600,
        );

        let listener = listener().await;
        let home = listener.local_addr().unwrap();
        let stream = Arc::new(Notify::new());
        let release = stream.clone();
        let fake_home = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let release = release.clone();
                tokio::spawn(async move {
                    let service = service_fn(|request| fake_home(request, release.clone()));
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .with_upgrades()
                        .await;
                });
            }
        });
        Self {
            temp,
            home,
            fake_home,
            stream,
        }
    }

    async fn start(&self) -> Running {
        let root = self.temp.path();
        let config = Config::load(&root.join("runtime.json")).unwrap();
        let docker = root.join("docker");
        let home = self.home;
        let (ready, receipt) = tokio::sync::oneshot::channel();
        let serve = tokio::spawn(async move {
            crate::serve(
                config,
                (Ipv4Addr::LOCALHOST, 0).into(),
                home,
                &docker,
                move |address| {
                    ready.send(address).unwrap();
                    Ok(())
                },
            )
            .await
            .unwrap()
        });
        let address = timeout(Duration::from_secs(8), receipt)
            .await
            .unwrap()
            .unwrap();
        Running {
            address,
            serve,
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    async fn assert_start_is_idempotent(&self, existing: &Running) {
        let config = Config::load(&self.temp.path().join("runtime.json")).unwrap();
        crate::serve(
            config,
            existing.address,
            self.home,
            &self.temp.path().join("docker"),
            |address| {
                assert_eq!(address, existing.address);
                Ok(())
            },
        )
        .await
        .unwrap();
    }

    fn trace(&self, name: &str) -> String {
        fs::read_to_string(self.temp.path().join(name)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.fake_home.abort();
    }
}

struct Running {
    address: SocketAddr,
    serve: JoinHandle<()>,
    client: Client<HttpConnector, Full<Bytes>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.serve.abort();
    }
}

impl Running {
    fn request(&self, method: Method, path: &str) -> hyper::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address))
    }

    async fn send(
        &self,
        request: hyper::http::request::Builder,
        bytes: Bytes,
    ) -> Response<Incoming> {
        timeout(
            Duration::from_secs(8),
            self.client.request(request.body(Full::new(bytes)).unwrap()),
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn native(&self, allow: bool) -> StatusCode {
        let request = self
            .request(Method::POST, "/api/cloud/power/sleep?idleMinutes=10")
            .header("x-omb-runtime", TOKEN)
            .header("accept-encoding", "gzip")
            .header("x-test-consent", if allow { "yes" } else { "no" });
        let response = self.send(request, Bytes::from_static(b"{}")).await;
        let status = response.status();
        let _ = body(response).await;
        status
    }

    async fn internal(
        &self,
        method: Method,
        route: &str,
        lease: &str,
        value: Value,
    ) -> Response<Incoming> {
        let request = self
            .request(method, route)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-omb-lease", lease);
        self.send(request, Bytes::from(value.to_string())).await
    }

    async fn prepare(
        &self,
        lease: &str,
        generation: u64,
        parent: Value,
        lifetime: u64,
    ) -> Response<Incoming> {
        self.internal(Method::POST, "/_omb/prepare", lease, json!({
            "lease": lease, "generation": generation, "parentSha256": parent, "expiresAt": now() + lifetime,
        })).await
    }

    async fn health(&self) -> StatusCode {
        let request = self
            .request(Method::GET, "/api/health")
            .header("x-omb-runtime", TOKEN);
        let response = self.send(request, Bytes::new()).await;
        let status = response.status();
        let _ = body(response).await;
        status
    }

    async fn thaw(&self, lease: &str) -> StatusCode {
        let response = self
            .internal(Method::POST, "/_omb/thaw", lease, json!({"lease": lease}))
            .await;
        let status = response.status();
        let _ = body(response).await;
        status
    }
}

async fn listener() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap()
}

fn write(root: &Path, name: &str, value: &str, mode: u32) {
    let path = root.join(name);
    fs::write(&path, value).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

async fn body(response: Response<Incoming>) -> Bytes {
    timeout(Duration::from_secs(5), response.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes()
}

async fn fake_home(
    mut request: Request<Incoming>,
    stream: Arc<Notify>,
) -> Result<Response<http_body_util::combinators::UnsyncBoxBody<Bytes, Infallible>>, Infallible> {
    let response = match request.uri().path() {
        "/api/cloud/power/sleep" => {
            assert_eq!(
                request.uri().path_and_query().unwrap(),
                "/api/cloud/power/sleep?idleMinutes=10"
            );
            assert_eq!(request.headers()["accept-encoding"], "identity");
            assert_eq!(request.headers()["host"], "home.example.test");
            let allow = request
                .headers()
                .get("x-test-consent")
                .is_some_and(|value| value == "yes");
            assert_eq!(
                request.into_body().collect().await.unwrap().to_bytes(),
                "{}"
            );
            Response::builder()
                .status(if allow { 200 } else { 409 })
                .body(
                    Full::new(Bytes::from(
                        json!({"ok": allow, "nextDueAt": null}).to_string(),
                    ))
                    .boxed_unsync(),
                )
                .unwrap()
        }
        "/stream" | PAGE_STREAM => {
            let frames = futures_util::stream::unfold((0, stream), |(state, stream)| async move {
                match state {
                    0 => Some((Ok(Frame::data(Bytes::from_static(b"first"))), (1, stream))),
                    1 => {
                        stream.notified().await;
                        Some((Ok(Frame::data(Bytes::from_static(b"second"))), (2, stream)))
                    }
                    _ => None,
                }
            });
            Response::new(StreamBody::new(frames).boxed_unsync())
        }
        "/socket" => {
            assert_eq!(request.headers()["origin"], PUBLIC);
            let upgrade = hyper::upgrade::on(&mut request);
            tokio::spawn(async move {
                let mut socket = TokioIo::new(upgrade.await.unwrap());
                let mut message = [0; 7];
                socket.read_exact(&mut message).await.unwrap();
                assert_eq!(message, [0x81, 0x81, 0xf0, 0, 0, 0, 0x91]);
                socket.write_all(&[0x81, 1, b'a']).await.unwrap();
                let _ = socket.read_u8().await;
            });
            Response::builder()
                .status(101)
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
                .body(Full::new(Bytes::new()).boxed_unsync())
                .unwrap()
        }
        _ => {
            let (parts, payload) = request.into_parts();
            let headers = parts
                .headers
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), value.to_str().unwrap().to_owned()))
                .collect::<std::collections::BTreeMap<_, _>>();
            let value = json!({
                "target": parts.uri.to_string(),
                "headers": headers,
                "body": String::from_utf8(payload.collect().await.unwrap().to_bytes().to_vec()).unwrap(),
            });
            Response::builder()
                .header("set-cookie", "a=1; Secure")
                .header("set-cookie", "b=2; Secure")
                .body(Full::new(Bytes::from(value.to_string())).boxed_unsync())
                .unwrap()
        }
    };
    Ok(response)
}

#[tokio::test]
async fn authenticated_proxy_preserves_target_cookie_and_body_and_replaces_trust_headers() {
    let fixture = Fixture::new().await;
    let app = fixture.start().await;
    let request = app.request(Method::GET, "/api/health");
    assert_eq!(
        app.send(request, Bytes::new()).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let request = app
        .request(Method::GET, "/_omb/archive")
        .header("x-omb-runtime", TOKEN);
    assert_eq!(
        app.send(request, Bytes::new()).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let request = app
        .request(Method::GET, "/api/health")
        .header("x-omb-runtime", TOKEN)
        .header("origin", "https://foreign.example.test");
    assert_eq!(
        app.send(request, Bytes::new()).await.status(),
        StatusCode::FORBIDDEN
    );

    let request = app
        .request(Method::POST, "/api/test%2Fname?b=%26&a=1")
        .header("x-omb-runtime", TOKEN)
        .header("host", "untrusted.example.test")
        .header("origin", BOAT)
        .header("forwarded", "for=192.0.2.1;proto=http")
        .header("fly-client-ip", "192.0.2.1")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("x-forwarded-host", "untrusted.example.test")
        .header("x-forwarded-proto", "http")
        .header("cookie", "_port_auth=synthetic; session=home")
        .header("cookie", "second=cookie")
        .header("connection", "x-hop-guard")
        .header("x-hop-guard", "synthetic");
    let response = app
        .send(request, Bytes::from_static(b"{\"unmodified\":true}"))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<_> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .collect();
    assert_eq!(cookies, ["a=1; Secure", "b=2; Secure"]);
    let value: Value = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(value["target"], "/api/test%2Fname?b=%26&a=1");
    assert_eq!(value["body"], "{\"unmodified\":true}");
    assert_eq!(value["headers"]["host"], "home.example.test");
    assert_eq!(value["headers"]["origin"], PUBLIC);
    assert_eq!(value["headers"]["x-forwarded-host"], "home.example.test");
    assert_eq!(value["headers"]["x-forwarded-proto"], "https");
    assert_eq!(value["headers"]["cookie"], "session=home; second=cookie");
    for name in [
        "x-omb-runtime",
        "authorization",
        "forwarded",
        "fly-client-ip",
        "x-hop-guard",
    ] {
        assert!(value["headers"].get(name).is_none());
    }
}

#[tokio::test]
async fn page_grant_hop_preserves_only_the_opaque_file_origin() {
    let fixture = Fixture::new().await;
    let app = fixture.start().await;
    let file = format!(
        "/api/owner-page-files/{}/nested/my%20file.css?v=1",
        "A".repeat(43)
    );
    let view = format!("/api/published-pages/{}/", "a".repeat(32));

    for (method, path, origin, site, status) in [
        (Method::GET, file.as_str(), "null", PUBLIC, StatusCode::OK),
        (Method::GET, view.as_str(), BOAT, PUBLIC, StatusCode::OK),
        (
            Method::GET,
            view.as_str(),
            "null",
            PUBLIC,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            file.as_str(),
            "null",
            BOAT,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::OPTIONS,
            file.as_str(),
            "null",
            PUBLIC,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            "/api/health",
            "null",
            PUBLIC,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            "/api/owner-page-files/short/a.css",
            "null",
            PUBLIC,
            StatusCode::FORBIDDEN,
        ),
    ] {
        let response = app
            .send(
                app.request(method, path)
                    .header("x-omb-runtime", TOKEN)
                    .header("x-omb-page-origin", site)
                    .header("origin", origin)
                    .header("authorization", "Bearer synthetic-personal")
                    .header("cookie", "_port_auth=synthetic; omb_owner_page=read"),
                Bytes::new(),
            )
            .await;
        assert_eq!(response.status(), status, "{path}");
        if status != StatusCode::OK {
            continue;
        }
        assert_eq!(response.headers()["x-omb-page-origin"], PUBLIC);
        let received: Value = serde_json::from_slice(&body(response).await).unwrap();
        assert_eq!(received["target"], path);
        assert_eq!(received["headers"]["host"], "home.example.test");
        assert!(received["headers"]["x-omb-page-origin"].is_null());
        if path == file {
            assert_eq!(received["headers"]["origin"], "null");
            assert!(received["headers"]["authorization"].is_null());
            assert!(received["headers"]["cookie"].is_null());
        } else {
            assert_eq!(received["headers"]["origin"], PUBLIC);
            assert_eq!(received["headers"]["cookie"], "omb_owner_page=read");
        }
    }

    for request in [
        app.request(Method::GET, &file)
            .header("x-omb-runtime", TOKEN)
            .header("origin", "null"),
        app.request(Method::GET, &file)
            .header("x-omb-page-origin", PUBLIC)
            .header("origin", "null"),
        app.request(
            Method::GET,
            &format!("/api/owner-page-files/{}/%2e%2e/health", "A".repeat(43)),
        )
        .header("x-omb-runtime", TOKEN)
        .header("x-omb-page-origin", PUBLIC)
        .header("origin", "null"),
    ] {
        let response = app.send(request, Bytes::new()).await;
        assert!(matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ));
    }
}

#[tokio::test]
async fn disconnected_page_body_releases_native_sleep_guard() {
    let fixture = Fixture::new().await;
    let app = fixture.start().await;
    let request = app
        .request(Method::GET, PAGE_STREAM)
        .header("x-omb-runtime", TOKEN)
        .header("x-omb-page-origin", PUBLIC)
        .header("origin", "null");
    let response = app.send(request, Bytes::new()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let first = timeout(Duration::from_secs(2), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.into_data().unwrap(), "first");
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
    drop(body);
    timeout(Duration::from_secs(2), async {
        while app.native(true).await == StatusCode::CONFLICT {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("disconnect must release the runtime read guard");
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn streams_and_upgrades_hold_off_native_sleep() {
    let fixture = Fixture::new().await;
    let app = fixture.start().await;
    let request = app
        .request(Method::GET, "/stream")
        .header("x-omb-runtime", TOKEN);
    let mut response = app.send(request, Bytes::new()).await.into_body();
    let first = timeout(Duration::from_secs(2), response.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.into_data().unwrap(), "first");
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
    fixture.stream.notify_one();
    assert_eq!(response.collect().await.unwrap().to_bytes(), "second");

    let request = app
        .request(Method::GET, "/socket")
        .header("x-omb-runtime", TOKEN)
        .header("origin", BOAT)
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("sec-websocket-version", "13");
    let mut response = app.send(request, Bytes::new()).await;
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        response.headers()["sec-websocket-accept"],
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    let mut socket = TokioIo::new(hyper::upgrade::on(&mut response).await.unwrap());
    socket
        .write_all(&[0x81, 0x81, 0xf0, 0, 0, 0, 0x91])
        .await
        .unwrap();
    let mut echo = [0; 3];
    timeout(Duration::from_secs(2), socket.read_exact(&mut echo))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(echo, [0x81, 1, b'a']);
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
}

#[tokio::test]
async fn freeze_survives_supervisor_restart_and_generation_retry_uses_fresh_capture() {
    let fixture = Fixture::new().await;
    let app = fixture.start().await;
    assert_eq!(
        app.prepare(FIRST, 1, Value::Null, 20_000).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(app.native(false).await, StatusCode::CONFLICT);
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(app.native(true).await, StatusCode::OK);
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    let response = app.prepare(FIRST, 1, Value::Null, 20_000).await;
    assert_eq!(response.status(), StatusCode::OK);
    let receipt: Value = serde_json::from_slice(&body(response).await).unwrap();
    fixture.assert_start_is_idempotent(&app).await;
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    assert_eq!(receipt["generation"], 1);
    assert_eq!(receipt["lease"], FIRST);

    fixture.interrupt(app).await;
    let restarted = fixture.start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    let replay = restarted.internal(Method::POST, "/_omb/prepare", FIRST, json!({
        "lease": FIRST, "generation": 1, "parentSha256": null, "expiresAt": receipt["expiresAt"],
    })).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body(replay).await).unwrap(),
        receipt
    );
    let head = restarted
        .internal(Method::HEAD, "/_omb/archive", FIRST, Value::Null)
        .await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(
        head.headers()[header::CONTENT_LENGTH],
        receipt["bytes"].as_u64().unwrap().to_string()
    );
    assert!(body(head).await.is_empty());
    assert_eq!(restarted.thaw(SECOND).await, StatusCode::CONFLICT);
    let archive = restarted
        .internal(Method::GET, "/_omb/archive", FIRST, Value::Null)
        .await;
    assert_eq!(archive.status(), StatusCode::OK);
    assert_eq!(
        body(archive).await,
        format!("synthetic ciphertext 1 {FIRST}")
    );
    assert_eq!(restarted.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(restarted.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(restarted.health().await, StatusCode::OK);

    let parent = receipt["sha256"].clone();
    assert_eq!(restarted.native(true).await, StatusCode::OK);
    assert_eq!(
        restarted
            .prepare(SECOND, 2, parent.clone(), 20_000)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(restarted.thaw(SECOND).await, StatusCode::OK);
    assert_eq!(
        restarted
            .prepare(THIRD, 2, parent.clone(), 20_000)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(restarted.native(true).await, StatusCode::OK);
    assert_eq!(
        restarted.prepare(THIRD, 2, parent, 20_000).await.status(),
        StatusCode::OK
    );
    let archive = restarted
        .internal(Method::GET, "/_omb/archive", THIRD, Value::Null)
        .await;
    assert_eq!(
        body(archive).await,
        format!("synthetic ciphertext 2 {THIRD}")
    );
    assert_eq!(
        fixture.trace("capture-attempts"),
        format!("1 {FIRST}\n2 {SECOND}\n2 {THIRD}\n")
    );
    assert_eq!(restarted.thaw(THIRD).await, StatusCode::OK);
}

#[tokio::test]
async fn stalled_capture_is_killed_and_writers_thaw_on_cancel_or_expiry() {
    let fixture = Fixture::new().await;
    fs::write(fixture.temp.path().join("stall"), []).unwrap();
    let app = Arc::new(fixture.start().await);
    assert_eq!(app.native(true).await, StatusCode::OK);
    let worker = app.clone();
    let stalled =
        tokio::spawn(async move { worker.prepare(FIRST, 1, Value::Null, 30_000).await.status() });
    let vault_pid = fixture.temp.path().join("vault-pid");
    timeout(Duration::from_secs(4), async {
        while !vault_pid.exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    let pid = fs::read_to_string(&vault_pid).unwrap();
    assert_eq!(app.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(stalled.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!Path::new("/proc").join(pid).exists());
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(app.native(true).await, StatusCode::OK);
    assert_eq!(
        app.prepare(SECOND, 1, Value::Null, 1_500).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(
        fixture.trace("docker-actions"),
        "start\npause\nunpause\npause\nunpause\n"
    );

    fs::remove_file(fixture.temp.path().join("stall")).unwrap();
    assert_eq!(app.native(true).await, StatusCode::OK);
    assert_eq!(
        app.prepare(THIRD, 1, Value::Null, 2_500).await.status(),
        StatusCode::OK
    );
    timeout(Duration::from_secs(5), async {
        while app.health().await != StatusCode::OK {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let head = app
        .internal(Method::HEAD, "/_omb/archive", THIRD, Value::Null)
        .await;
    assert_eq!(head.status(), StatusCode::CONFLICT);
    assert_eq!(app.thaw(THIRD).await, StatusCode::OK);
}

#[test]
fn config_rejects_non_stock_bootstrap_variables_and_unsafe_permissions() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let fixture = Fixture::new().await;
        let root = fixture.temp.path();
        let config = root.join("runtime.json");
        assert!(Config::load(&config).is_ok());
        fs::set_permissions(
            root.join("runtime.token"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(Config::load(&config).is_err());
        fs::set_permissions(
            root.join("runtime.token"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let path = root.join("home.env");
        let text = fs::read_to_string(&path).unwrap() + "BOAT_API_KEY=synthetic\n";
        fs::write(path, text).unwrap();
        assert!(Config::load(&config).is_err());
    });
}

#[test]
fn disconnected_start_caller_does_not_fail_the_startup_receipt() {
    let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    crate::announce_ready(writer).unwrap();

    let mut output = Vec::new();
    crate::announce_ready(&mut output).unwrap();
    assert_eq!(output, b"runtime ready\n");
}

#[tokio::test]
async fn cold_boot_reconciles_delayed_docker_and_lost_image_create_and_start_replies() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    fs::write(root.join("cold-daemon"), []).unwrap();
    fs::write(root.join("data/survived"), b"retained Home data").unwrap();
    write(
        root,
        "state/freeze.json",
        &json!({
            "request": {"lease": FIRST, "generation": 1, "parentSha256": null, "expiresAt": 1},
            "artifact": null,
        })
        .to_string(),
        0o600,
    );

    let runtime = fixture.start().await;
    assert_eq!(runtime.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("pull-actions"), "pull\npull\n");
    assert_eq!(fixture.trace("docker-actions"), "create\nstart\n");
    assert_eq!(fixture.trace("data/survived"), "retained Home data");
    assert!(!root.join("state/freeze.json").exists());
    fixture.assert_start_is_idempotent(&runtime).await;
    assert_eq!(fixture.trace("pull-actions"), "pull\npull\n");
}

#[tokio::test]
async fn concurrent_start_waits_for_real_readiness() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    fs::write(root.join("block-list"), []).unwrap();
    let config = Config::load(&root.join("runtime.json")).unwrap();
    let docker = root.join("docker");
    let home = fixture.home;
    let listen = (Ipv4Addr::LOCALHOST, 0).into();
    let (ready, receipt) = tokio::sync::oneshot::channel();
    let first = tokio::spawn(async move {
        crate::serve(config, listen, home, &docker, move |address| {
            ready.send(address).unwrap();
            Ok(())
        })
        .await
    });
    timeout(Duration::from_secs(3), async {
        while !root.join("list-entered").exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let config = Config::load(&root.join("runtime.json")).unwrap();
    let docker = root.join("docker");
    let second =
        tokio::spawn(async move { crate::serve(config, listen, home, &docker, |_| Ok(())).await });
    sleep(Duration::from_millis(150)).await;
    assert!(
        !second.is_finished(),
        "concurrent start reported ready before Docker completed"
    );

    fs::remove_file(root.join("block-list")).unwrap();
    timeout(Duration::from_secs(5), receipt)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    first.abort();
}

#[tokio::test]
async fn docker_deadline_releases_startup_without_announcing_ready() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    fs::write(root.join("block-list"), []).unwrap();
    let config = Config::load(&root.join("runtime.json")).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(650);
    let result = timeout(
        Duration::from_secs(3),
        crate::serve_until(
            config,
            (Ipv4Addr::LOCALHOST, 0).into(),
            fixture.home,
            &root.join("docker"),
            deadline,
            |_| panic!("runtime announced readiness while Docker was unavailable"),
        ),
    )
    .await
    .unwrap();
    let error = result.unwrap_err();
    assert!(root.join("list-entered").exists());
    assert!(error.to_string().contains("startup budget exhausted"));
    assert!(!root.join("docker-actions").exists());

    fs::remove_file(root.join("block-list")).unwrap();
    let runtime = fixture.start().await;
    assert_eq!(runtime.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\n");
}

const HOST_MOUNTS: &str = "10 1 0:55 / /srv/omb-files rw - fuse.rclone omb-boat-files rw\n11 1 7:1 / /var/cache/ombfiles rw - ext4 /dev/loop1 rw";

impl Fixture {
    fn configure_files(&self, value: Value) {
        let root = self.temp.path();
        let mut settings: Value = serde_json::from_str(&self.trace("runtime.json")).unwrap();
        settings["filesMount"] = value;
        write(root, "runtime.json", &settings.to_string(), 0o600);
    }

    async fn files() -> Self {
        let fixture = Self::new().await;
        fixture.configure_files(json!(true));
        let root = fixture.temp.path();
        write(root, "files-enabled", "", 0o600);
        write(root, "mountinfo", HOST_MOUNTS, 0o600);
        write(
            root,
            "sudo",
            include_str!("../tests/fixtures/files.py"),
            0o700,
        );
        fixture
    }

    async fn refuse_start(&self) {
        let root = self.temp.path();
        let result = crate::serve_until(
            Config::load(&root.join("runtime.json")).unwrap(),
            (Ipv4Addr::LOCALHOST, 0).into(),
            self.home,
            &root.join("docker"),
            tokio::time::Instant::now() + Duration::from_millis(850),
            |_| panic!("unexpected readiness"),
        )
        .await;
        assert!(result.is_err());
    }
}

#[tokio::test]
async fn files_require_explicit_boolean_and_default_rejects_an_extra_bind() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    let config = || Config::load(&root.join("runtime.json"));
    assert!(!config().unwrap().paths.files_mount);
    for value in [json!("true"), Value::Null, json!(1)] {
        fixture.configure_files(value);
        assert!(config().is_err());
    }
    fixture.configure_files(json!(false));
    let app = fixture.start().await;
    assert_eq!(app.health().await, StatusCode::OK);
    fixture.interrupt(app).await;
    let mut docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(docker["restart"], "unless-stopped");
    docker["mounts"].as_array_mut().unwrap().push(json!({
        "Type":"bind","Source":"/srv/omb-files","Destination":"/mnt/omb-files","RW":true
    }));
    write(root, "docker.json", &docker.to_string(), 0o600);
    fixture.refuse_start().await;
}

#[tokio::test]
async fn files_start_checks_each_effect_and_retries_without_recreating() {
    let fixture = Fixture::files().await;
    let root = fixture.temp.path();
    write(root, "create", "unavailable", 0o600);
    fixture.refuse_start().await;
    assert!(!root.join("docker.json").exists());
    write(root, "create", "pending", 0o600);
    write(root, "start", "malformed", 0o600);
    fixture.refuse_start().await;
    assert!(root.join("docker.json").exists());
    assert!(!root.join("docker-actions").exists());
    write(root, "start", "pending", 0o600);
    write(root, "running", "changed", 0o600);
    fixture.refuse_start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    write(root, "running", "unavailable", 0o600);
    let retry = async {
        sleep(Duration::from_millis(450)).await;
        write(root, "running", "pending", 0o600);
    };
    let (app, ()) = tokio::join!(fixture.start(), retry);
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    assert!(fixture.trace("checks").ends_with("running\nrunning\n"));
    assert_eq!(app.native(true).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.health().await, StatusCode::OK);
    write(root, "running", "unavailable", 0o600);
    fixture.refuse_start().await;
    write(
        root,
        "mountinfo",
        &HOST_MOUNTS.replace("0:55", "0:56"),
        0o600,
    );
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn files_rejects_unsafe_docker_state_and_stale_unpause() {
    let fixture = Fixture::files().await;
    let root = fixture.temp.path();
    let app = fixture.start().await;
    fixture.interrupt(app).await;
    let mut docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    docker["state"]["Paused"] = json!(true);
    for (field, bad) in [
        ("/restart", json!("unless-stopped")),
        ("/mounts/1/Source", json!("/other")),
        ("/mounts/1/Destination", json!("/data")),
        ("/mounts/1/RW", json!(false)),
        ("/mounts/0/Type", json!("volume")),
        ("/mounts", json!([docker["mounts"][0]])),
        (
            "/mounts",
            json!([
                docker["mounts"][0],
                docker["mounts"][1],
                docker["mounts"][1]
            ]),
        ),
    ] {
        let mut invalid = docker.clone();
        *invalid.pointer_mut(field).unwrap() = bad;
        write(root, "docker.json", &invalid.to_string(), 0o600);
        fixture.refuse_start().await;
    }
    write(root, "docker.json", &docker.to_string(), 0o600);
    write(root, "paused", "unavailable", 0o600);
    fixture.refuse_start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    write(root, "paused", "pending", 0o600);
    let app = fixture.start().await;
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\nunpause\n");
}

#[tokio::test]
async fn files_checks_before_and_after_pause_then_releases_and_allows_fresh_attempt() {
    let fixture = Fixture::files().await;
    let root = fixture.temp.path();
    let app = fixture.start().await;
    assert_eq!(app.native(true).await, StatusCode::OK);
    write(root, "running", "pending", 0o600);
    assert_eq!(
        app.prepare(FIRST, 1, Value::Null, 20_000).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    assert_eq!(app.health().await, StatusCode::OK);
    write(root, "running", "", 0o600);
    // Wait briefly for hyper to drop the completed /api/health body's read guard
    // before loopback sleep negotiation runs try_write_owned().
    let mut consent = StatusCode::CONFLICT;
    for _ in 0..50 {
        consent = app.native(true).await;
        if consent != StatusCode::CONFLICT {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(consent, StatusCode::OK);
    write(root, "paused", "pending", 0o600);
    assert_eq!(
        app.prepare(SECOND, 1, Value::Null, 20_000).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nunpause\n");
    assert!(!root.join("capture-attempts").exists());
    assert_eq!(app.health().await, StatusCode::OK);
    write(root, "paused", "", 0o600);
    let mut consent = StatusCode::CONFLICT;
    for _ in 0..50 {
        consent = app.native(true).await;
        if consent != StatusCode::CONFLICT {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(consent, StatusCode::OK);
    assert_eq!(
        app.prepare(THIRD, 1, Value::Null, 20_000).await.status(),
        StatusCode::OK
    );
    assert_eq!(app.thaw(THIRD).await, StatusCode::OK);
}

#[tokio::test]
async fn files_rechecks_recovered_receipts_and_archive_including_final_stop_confirmation() {
    let fixture = Fixture::files().await;
    let root = fixture.temp.path();
    let app = fixture.start().await;
    assert_eq!(app.native(true).await, StatusCode::OK);
    let request =
        json!({"lease": FIRST, "generation": 1, "parentSha256": null, "expiresAt":now()+30_000});
    let result = app
        .internal(Method::POST, "/_omb/prepare", FIRST, request.clone())
        .await;
    assert_eq!(result.status(), StatusCode::OK);
    fixture.interrupt(app).await;
    let restarted = fixture.start().await;
    for mode in ["pending", "changed", "malformed", "unavailable", ""] {
        write(root, "paused", mode, 0o600);
        let expected = if mode.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        assert_eq!(
            restarted
                .internal(Method::POST, "/_omb/prepare", FIRST, request.clone())
                .await
                .status(),
            expected
        );
        for method in [Method::GET, Method::HEAD] {
            assert_eq!(
                restarted
                    .internal(method, "/_omb/archive", FIRST, Value::Null)
                    .await
                    .status(),
                expected
            );
        }
    }
    assert_eq!(fixture.trace("capture-attempts"), format!("1 {FIRST}\n"));
    assert_eq!(restarted.thaw(FIRST).await, StatusCode::OK);
}

#[tokio::test]
async fn files_helper_timeout_is_bounded_and_thaw_retries_only_on_verified_bind() {
    let fixture = Fixture::files().await;
    let root = fixture.temp.path();
    let app = fixture.start().await;
    write(root, "running", "slow", 0o600);
    assert_eq!(app.native(true).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.health().await, StatusCode::OK);
    write(root, "running", "", 0o600);
    assert_eq!(app.native(true).await, StatusCode::OK);
    write(root, "paused", "unavailable", 0o600);
    assert_eq!(
        app.prepare(FIRST, 1, Value::Null, 20_000).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    write(root, "paused", "pending", 0o600);
    timeout(Duration::from_secs(4), async {
        while app.health().await != StatusCode::OK {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nunpause\n");
}

#[tokio::test]
async fn cancel_during_slow_files_preflight_does_not_pause_home() {
    let fixture = Fixture::files().await;
    let app = Arc::new(fixture.start().await);
    assert_eq!(app.native(true).await, StatusCode::OK);
    let root = fixture.temp.path();
    write(root, "running", "slow", 0o600);
    let worker = app.clone();
    let pending =
        tokio::spawn(async move { worker.prepare(FIRST, 1, Value::Null, 20_000).await.status() });
    timeout(Duration::from_secs(2), async {
        while !root.join("helper-waiting").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    write(root, "running", "", 0o600);
    assert_eq!(app.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(pending.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    assert_eq!(app.health().await, StatusCode::OK);
}

#[tokio::test]
async fn changed_files_after_vault_prevents_receipt_and_releases_pause() {
    let fixture = Fixture::files().await;
    let app = fixture.start().await;
    let root = fixture.temp.path();
    write(root, "after-capture", "pending", 0o600);
    assert_eq!(app.native(true).await, StatusCode::OK);
    let response = app.prepare(FIRST, 1, Value::Null, 20_000).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.trace("capture-attempts"), format!("1 {FIRST}\n"));
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nunpause\n");
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(
        app.internal(Method::HEAD, "/_omb/archive", FIRST, Value::Null)
            .await
            .status(),
        StatusCode::CONFLICT
    );
}

impl Fixture {
    async fn interrupt(&self, mut app: Running) {
        app.serve.abort();
        assert!((&mut app.serve).await.unwrap_err().is_cancelled());
        // Concurrent fixture subprocesses can hold a copy of the supervisor
        // lock between fork and exec. Wait for actual release before reboot.
        let lock = fs::File::open(self.temp.path().join("state/runtime.lock")).unwrap();
        timeout(Duration::from_secs(2), async {
            loop {
                match lock.try_lock() {
                    Ok(()) => {
                        lock.unlock().unwrap();
                        break;
                    }
                    Err(fs::TryLockError::WouldBlock) => sleep(Duration::from_millis(5)).await,
                    Err(error) => panic!("checking supervisor lock: {error}"),
                }
            }
        })
        .await
        .unwrap();
    }

    async fn freeze_and_interrupt(&self) -> Value {
        let app = self.start().await;
        assert_eq!(app.native(true).await, StatusCode::OK);
        let request = json!({"lease": FIRST, "generation": 1, "parentSha256": null, "expiresAt":now()+30_000});
        assert_eq!(
            app.internal(Method::POST, "/_omb/prepare", FIRST, request.clone())
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            app.internal(Method::HEAD, "/_omb/archive", FIRST, Value::Null)
                .await
                .status(),
            StatusCode::OK
        );
        self.interrupt(app).await;
        request
    }

    fn cold_wake(&self) {
        let root = self.temp.path();
        let mut docker: Value = serde_json::from_str(&self.trace("docker.json")).unwrap();
        docker["state"] =
            json!({"Running":false, "Paused":false, "Pid":0, "StartedAt":"synthetic"});
        write(root, "docker.json", &docker.to_string(), 0o600);
        write(root, "cold-wake", "", 0o600);
        let mounts = HOST_MOUNTS
            .replace("10 1 0:55", "20 1 0:56")
            .replace("11 1 7:1", "21 1 7:1");
        write(root, "mountinfo", &mounts, 0o600);
    }
}

impl Running {
    async fn assert_artifact_blocked(&self, request: Value) {
        assert_eq!(
            self.internal(Method::POST, "/_omb/prepare", FIRST, request)
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        for method in [Method::HEAD, Method::GET] {
            assert_eq!(
                self.internal(method, "/_omb/archive", FIRST, Value::Null)
                    .await
                    .status(),
                StatusCode::CONFLICT
            );
        }
    }
}

#[tokio::test]
async fn retained_lease_cold_wake_serves_thaw_before_starting_home() {
    let fixture = Fixture::files().await;
    let request = fixture.freeze_and_interrupt().await;
    fixture.cold_wake();
    let root = fixture.temp.path();
    write(root, "start", "unavailable", 0o600);
    fixture.refuse_start().await;
    write(root, "start", "pending", 0o600);
    let resumed = fixture.start().await;
    fixture.assert_start_is_idempotent(&resumed).await;
    assert_eq!(resumed.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resumed.native(true).await, StatusCode::CONFLICT);
    resumed.assert_artifact_blocked(request).await;
    assert_eq!(resumed.thaw(SECOND).await, StatusCode::CONFLICT);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");

    write(root, "start", "unavailable", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    assert_eq!(resumed.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert!(root.join("state/freeze.json").exists());
    write(root, "running", "changed", 0o600);
    write(root, "start", "pending", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resumed.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert!(root.join("state/freeze.json").exists());
    write(root, "running", "pending", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(resumed.health().await, StatusCode::OK);
    assert!(!root.join("state/freeze.json").exists());
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nstart\n");
    assert_eq!(resumed.native(true).await, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn retained_lease_quick_resume_cannot_replay_after_interrupted_thaw() {
    let fixture = Fixture::files().await;
    let request = fixture.freeze_and_interrupt().await;
    let root = fixture.temp.path();
    let resumed = fixture.start().await;
    assert_eq!(resumed.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resumed
            .internal(Method::HEAD, "/_omb/archive", FIRST, Value::Null)
            .await
            .status(),
        StatusCode::OK
    );
    write(root, "paused", "unavailable", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    fixture.interrupt(resumed).await;
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    write(root, "paused", "", 0o600);
    let retry = fixture.start().await;
    retry.assert_artifact_blocked(request).await;
    assert_eq!(retry.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(retry.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nunpause\n");
}

#[tokio::test]
async fn retained_lease_fresh_docker_creates_only_with_files_and_waits_for_thaw() {
    let fixture = Fixture::files().await;
    let request = fixture.freeze_and_interrupt().await;
    fixture.cold_wake();
    let root = fixture.temp.path();
    fs::rename(root.join("docker.json"), root.join("old-docker.json")).unwrap();
    let mounted = fixture.trace("mountinfo");
    write(root, "mountinfo", "", 0o600);
    fixture.refuse_start().await;
    assert!(!root.join("docker.json").exists());
    write(root, "mountinfo", &mounted, 0o600);
    let resumed = fixture.start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    let recreated: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(recreated["restart"], "no");
    assert_eq!(recreated["mounts"][1]["Source"], "/srv/omb-files");
    assert_eq!(recreated["state"]["Running"], false);
    assert_eq!(resumed.health().await, StatusCode::SERVICE_UNAVAILABLE);
    resumed.assert_artifact_blocked(request).await;
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(resumed.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nstart\n");
    let running: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(running["state"]["Pid"], 84);
    assert!(fixture.trace("checks").ends_with("start\nrunning\n"));
}

#[tokio::test]
async fn retained_lease_expiring_during_startup_verifies_home_before_readiness() {
    let fixture = Fixture::files().await;
    fixture.freeze_and_interrupt().await;
    fixture.cold_wake();
    let root = fixture.temp.path();
    write(root, "block-list", "", 0o600);
    let mut journal: Value = serde_json::from_str(&fixture.trace("state/freeze.json")).unwrap();
    let expiry = now() + 1200;
    journal["request"]["expiresAt"] = json!(expiry);
    journal["artifact"]["receipt"]["expiresAt"] = json!(expiry);
    write(root, "state/freeze.json", &journal.to_string(), 0o600);
    let unblock = async {
        timeout(Duration::from_secs(2), async {
            while !root.join("list-entered").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(now() < expiry);
        sleep(Duration::from_millis(expiry.saturating_sub(now()) + 50)).await;
        assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
        fs::rename(root.join("block-list"), root.join("unblocked")).unwrap();
    };
    let (resumed, ()) = tokio::join!(fixture.start(), unblock);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nstart\n");
    assert!(fixture.trace("checks").ends_with("start\nrunning\n"));
    assert!(!root.join("state/freeze.json").exists());
    assert_eq!(resumed.health().await, StatusCode::OK);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
}

impl Fixture {
    fn configure_sandbox(&self, value: Value) {
        let root = self.temp.path();
        let mut settings: Value = serde_json::from_str(&self.trace("runtime.json")).unwrap();
        settings["sandbox"] = value;
        write(root, "runtime.json", &settings.to_string(), 0o600);
    }

    fn enable_sandbox(&self) {
        self.configure_sandbox(json!(true));
        let root = self.temp.path();
        write(root, "sandbox-enabled", "", 0o600);
        write(
            root,
            "pinned-seccomp.json",
            include_str!("../sandbox/seccomp-omb-home.json"),
            0o600,
        );
        write(
            root,
            "sudo",
            include_str!("../tests/fixtures/files.py"),
            0o700,
        );
    }
}

#[tokio::test]
async fn sandbox_config_defaults_off_and_requires_a_boolean() {
    let fixture = Fixture::new().await;
    let config = || Config::load(&fixture.temp.path().join("runtime.json"));
    assert!(!config().unwrap().paths.sandbox);
    for value in [json!("true"), Value::Null, json!(1)] {
        fixture.configure_sandbox(value);
        assert!(config().is_err());
    }
    for value in [false, true] {
        fixture.configure_sandbox(json!(value));
        assert_eq!(config().unwrap().paths.sandbox, value);
    }
}

#[tokio::test]
async fn sandbox_checks_host_before_create_start_and_reuse() {
    let fixture = Fixture::new().await;
    fixture.enable_sandbox();
    let root = fixture.temp.path();
    write(root, "docker-no-apparmor", "", 0o600);
    fixture.refuse_start().await;
    assert!(!root.join("sandbox-checks").exists());
    fs::remove_file(root.join("docker-no-apparmor")).unwrap();
    write(root, "sandbox-fails", "", 0o600);
    fixture.refuse_start().await;
    assert!(!root.join("docker.json").exists());
    fs::remove_file(root.join("sandbox-fails")).unwrap();

    write(root, "sandbox-fails-after-create", "", 0o600);
    fixture.refuse_start().await;
    assert!(root.join("docker.json").exists());
    assert!(!root.join("docker-actions").exists());
    fs::remove_file(root.join("sandbox-fails-after-create")).unwrap();

    let app = fixture.start().await;
    fixture.assert_start_is_idempotent(&app).await;
    assert_eq!(app.native(true).await, StatusCode::OK);
    fixture.interrupt(app).await;
    fixture.cold_wake();
    fs::remove_file(root.join("sandbox-loaded")).unwrap();
    let app = fixture.start().await;
    assert_eq!(app.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\nstart\n");
    assert!(root.join("sandbox-loaded").exists());
}

#[tokio::test]
async fn sandbox_rejects_missing_or_weakened_docker_settings() {
    let fixture = Fixture::new().await;
    fixture.enable_sandbox();
    let root = fixture.temp.path();
    let app = fixture.start().await;
    fixture.interrupt(app).await;
    fixture.cold_wake();
    let docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    for (field, bad) in [
        ("/sandbox", Value::Null),
        ("/restart", json!("unless-stopped")),
        ("/sandbox/apparmor", json!("unconfined")),
        ("/sandbox/options/0", json!("seccomp=unconfined")),
        (
            "/sandbox/options/0",
            json!(
                docker["sandbox"]["options"][0]
                    .as_str()
                    .unwrap()
                    .replace("SCMP_ACT_ERRNO", "SCMP_ACT_ALLOW")
            ),
        ),
        ("/sandbox/options/1", json!("apparmor=unconfined")),
        ("/sandbox/options/2", json!("no-new-privileges=false")),
        ("/sandbox/options", json!([])),
        ("/sandbox/masked", Value::Null),
        ("/sandbox/masked", json!(["/proc/kcore"])),
        ("/sandbox/readonly", json!(["/proc/sys"])),
        ("/sandbox/privileged", json!(true)),
        ("/sandbox/init", Value::Null),
        ("/sandbox/init", json!(false)),
        ("/sandbox/shm", json!(64 * 1024 * 1024)),
        ("/sandbox/cap_add/5", json!("SYS_ADMIN")),
        (
            "/sandbox/cap_add",
            json!(["CHOWN", "DAC_OVERRIDE", "SETUID", "SETGID", "KILL"]),
        ),
        (
            "/sandbox/cap_add",
            json!(["CHOWN", "SETUID", "SETGID", "KILL", "SYS_CHROOT"]),
        ),
        ("/sandbox/cap_drop", json!(["NET_RAW"])),
    ] {
        let mut invalid = docker.clone();
        *invalid.pointer_mut(field).unwrap() = bad;
        write(root, "docker.json", &invalid.to_string(), 0o600);
        fixture.refuse_start().await;
        assert_eq!(fixture.trace("docker-actions"), "start\n", "{field}");
    }
    let mut invalid = docker.clone();
    invalid["sandbox"]
        .as_object_mut()
        .unwrap()
        .remove("privileged");
    write(root, "docker.json", &invalid.to_string(), 0o600);
    fixture.refuse_start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");
}

#[tokio::test]
async fn sandbox_and_files_cold_thaw_require_both_host_checks() {
    let fixture = Fixture::files().await;
    fixture.enable_sandbox();
    let request = fixture.freeze_and_interrupt().await;
    fixture.cold_wake();
    let root = fixture.temp.path();
    fs::remove_file(root.join("sandbox-loaded")).unwrap();
    let resumed = fixture.start().await;
    resumed.assert_artifact_blocked(request).await;
    write(root, "sandbox-fails", "", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    fs::remove_file(root.join("sandbox-fails")).unwrap();
    write(root, "start", "unavailable", 0o600);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\n");
    fs::remove_file(root.join("start")).unwrap();
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(resumed.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(resumed.native(true).await, StatusCode::OK);
    assert_eq!(fixture.trace("docker-actions"), "start\npause\nstart\n");
}

#[tokio::test]
async fn sandbox_supervisor_restarts_exited_container_through_host_checks() {
    let fixture = Fixture::new().await;
    fixture.enable_sandbox();
    let root = fixture.temp.path();
    let app = fixture.start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");

    // Simulate an unexpected container exit while the supervisor stays running
    // and host policy verification initially fails: container must stay stopped.
    fs::remove_file(root.join("sandbox-loaded")).unwrap();
    write(root, "sandbox-fails", "", 0o600);
    let mut docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    docker["state"] = json!({"Running": false, "Paused": false, "Pid": 0, "StartedAt": "exited"});
    write(root, "docker.json", &docker.to_string(), 0o600);
    sleep(Duration::from_millis(450)).await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    assert!(!root.join("sandbox-loaded").exists());

    // Once host policy verification succeeds, the supervisor reloads AppArmor,
    // restarts Home, and reopens admission once post-start verification passes.
    fs::remove_file(root.join("sandbox-fails")).unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            if app.health().await == StatusCode::OK {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\nstart\n");
    assert!(root.join("sandbox-loaded").exists());
    let running: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(running["state"]["Running"], true);
    fixture.assert_start_is_idempotent(&app).await;
}

#[tokio::test]
async fn files_and_sandbox_recovery_stays_closed_until_post_start_verification_passes() {
    let fixture = Fixture::files().await;
    fixture.enable_sandbox();
    let root = fixture.temp.path();
    let app = fixture.start().await;
    assert_eq!(fixture.trace("docker-actions"), "start\n");

    // Simulate container exit while an in-flight stream still holds a gate read
    // guard, and with the post-start PID-specific files check failing. The
    // watchdog must wait for the in-flight guard before starting Docker, reject
    // new admissions and sleep negotiations under the guard, and keep both closed
    // even after Docker reports Running=true until post-start verification passes.
    let stream = app
        .send(
            app.request(Method::GET, "/stream")
                .header("x-omb-runtime", TOKEN),
            Bytes::new(),
        )
        .await;
    assert_eq!(stream.status(), StatusCode::OK);
    let mut stream_body = stream.into_body();
    assert!(stream_body.frame().await.is_some());

    write(root, "running", "unavailable", 0o600);
    let mut docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    docker["state"] = json!({"Running": false, "Paused": false, "Pid": 0, "StartedAt": "exited"});
    write(root, "docker.json", &docker.to_string(), 0o600);
    timeout(Duration::from_secs(3), async {
        loop {
            if app.health().await == StatusCode::SERVICE_UNAVAILABLE {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
    assert_eq!(fixture.trace("docker-actions"), "start\n");

    // Release the in-flight stream so the watchdog acquires the exclusive gate
    // and starts Docker, which then fails post-start PID verification.
    fixture.stream.notify_waiters();
    while stream_body.frame().await.is_some() {}
    timeout(Duration::from_secs(3), async {
        loop {
            if fixture.trace("docker-actions") == "start\nstart\n" {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let started: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(started["state"]["Running"], true);
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
    sleep(Duration::from_millis(450)).await;
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.native(true).await, StatusCode::CONFLICT);
    assert_eq!(fixture.trace("docker-actions"), "start\nstart\n");

    // Once the post-start PID check passes, the watchdog re-verifies the running
    // container and reopens admission without starting Docker a third time.
    fs::remove_file(root.join("running")).unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            if app.health().await == StatusCode::OK {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\nstart\n");
    fixture.assert_start_is_idempotent(&app).await;
}

#[tokio::test]
async fn image_switch_recreates_over_the_same_sandbox_and_files_then_restores_exact_config() {
    let fixture = Fixture::files().await;
    fixture.enable_sandbox();
    let root = fixture.temp.path();
    let config = root.join("runtime.json");
    let docker = root.join("docker");
    let before = fixture.trace("runtime.json");
    let old = crate::container::IMAGE;
    let new = format!("{}@sha256:{}", crate::config::STOCK, "a".repeat(64));
    let change = |rollback| crate::image::change(&config, &docker, old, &new, rollback);
    let mut home = fixture.start().await;
    write(root, "data/keep", "preserved", 0o600);
    assert_eq!(home.native(true).await, StatusCode::OK);
    assert!(change(false).await.is_err(), "consent must block removal");
    assert!(!fixture.trace("docker-actions").contains("stop"));
    assert_eq!(home.thaw(FIRST).await, StatusCode::OK);
    change(false).await.unwrap();
    (&mut home.serve).await.unwrap();
    assert_eq!(fixture.trace("runtime.json.pre-upgrade"), before);
    assert_eq!(Config::load(&config).unwrap().paths.image(), new);
    let mut upgraded = fixture.start().await;
    assert_eq!(upgraded.health().await, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&fixture.trace("docker.json")).unwrap()["image"],
        new
    );
    change(true).await.unwrap();
    (&mut upgraded.serve).await.unwrap();
    assert_eq!(fixture.trace("runtime.json"), before);
    let restored = fixture.start().await;
    assert_eq!(restored.health().await, StatusCode::OK);
    assert_eq!(fixture.trace("data/keep"), "preserved");
    assert_eq!(
        fixture.trace("docker-actions"),
        "start\nstop\nrm\nstart\nstop\nrm\nstart\n"
    );
    fixture.interrupt(restored).await;
}

#[tokio::test]
async fn only_immutable_stock_images_are_accepted() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    let mut settings: Value = serde_json::from_str(&fixture.trace("runtime.json")).unwrap();
    for invalid in [
        Value::Null,
        json!(""),
        json!("--help"),
        json!("ghcr.io/milind-soni/openmausbot-cloud-home:latest"),
        json!(format!("elsewhere@sha256:{}", "b".repeat(64))),
        json!(format!(
            "{}@sha256:{}",
            crate::config::STOCK,
            "G".repeat(64)
        )),
    ] {
        settings["image"] = invalid;
        write(root, "runtime.json", &settings.to_string(), 0o600);
        assert!(Config::load(&root.join("runtime.json")).is_err());
    }
}

#[tokio::test]
async fn image_switch_rejects_a_foreign_container_and_stale_startup() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    let config = root.join("runtime.json");
    let docker = root.join("docker");
    let old = crate::container::IMAGE;
    let new = format!("{}@sha256:{}", crate::config::STOCK, "b".repeat(64));
    let stale = Config::load(&config).unwrap();
    let mut home = fixture.start().await;
    let mut state: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    state["label"] = json!("foreign");
    write(root, "docker.json", &state.to_string(), 0o600);
    assert!(
        crate::image::change(&config, &docker, old, &new, false)
            .await
            .is_err()
    );
    (&mut home.serve).await.unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\n");
    assert_eq!(Config::load(&config).unwrap().paths.image(), old);
    state["label"] = json!("home-v1");
    write(root, "docker.json", &state.to_string(), 0o600);
    crate::image::change(&config, &docker, old, &new, false)
        .await
        .unwrap();
    assert!(
        crate::serve(
            stale,
            (Ipv4Addr::LOCALHOST, 0).into(),
            fixture.home,
            &docker,
            |_| panic!("old image started")
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.trace("docker-actions"), "start\nstop\nrm\n");
    write(root, "cold-daemon", "", 0o600);
    let upgraded = fixture.start().await;
    assert_eq!(upgraded.health().await, StatusCode::OK);
    assert!(fixture.trace("pull-actions").contains("pull"));
    let mut saved: Value =
        serde_json::from_str(&fixture.trace("runtime.json.pre-upgrade")).unwrap();
    saved["sandbox"] = json!(true);
    write(root, "runtime.json.pre-upgrade", &saved.to_string(), 0o600);
    assert!(
        crate::image::change(&config, &docker, old, &new, true)
            .await
            .is_err()
    );
    assert_eq!(upgraded.health().await, StatusCode::OK);
    fixture.interrupt(upgraded).await;
}

const DATA_HOST: &str = "30 1 0:65 / /srv/omb-data rw - fuse.juicefs JuiceFS:omb-boat-data rw\n31 1 7:2 / /var/cache/ombdata rw - ext4 /dev/loop2 rw";

impl Fixture {
    fn configure_data(&self, value: Value) {
        let root = self.temp.path();
        let mut settings: Value = serde_json::from_str(&self.trace("runtime.json")).unwrap();
        settings["dataMount"] = value;
        write(root, "runtime.json", &settings.to_string(), 0o600);
    }

    fn enable_data(&self) {
        self.configure_data(json!(true));
        let root = self.temp.path();
        write(root, "data-enabled", "", 0o600);
        write(root, "data-mountinfo", DATA_HOST, 0o600);
        for name in ["omb-data-check", "omb-data-snapshot"] {
            write(root, name, include_str!("../tests/fixtures/data.py"), 0o700);
        }
    }

    async fn wait_for_file(&self, name: &str) {
        timeout(Duration::from_secs(5), async {
            while !self.temp.path().join(name).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn assert_no_dumps(&self) {
        assert_eq!(
            fs::read_dir(self.temp.path().join("state/meta-snapshots"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[tokio::test]
async fn data_mount_defaults_off_and_rejects_unsafe_docker_or_helper_state() {
    let fixture = Fixture::new().await;
    let root = fixture.temp.path();
    let config = || Config::load(&root.join("runtime.json"));
    assert!(!config().unwrap().paths.data_mount);
    for value in [json!("true"), Value::Null, json!(1)] {
        fixture.configure_data(value);
        assert!(config().is_err());
    }
    fixture.enable_data();
    write(root, "data-host", "malformed", 0o600);
    fixture.refuse_start().await;
    assert!(!root.join("docker.json").exists());
    fs::remove_file(root.join("data-host")).unwrap();
    let app = fixture.start().await;
    fixture.assert_start_is_idempotent(&app).await;
    fixture.interrupt(app).await;
    let docker: Value = serde_json::from_str(&fixture.trace("docker.json")).unwrap();
    assert_eq!(docker["restart"], "no");
    for (field, bad) in [
        ("restart", json!("unless-stopped")),
        ("mounts", json!([])),
        ("mounts", json!([docker["mounts"][0], docker["mounts"][0]])),
    ] {
        let mut updated = docker.clone();
        updated[field] = bad;
        write(root, "docker.json", &updated.to_string(), 0o600);
        fixture.refuse_start().await;
    }
    write(root, "docker.json", &docker.to_string(), 0o600);
    write(root, "data-running", "changed", 0o600);
    fixture.refuse_start().await;
}

#[tokio::test]
async fn data_and_files_drain_before_dump_and_recheck_replayed_receipts() {
    let fixture = Fixture::files().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    write(root, "data-paused", "drain", 0o600);
    let request = fixture.freeze_and_interrupt().await;
    fixture.assert_no_dumps();
    assert_eq!(
        fixture.trace("data-checks").matches("sync paused").count(),
        2
    );
    assert_eq!(fixture.trace("data-dumps"), format!("{FIRST}\n"));
    let journal: Value = serde_json::from_str(&fixture.trace("state/freeze.json")).unwrap();
    assert_eq!(journal["artifact"]["stamp"]["data"]["fuse"]["id"], 30);
    let stale = root.join("state/meta-snapshots").join(FIRST);
    private_dir(&stale).unwrap();
    write(&stale, "meta.json.gz", "interrupted", 0o600);
    let app = fixture.start().await;
    fixture.assert_no_dumps();
    for mode in ["dirty", "changed", "malformed", ""] {
        write(root, "data-paused", mode, 0o600);
        let expected = if mode.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        assert_eq!(
            app.internal(Method::POST, "/_omb/prepare", FIRST, request.clone())
                .await
                .status(),
            expected
        );
        assert_eq!(
            app.internal(Method::HEAD, "/_omb/archive", FIRST, Value::Null)
                .await
                .status(),
            expected
        );
    }
    assert_eq!(fixture.trace("data-dumps"), format!("{FIRST}\n"));
    write(root, "data-paused", "unavailable", 0o600);
    assert_eq!(app.thaw(FIRST).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    fs::remove_file(root.join("data-paused")).unwrap();
    assert_eq!(app.thaw(FIRST).await, StatusCode::OK);
}

#[tokio::test]
async fn data_flush_deadline_and_cancellation_thaw_without_a_snapshot() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let app = Arc::new(fixture.start().await);
    write(root, "data-paused", "dirty", 0o600);
    assert_eq!(app.native(true).await, StatusCode::OK);
    let worker = app.clone();
    let pending =
        tokio::spawn(async move { worker.prepare(FIRST, 1, Value::Null, 20_000).await.status() });
    fixture.wait_for_file("sync-entered").await;
    assert_eq!(app.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(pending.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.native(true).await, StatusCode::OK);
    assert_eq!(
        app.prepare(SECOND, 1, Value::Null, 1500).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(!root.join("data-dumps").exists());
    assert!(!root.join("capture-attempts").exists());
    assert_eq!(app.health().await, StatusCode::OK);
    fixture.assert_no_dumps();
}

#[tokio::test]
async fn invalid_or_interrupted_dumps_are_removed_before_thaw() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let app = Arc::new(fixture.start().await);
    for (lease, mode) in [(FIRST, "fail"), (SECOND, "empty"), (THIRD, "link")] {
        write(root, "dump-mode", mode, 0o600);
        assert_eq!(app.native(true).await, StatusCode::OK);
        assert_eq!(
            app.prepare(lease, 1, Value::Null, 20_000).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        fixture.assert_no_dumps();
    }
    assert!(!root.join("capture-attempts").exists());
    write(root, "dump-mode", "stall", 0o600);
    fs::remove_file(root.join("data-dumps")).unwrap();
    assert_eq!(app.native(true).await, StatusCode::OK);
    let worker = app.clone();
    let lease = "dddddddddddddddddddddddddddddddd";
    let pending =
        tokio::spawn(async move { worker.prepare(lease, 1, Value::Null, 20_000).await.status() });
    fixture.wait_for_file("data-dumps").await;
    assert_eq!(app.thaw(lease).await, StatusCode::OK);
    assert_eq!(pending.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    fixture.assert_no_dumps();
    assert_eq!(app.health().await, StatusCode::OK);
}

#[tokio::test]
async fn data_remount_closes_admission_until_pid_proof_recovers() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let app = fixture.start().await;
    write(root, "data-running", "unavailable", 0o600);
    write(
        root,
        "data-mountinfo",
        &DATA_HOST.replace("0:65", "0:66"),
        0o600,
    );
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_ne!(app.native(true).await, StatusCode::OK);
    write(root, "data-mountinfo", DATA_HOST, 0o600);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    fs::remove_file(root.join("data-running")).unwrap();
    timeout(Duration::from_secs(4), async {
        while app.health().await != StatusCode::OK {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.trace("docker-actions"), "start\n");
}

#[tokio::test]
async fn recovered_data_stamp_must_match_before_replaying_a_receipt() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let request = fixture.freeze_and_interrupt().await;
    let mut journal: Value = serde_json::from_str(&fixture.trace("state/freeze.json")).unwrap();
    journal["artifact"]["stamp"]["data"]["cache"]["id"] = json!(17);
    write(root, "state/freeze.json", &journal.to_string(), 0o600);
    let app = fixture.start().await;
    app.assert_artifact_blocked(request).await;
    assert_eq!(app.health().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.thaw(FIRST).await, StatusCode::OK);
    assert_eq!(app.health().await, StatusCode::OK);
}

#[tokio::test]
async fn data_mount_refuses_overlapping_state_and_unsafe_dump_parent() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let original = fixture.trace("runtime.json");
    for path in [
        "/srv/omb-data",
        "/srv",
        "/var/cache/ombdata/state",
        "/var/cache",
    ] {
        let mut settings: Value = serde_json::from_str(&original).unwrap();
        settings["stateDir"] = json!(path);
        write(root, "runtime.json", &settings.to_string(), 0o600);
        let error = Config::load(&root.join("runtime.json")).err().unwrap();
        assert!(error.to_string().contains("data mounts must be separate"));
    }
    write(root, "runtime.json", &original, 0o600);
    std::os::unix::fs::symlink(root.join("data"), root.join("state/meta-snapshots")).unwrap();
    fixture.refuse_start().await;
}

#[tokio::test]
async fn data_mount_waits_for_delayed_mount_directory_during_cold_boot() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path().to_path_buf();
    fs::remove_dir_all(root.join("data")).unwrap();
    write(&root, "data-host", "unavailable", 0o600);

    // Config::load must succeed before JuiceFS mounts /srv/omb-data so startup
    // can enter retry_startup and wait for omb-data.service instead of exiting.
    assert!(Config::load(&root.join("runtime.json")).is_ok());

    let (app, ()) = tokio::join!(fixture.start(), async {
        fixture.wait_for_file("data-checks").await;
        fs::create_dir(root.join("data")).unwrap();
        fs::set_permissions(root.join("data"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(root.join("data-host")).unwrap();
    });
    assert_eq!(app.health().await, StatusCode::OK);
    assert!(fixture.trace("data-checks").lines().count() >= 2);
}

#[tokio::test]
async fn data_mount_refuses_non_canonical_or_insecure_data_dir_after_mount() {
    let fixture = Fixture::new().await;
    fixture.enable_data();
    let root = fixture.temp.path();
    let original = fixture.trace("runtime.json");
    for bad in ["relative/data", "/srv/omb-data/../home"] {
        let mut settings: Value = serde_json::from_str(&original).unwrap();
        settings["dataDir"] = json!(bad);
        write(root, "runtime.json", &settings.to_string(), 0o600);
        assert!(Config::load(&root.join("runtime.json")).is_err());
    }
    write(root, "runtime.json", &original, 0o600);

    // Wide permissions on the mounted data directory must still refuse startup.
    fs::set_permissions(root.join("data"), fs::Permissions::from_mode(0o755)).unwrap();
    fixture.refuse_start().await;

    // A symlink in place of the mounted data directory must also refuse startup.
    fs::remove_dir_all(root.join("data")).unwrap();
    let elsewhere = root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("data")).unwrap();
    fixture.refuse_start().await;
}
