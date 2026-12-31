#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod native {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use omb_home::{
        BrowserOwner, BrowserRedemption, CLOUD_HOME_IMAGE, IdleMinutes, PowerReport, Request,
        Signer, Signing, SleepDecision, browser_session, parse_browser_pairing,
        parse_browser_redemption, parse_browser_session, parse_power, parse_readiness, parse_sleep,
        readiness, redeem_browser,
    };
    use serde_json::{Value, json};
    use std::{
        error::Error,
        fs::{DirBuilder, File, OpenOptions, read_to_string, write},
        io::{Read, Write},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::Path,
        process::Command,
        thread::sleep,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use ureq::{Agent, config::Config, http};

    const HOST: &str = "home.pilot.test";
    const ORIGIN: &str = "https://home.pilot.test";
    const LOOPBACK: &str = "http://127.0.0.1:8080";
    const OWNER: &str = "owner@example.test";
    const ROUTINE: &str = "Boat pilot scheduled receipt";
    const RECEIPT: &str = "omb-pilot-scheduled";
    const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

    type Result<T> = std::result::Result<T, Box<dyn Error>>;

    struct Reply {
        status: u16,
        body: Vec<u8>,
        set_cookies: Vec<String>,
    }

    struct Pilot<'a> {
        agent: Agent,
        signer: Signer<'a>,
        idle: IdleMinutes,
    }

    impl Pilot<'_> {
        fn exchange(
            &self,
            method: &str,
            target: &str,
            headers: &[(&str, String)],
            body: Option<&[u8]>,
        ) -> Result<Reply> {
            let mut request = http::Request::builder()
                .method(method)
                .uri(format!("{LOOPBACK}{target}"))
                .header("host", HOST)
                .header("origin", ORIGIN);
            for (name, value) in headers {
                request = request.header(*name, value);
            }
            let mut response = match body {
                Some(bytes) => self.agent.run(request.body(bytes)?),
                None => self.agent.run(request.body(())?),
            }
            .map_err(|_| "pilot HTTP transport failed")?;
            let set_cookies = response
                .headers()
                .get_all("set-cookie")
                .iter()
                .map(|value| value.to_str().map(str::to_owned))
                .collect::<std::result::Result<_, _>>()?;
            Ok(Reply {
                status: response.status().as_u16(),
                body: response
                    .body_mut()
                    .with_config()
                    .limit(64 * 1024)
                    .read_to_vec()
                    .map_err(|_| "could not read bounded pilot response")?,
                set_cookies,
            })
        }

        fn send(&self, request: &Request) -> Result<Reply> {
            self.exchange(
                request.method(),
                request.target(),
                request.headers(),
                (request.method() == "POST").then(|| request.body()),
            )
        }

        fn ready(&self) -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(90);
            loop {
                check(
                    Instant::now() + HTTP_TIMEOUT < deadline,
                    "Home readiness timed out",
                )?;
                let ready = self
                    .send(&readiness())
                    .is_ok_and(|reply| parse_readiness(reply.status, &reply.body).is_ok());
                check(Instant::now() < deadline, "Home readiness timed out")?;
                if ready {
                    return Ok(());
                }
                sleep(Duration::from_secs(1));
            }
        }

        fn power(&self) -> Result<PowerReport> {
            let nonce = nonce()?;
            let request = self
                .signer
                .power(Some(self.idle), Signing::new(now_ms()? / 1000, &nonce)?);
            let reply = self.send(&request)?;
            Ok(parse_power(reply.status, &reply.body)?)
        }

        fn sleep_decision(&self) -> Result<SleepDecision> {
            let nonce = nonce()?;
            let request = self
                .signer
                .sleep(Some(self.idle), Signing::new(now_ms()? / 1000, &nonce)?);
            let reply = self.send(&request)?;
            Ok(parse_sleep(reply.status, &reply.body)?)
        }

        fn browser_login(&self, owner: &BrowserOwner<'_>) -> Result<BrowserRedemption> {
            let unauthenticated = self.exchange("GET", "/api/auth/session", &[], None)?;
            check(
                unauthenticated.status == 403,
                "anonymous session was not refused",
            )?;
            let nonce = nonce()?;
            let pairing = self
                .signer
                .browser_pairing(owner, Signing::new(now_ms()? / 1000, &nonce)?);
            let opened = self.send(&pairing)?;
            let window = parse_browser_pairing(opened.status, &opened.body)?;
            let request = redeem_browser(&window, now_ms()?)?;
            let redeemed = self.send(&request)?;
            let login = parse_browser_redemption(
                redeemed.status,
                &redeemed.body,
                redeemed.set_cookies.iter().map(String::as_str),
                owner,
            )?;
            let session = self.send(&browser_session(&login.cookie))?;
            let session = parse_browser_session(session.status, &session.body, owner)?;
            check(
                login.session.same_session(&session),
                "Home changed the session after redemption",
            )?;
            println!(
                "Browser auth passed (anonymous 403, pairing 200, redemption 200, cookie session 200)"
            );
            Ok(login)
        }

        fn authenticated(
            &self,
            login: &BrowserRedemption,
            method: &str,
            target: &str,
            body: Option<Value>,
            expected: u16,
        ) -> Result<Value> {
            let auth = browser_session(&login.cookie);
            let mut headers = auth.headers().to_vec();
            if body.is_some() {
                headers.push(("content-type", "application/json".into()));
            }
            let body = body.map(|value| value.to_string());
            let reply =
                self.exchange(method, target, &headers, body.as_deref().map(str::as_bytes))?;
            if reply.status != expected {
                return Err(format!("pilot API {target} returned HTTP {}", reply.status).into());
            }
            serde_json::from_slice(&reply.body).map_err(|_| "invalid pilot API response".into())
        }

        fn schedule(&self, login: &BrowserRedemption) -> Result<(String, u64)> {
            let bots = self.authenticated(login, "GET", "/api/bots?messages=0", None, 200)?;
            let Some([bot]) = bots["bots"].as_array().map(Vec::as_slice) else {
                return Err("the pilot needs the one default bot of a fresh personal Home".into());
            };
            let bot_id = bot["id"].as_str().ok_or("missing default bot ID")?;
            let routines = self.authenticated(login, "GET", "/api/routines", None, 200)?;
            let routines = routines["routines"].as_array().ok_or("missing routines")?;
            check(
                !routines.iter().any(|routine| routine["name"] == ROUTINE),
                "the pilot routine already exists on this Home",
            )?;

            let due = now_ms()? + 9 * 60_000;
            let response = self.authenticated(
                login,
                "POST",
                "/api/routines",
                Some(json!({
                    "name": ROUTINE,
                    "botId": bot_id,
                    "prompt": "Record the pilot receipt.",
                    "enabled": true,
                    "runOnStartup": false,
                    "schedule": { "type": "once", "at": due },
                    "script": { "code": format!("return {{ state: {RECEIPT:?} }};") }
                })),
                201,
            )?;
            let routine = &response["routine"];
            check(
                routine["nextRunAt"] == due,
                "Home returned a different routine deadline",
            )?;
            check(
                routine["scriptRun"].is_null(),
                "the routine has already run",
            )?;
            let id = routine["id"].as_str().ok_or("missing pilot routine ID")?;
            Ok((id.into(), due))
        }

        fn consent(&self, due: u64) -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(160);
            while Instant::now() < deadline {
                let report = self.power()?;
                check(
                    report.next_due_at == Some(due),
                    "native power did not report the scheduled deadline",
                )?;
                if report.idle {
                    match self.sleep_decision()? {
                        SleepDecision::Consent {
                            next_due_at: Some(at),
                        } if at == due => {
                            println!(
                                "Native sleep consent passed (HTTP 200 with the scheduled deadline)"
                            );
                            return Ok(());
                        }
                        SleepDecision::Refused { .. } => {}
                        SleepDecision::Consent { .. } => {
                            return Err("the deadline changed during sleep consent".into());
                        }
                    }
                }
                sleep(Duration::from_secs(2));
            }
            Err("Home did not consent to sleep before the pilot deadline".into())
        }

        fn check_effect(
            &self,
            login: &BrowserRedemption,
            id: &str,
            due: u64,
            first_observation: u64,
        ) -> Result<()> {
            let response = self.authenticated(login, "GET", "/api/routines", None, 200)?;
            let routine = response["routines"]
                .as_array()
                .and_then(|routines| routines.iter().find(|routine| routine["id"] == id))
                .ok_or("the scheduled routine was not present after wake")?;
            let run = &routine["scriptRun"];
            check(
                routine["enabled"] == false
                    && run["state"] == RECEIPT
                    && run["outcome"] == "quiet"
                    && run["runs"] == 1
                    && run["at"]
                        .as_u64()
                        .is_some_and(|at| (due..first_observation).contains(&at)),
                "the routine did not persist exactly one quiet scheduled receipt",
            )?;
            println!(
                "The resumed Home recorded one scheduled receipt without a browser or model call"
            );
            Ok(())
        }
    }

    fn check(condition: bool, error: &'static str) -> Result<()> {
        if condition { Ok(()) } else { Err(error.into()) }
    }

    fn random_bytes<const N: usize>() -> Result<[u8; N]> {
        let mut bytes = [0; N];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn nonce() -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(random_bytes::<18>()?))
    }

    fn now_ms() -> Result<u64> {
        Ok(SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_millis()
            .try_into()?)
    }

    fn command(program: &str, args: &[&str]) -> Result<String> {
        let output = Command::new("timeout")
            .args(["45s", program])
            .args(args)
            .output()
            .map_err(|_| "could not launch pilot command")?;
        check(
            output.status.success(),
            "a pilot Docker or systemd command failed",
        )?;
        String::from_utf8(output.stdout).map_err(|_| "invalid pilot command output".into())
    }

    fn verify_container(container: &str) -> Result<()> {
        let identity = command(
            "docker",
            &[
                "container",
                "inspect",
                "--format",
                "{{.Config.Image}} {{index .Config.Labels \"org.togetherweown.omb-pilot\"}} {{.State.Running}}",
                container,
            ],
        )?;
        check(
            identity.trim() == format!("{CLOUD_HOME_IMAGE} synthetic true"),
            "the container is not the running synthetic pilot at the pinned digest",
        )
    }

    fn arm_timer(container: &str, due: u64) -> Result<String> {
        let resume_at = due.checked_sub(180_000).ok_or("invalid wake time")?;
        check(
            resume_at.saturating_sub(now_ms()?) >= 120_000,
            "too little time remains to stop and wake the pilot",
        )?;
        let unit = format!("{container}-wake");
        let calendar = format!("@{}", resume_at / 1000);
        command(
            "sudo",
            &[
                "-n",
                "systemd-run",
                "--quiet",
                "--unit",
                &unit,
                "--timer-property=AccuracySec=1s",
                "--on-calendar",
                &calendar,
                "/usr/bin/docker",
                "start",
                container,
            ],
        )?;
        Ok(format!("{unit}.timer"))
    }

    fn boot(state_dir: &Path) -> Result<(String, String)> {
        command("sudo", &["-n", "true"])?;
        command("docker", &["image", "inspect", CLOUD_HOME_IMAGE])?;
        DirBuilder::new().mode(0o700).create(state_dir)?;
        let suffix = random_bytes::<6>()?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let container = format!("omb-home-pilot-{suffix}");
        let volume = format!("{container}-data");
        let volumes = command(
            "docker",
            &[
                "volume",
                "ls",
                "--quiet",
                "--filter",
                &format!("name=^{volume}$"),
            ],
        )?;
        check(volumes.trim().is_empty(), "the pilot volume already exists")?;
        write(state_dir.join("container"), &container)?;

        let machine_id = read_to_string("/proc/sys/kernel/random/uuid")?;
        let key = URL_SAFE_NO_PAD.encode(random_bytes::<32>()?);
        let boot_env = state_dir.join("boot.env");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&boot_env)?;
        writeln!(
            file,
            "OMB_CLOUD_ROLE=home\nOMB_CLOUD_MACHINE_ID={}\nOMB_CLOUD_BOOTSTRAP_SECRET={key}\nOMB_CLOUD_ADMIN_URL=https://admin.pilot.test\nOMB_PUBLIC_URL={ORIGIN}\nOMB_COMPOSIO_BROKER=off",
            machine_id.trim()
        )?;
        file.sync_all()?;

        command(
            "docker",
            &[
                "volume",
                "create",
                "--label",
                "org.togetherweown.omb-pilot=synthetic",
                &volume,
            ],
        )?;
        command(
            "docker",
            &[
                "run",
                "--detach",
                "--name",
                &container,
                "--label",
                "org.togetherweown.omb-pilot=synthetic",
                "--env-file",
                boot_env
                    .to_str()
                    .ok_or("state directory path must be Unicode")?,
                "--mount",
                &format!("type=volume,source={volume},target=/data"),
                "--publish",
                "127.0.0.1:8080:8080",
                CLOUD_HOME_IMAGE,
            ],
        )?;
        Ok((container, key))
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args_os().skip(1);
        let state_dir = args.next().ok_or("usage: pilot NEW_STATE_DIR")?;
        check(args.next().is_none(), "usage: pilot NEW_STATE_DIR")?;
        let (container, key) = boot(Path::new(&state_dir))?;
        verify_container(&container)?;
        let pilot = Pilot {
            agent: Agent::new_with_config(
                Config::builder()
                    .http_status_as_error(false)
                    .max_redirects(0)
                    .proxy(None)
                    .timeout_global(Some(HTTP_TIMEOUT))
                    .build(),
            ),
            signer: Signer::new(&key)?,
            idle: IdleMinutes::new(1)?,
        };
        let owner = BrowserOwner::new(OWNER)?;
        pilot.ready()?;
        let old_boot = pilot.power()?.booted_at;
        let refusal = pilot.sleep_decision()?;
        check(
            matches!(refusal, SleepDecision::Refused { busy } if busy.iter().any(|b| b == "just-woke")),
            "Home did not show the native just-woke sleep refusal",
        )?;
        println!("Native wake guard passed (HTTP 409, just-woke)");
        let login = pilot.browser_login(&owner)?;
        let (id, due) = pilot.schedule(&login)?;
        pilot.consent(due)?;
        let timer = arm_timer(&container, due)?;
        command("systemctl", &["is-active", "--quiet", &timer])?;
        let report = pilot.power()?;
        check(
            report.sleeping && report.next_due_at == Some(due),
            "sleep consent or deadline changed before stop",
        )?;
        command("docker", &["stop", "--time", "30", &container])?;
        check(
            pilot.send(&readiness()).is_err(),
            "Home still responds after Docker stop",
        )?;
        println!("Home stopped with the sandbox-local wake timer armed");

        let wait_until = due + 30_000;
        sleep(Duration::from_millis(wait_until.saturating_sub(now_ms()?)));
        verify_container(&container)?;
        let first_observation = now_ms()?;
        pilot.ready()?;
        check(
            pilot.power()?.booted_at > old_boot,
            "Home did not boot again after the timed wake",
        )?;
        pilot.check_effect(&login, &id, due, first_observation)
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = native::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
