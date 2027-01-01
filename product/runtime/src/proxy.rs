use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt as _, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{
    self, AUTHORIZATION, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HOST, HeaderMap,
    HeaderName, HeaderValue, ORIGIN, UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use serde::de::DeserializeOwned;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_util::io::ReaderStream;

use crate::config::Config;
use crate::maintenance::{Deadline, Maintenance, Prepare, Thaw, UNAVAILABLE};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Body = UnsyncBoxBody<Bytes, Error>;
type Reply = Response<Body>;
const RUNTIME_AUTH: HeaderName = HeaderName::from_static("x-omb-runtime");
const LEASE_AUTH: HeaderName = HeaderName::from_static("x-omb-lease");
const PAGE_ORIGIN: HeaderName = HeaderName::from_static("x-omb-page-origin");
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;

#[derive(PartialEq)]
enum PageTarget {
    View,
    Files,
}

fn page_target(path: &str) -> Option<PageTarget> {
    // Stock Home parses the request as a URL. Require the same path on
    // both sides so a dot segment cannot leave the capability handler.
    let url = url::Url::parse(&format!("https://home.invalid{path}")).ok()?;
    if url.path() != path {
        return None;
    }
    if let Some((token, _)) = path
        .strip_prefix("/api/owner-page-files/")
        .and_then(|tail| tail.split_once('/'))
    {
        return (token.len() == 43
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then_some(PageTarget::Files);
    }
    let id = path
        .strip_prefix("/api/published-pages/")?
        .split('/')
        .next()?;
    ((20..=63).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then_some(PageTarget::View)
}

pub struct Proxy {
    config: Arc<Config>,
    maintenance: Arc<Maintenance>,
    home: SocketAddr,
    client: Client<HttpConnector, Incoming>,
}

impl Proxy {
    pub fn new(config: Arc<Config>, maintenance: Arc<Maintenance>, home: SocketAddr) -> Self {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(3)));
        Self {
            config,
            maintenance,
            home,
            client: Client::builder(TokioExecutor::new()).build(connector),
        }
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
        loop {
            let (socket, _) = listener.accept().await?;
            let proxy = self.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request| {
                    let proxy = proxy.clone();
                    async move {
                        let reply = proxy.handle(request).await.unwrap_or_else(empty);
                        Ok::<_, Infallible>(reply)
                    }
                });
                let _ = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(10))
                    .serve_connection(TokioIo::new(socket), service)
                    .with_upgrades()
                    .await;
            });
        }
    }

    async fn handle(&self, mut request: Request<Incoming>) -> Result<Reply, StatusCode> {
        let uri = request.uri();
        if uri.scheme().is_some()
            || uri.authority().is_some()
            || !uri.path().starts_with('/')
            || request.method() == Method::CONNECT
        {
            return Err(BAD_REQUEST);
        }
        let internal = uri.path() == "/_omb" || uri.path().starts_with("/_omb/");
        let headers = request.headers();
        let credential = if internal {
            one_header(headers, &AUTHORIZATION)?
                .and_then(|value| value.as_bytes().strip_prefix(b"Bearer "))
        } else {
            one_header(headers, &RUNTIME_AUTH)?.map(HeaderValue::as_bytes)
        };
        if !credential.is_some_and(|value| self.config.authenticates(value)) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let page_origin = one_header(headers, &PAGE_ORIGIN)?;
        let page_read = page_origin.is_some();
        let mut page_files = false;
        if let Some(page_origin) = page_origin {
            if internal
                || page_origin != self.config.public.url
                || !matches!(*request.method(), Method::GET | Method::HEAD)
                || headers.contains_key(UPGRADE)
            {
                return Err(StatusCode::FORBIDDEN);
            }
            page_files = page_target(uri.path()).ok_or(StatusCode::FORBIDDEN)? == PageTarget::Files;
        }
        let origin = one_header(headers, &ORIGIN)?;
        let opaque = page_files && origin.is_some_and(|origin| origin == "null");
        if origin.is_some_and(|origin| {
            !opaque && origin != self.config.public.url && origin != self.config.boat.url
        }) {
            return Err(StatusCode::FORBIDDEN);
        }
        if internal {
            return self.internal(request).await;
        }

        let native_sleep =
            request.method() == Method::POST && uri.path() == "/api/cloud/power/sleep";
        let upgrade = one_header(headers, &UPGRADE)?;
        let websocket = upgrade
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
            && connection_names(headers)?.contains(&UPGRADE)
            && request.method() == Method::GET;
        if upgrade.is_some() && !websocket {
            return Err(BAD_REQUEST);
        }

        let inbound_upgrade = websocket.then(|| hyper::upgrade::on(&mut request));
        let path = request.uri().path_and_query().cloned().ok_or(BAD_REQUEST)?;
        *request.uri_mut() = Uri::builder()
            .scheme("http")
            .authority(self.home.to_string())
            .path_and_query(path)
            .build()
            .map_err(|_| BAD_REQUEST)?;
        let origin = request.headers().contains_key(ORIGIN) && !opaque;
        self.rewrite_request(request.headers_mut(), websocket, origin)?;
        if page_files {
            request.headers_mut().remove(COOKIE);
            request.headers_mut().remove(AUTHORIZATION);
        }

        if native_sleep {
            request.headers_mut().insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
            let gate = self.maintenance.negotiate()?;
            let deadline = Deadline::after(Duration::from_secs(115));
            let (parts, bytes) = timeout(Duration::from_secs(10), async {
                let response = self
                    .client
                    .request(request)
                    .await
                    .map_err(|_| BAD_GATEWAY)?;
                let (parts, body) = response.into_parts();
                let bytes = Limited::new(body, 65_536)
                    .collect()
                    .await
                    .map_err(|_| BAD_GATEWAY)?
                    .to_bytes();
                Ok::<_, StatusCode>((parts, bytes))
            })
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)??;
            if parts.status == StatusCode::OK
                && serde_json::from_slice::<serde_json::Value>(&bytes)
                    .is_ok_and(|value| value.get("ok").and_then(|ok| ok.as_bool()) == Some(true))
            {
                self.maintenance.consent(gate, deadline).await?;
            }
            let mut response = Response::from_parts(parts, full(bytes));
            remove_hop_headers(response.headers_mut(), false).map_err(|_| BAD_GATEWAY)?;
            return Ok(response);
        }

        let gate = self.maintenance.admit()?;
        let mut upstream = self.client.request(request).await.map_err(|_| {
            self.maintenance.note_upstream_failure();
            BAD_GATEWAY
        })?;
        let switching = upstream.status() == StatusCode::SWITCHING_PROTOCOLS;
        if switching
            && (!one_header(upstream.headers(), &UPGRADE)
                .map_err(|_| BAD_GATEWAY)?
                .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
                || !connection_names(upstream.headers())
                    .map_err(|_| BAD_GATEWAY)?
                    .contains(&UPGRADE))
        {
            return Err(BAD_GATEWAY);
        }
        remove_hop_headers(upstream.headers_mut(), switching).map_err(|_| BAD_GATEWAY)?;
        if page_read {
            upstream
                .headers_mut()
                .insert(PAGE_ORIGIN, self.config.public.url.clone());
        }
        if switching {
            let inbound = inbound_upgrade.ok_or(BAD_GATEWAY)?;
            let outbound = hyper::upgrade::on(&mut upstream);
            tokio::spawn(async move {
                let _gate = gate;
                if let Ok(Ok((client, server))) = timeout(Duration::from_secs(10), async {
                    tokio::try_join!(inbound, outbound)
                })
                .await
                {
                    let _ = tokio::io::copy_bidirectional(
                        &mut TokioIo::new(client),
                        &mut TokioIo::new(server),
                    )
                    .await;
                }
            });
            return Ok(upstream.map(|_| full(Bytes::new())));
        }
        Ok(upstream.map(|body| {
            body.map_frame(move |frame| {
                let _gate = &gate;
                frame
            })
            .map_err(Into::into)
            .boxed_unsync()
        }))
    }

    fn rewrite_request(
        &self,
        headers: &mut HeaderMap,
        websocket: bool,
        origin: bool,
    ) -> Result<(), StatusCode> {
        remove_hop_headers(headers, websocket)?;
        let discarded: Vec<_> = headers
            .keys()
            .filter(|name| {
                let name = name.as_str();
                name == "forwarded"
                    || name.starts_with("x-forwarded-")
                    || matches!(
                        name,
                        "x-real-ip"
                            | "fly-client-ip"
                            | "cf-connecting-ip"
                            | "true-client-ip"
                            | "x-omb-probe"
                    )
                    || name.starts_with("x-original-")
                    || name == "x-omb-runtime"
                    || name == "x-omb-lease"
                    || name == PAGE_ORIGIN.as_str()
            })
            .cloned()
            .collect();
        for name in discarded {
            headers.remove(name);
        }
        if headers.get_all(AUTHORIZATION).iter().any(|value| {
            value
                .as_bytes()
                .strip_prefix(b"Bearer ")
                .is_some_and(|candidate| self.config.authenticates(candidate))
        }) {
            headers.remove(AUTHORIZATION);
        }
        let mut cookies = Vec::new();
        for header in headers.get_all(COOKIE) {
            let header = header.to_str().map_err(|_| BAD_REQUEST)?;
            cookies.extend(header.split(';').map(str::trim).filter(|cookie| {
                let name = cookie
                    .split_once('=')
                    .map_or(*cookie, |(name, _)| name.trim());
                name != "_port_auth" && !cookie.is_empty()
            }));
        }
        let cookies = cookies.join("; ");
        headers.remove(COOKIE);
        if !cookies.is_empty() {
            headers.insert(
                COOKIE,
                HeaderValue::from_str(&cookies).map_err(|_| BAD_REQUEST)?,
            );
        }
        headers.insert(HOST, self.config.public.host.clone());
        headers.insert("x-forwarded-host", self.config.public.host.clone());
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        if origin {
            headers.insert(ORIGIN, self.config.public.url.clone());
        }
        Ok(())
    }

    async fn internal(&self, request: Request<Incoming>) -> Result<Reply, StatusCode> {
        if request.uri().query().is_some() {
            return Err(BAD_REQUEST);
        }
        match (request.method(), request.uri().path()) {
            (&Method::POST, "/_omb/prepare") => {
                let prepare: Prepare = json_request(request).await?;
                let maintenance = self.maintenance.clone();
                let receipt = tokio::spawn(async move { maintenance.prepare(prepare).await })
                    .await
                    .map_err(|_| UNAVAILABLE)??;
                let bytes = serde_json::to_vec(&receipt).map_err(|_| UNAVAILABLE)?;
                Ok(json_reply(bytes))
            }
            (&Method::GET | &Method::HEAD, "/_omb/archive") => {
                let token = one_header(request.headers(), &LEASE_AUTH)?
                    .and_then(|header| header.to_str().ok())
                    .ok_or(BAD_REQUEST)?;
                let download = self.maintenance.archive(token).await?;
                let body = if request.method() == Method::HEAD {
                    full(Bytes::new())
                } else {
                    let stream = ReaderStream::new(download.file.take(download.bytes))
                        .take_until(download.cancel.cancelled_owned())
                        .map(|part| part.map(Frame::data).map_err(Error::from));
                    StreamBody::new(stream).boxed_unsync()
                };
                let bytes = HeaderValue::from(download.bytes);
                let mut reply = Response::new(body);
                reply.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                );
                reply.headers_mut().insert(CONTENT_LENGTH, bytes);
                no_store(&mut reply);
                Ok(reply)
            }
            (&Method::POST, "/_omb/thaw") => {
                let thaw: Thaw = json_request(request).await?;
                let maintenance = self.maintenance.clone();
                tokio::spawn(async move { maintenance.thaw(&thaw.lease).await })
                    .await
                    .map_err(|_| UNAVAILABLE)??;
                Ok(json_reply(br#"{"ok":true}"#.as_slice()))
            }
            _ => Err(StatusCode::NOT_FOUND),
        }
    }
}

fn one_header<'a>(
    headers: &'a HeaderMap,
    name: &HeaderName,
) -> Result<Option<&'a HeaderValue>, StatusCode> {
    let mut values = headers.get_all(name).iter();
    let result = values.next();
    if values.next().is_some() {
        return Err(BAD_REQUEST);
    }
    Ok(result)
}

fn connection_names(headers: &HeaderMap) -> Result<Vec<HeaderName>, StatusCode> {
    let mut names = Vec::new();
    for value in headers.get_all(CONNECTION) {
        let value = value.to_str().map_err(|_| BAD_REQUEST)?;
        for name in value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            names.push(HeaderName::from_bytes(name.as_bytes()).map_err(|_| BAD_REQUEST)?);
        }
    }
    Ok(names)
}

fn remove_hop_headers(headers: &mut HeaderMap, websocket: bool) -> Result<(), StatusCode> {
    for name in connection_names(headers)? {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
    if websocket {
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    }
    Ok(())
}

async fn json_request<T: DeserializeOwned>(request: Request<Incoming>) -> Result<T, StatusCode> {
    let bytes = timeout(
        Duration::from_secs(5),
        Limited::new(request.into_body(), 4_096).collect(),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?
    .to_bytes();
    serde_json::from_slice(&bytes).map_err(|_| BAD_REQUEST)
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into())
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn no_store(reply: &mut Reply) {
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn json_reply(bytes: impl Into<Bytes>) -> Reply {
    let mut reply = Response::new(full(bytes));
    reply
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    no_store(&mut reply);
    reply
}

fn empty(status: StatusCode) -> Reply {
    let mut reply = Response::new(full(Bytes::new()));
    *reply.status_mut() = status;
    no_store(&mut reply);
    reply
}
