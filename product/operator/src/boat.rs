use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

use crate::http::{Request, credential, https_origin};

const PROJECT: &str = "omb-boat";
const TTL_SECONDS: u32 = 1800;
const INCLUDED_HEADROOM_SECONDS: u32 = TTL_SECONDS + 300;
const MIN_INCLUDED_STARTS: u64 = 3;
const MAX_QUOTE_TIME: Duration = Duration::from_secs(10);
pub const ACTIONS: &str =
    "sandbox.read,sandbox.resume,sandbox.update,sandbox.stop,exec,account.read";

pub struct Boat {
    program: PathBuf,
    keep: PathBuf,
    timeout: Option<Duration>,
}

pub struct StartQuote(Instant);

impl StartQuote {
    fn require_fresh(&self) -> Result<()> {
        ensure!(
            self.0.elapsed() <= MAX_QUOTE_TIME,
            "Boat limits quote expired before dispatch"
        );
        Ok(())
    }
}

pub enum StartReply {
    Reconcile,
    NoReadyMachine,
}

#[derive(Deserialize)]
struct Stop {
    id: Option<String>,
    status: String,
    #[serde(default)]
    forced: bool,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FenceStop {
    previous_id: Option<String>,
}

#[derive(Deserialize)]
pub struct Sandbox {
    pub id: String,
    pub state: String,
    subdomain: String,
    access: String,
    #[serde(rename = "type")]
    class: String,
    snapshots: bool,
    #[serde(rename = "snapshotAvailable")]
    snapshot_available: Option<bool>,
    #[serde(rename = "stoppedAt")]
    stopped_at: Option<String>,
    #[serde(rename = "archiveAfter")]
    archive_after: Option<String>,
    #[serde(rename = "dataExpiredAt")]
    data_expired_at: Option<String>,
    stop: Option<Stop>,
    #[serde(rename = "billingMultiplier")]
    billing_multiplier: f64,
    labels: BTreeMap<String, String>,
}

impl Sandbox {
    pub fn matches_runtime_origin(&self, origin: &str) -> bool {
        !self.subdomain.is_empty()
            && self.subdomain.len() <= 58
            && self
                .subdomain
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && origin == format!("https://{}-8787.on.boat.dev", self.subdomain)
    }

    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "running" | "idle")
            && self.stop.as_ref().is_none_or(|stop| {
                matches!(stop.status.as_str(), "completed" | "failed" | "superseded")
            })
    }

    pub fn stopped(&self) -> bool {
        let completed = self
            .stop
            .as_ref()
            .is_some_and(|stop| stop.status == "completed" && !stop.forced && stop.error.is_none());
        (completed && matches!(self.state.as_str(), "stopped" | "archived")
            || self.state == "archived" && self.stop.is_none())
            && self.snapshot_available == Some(true)
            && self
                .stopped_at
                .as_deref()
                .is_some_and(|at| OffsetDateTime::parse(at, &Rfc3339).is_ok())
            && self.archive_after.is_none()
            && self.data_expired_at.is_none()
    }

    pub fn permits_loss_attestation(&self) -> bool {
        self.stopped()
            || (self.state == "error"
                && self.archive_after.is_none()
                && self.stop.as_ref().is_none_or(|stop| {
                    matches!(stop.status.as_str(), "completed" | "failed" | "superseded")
                }))
    }

    pub fn stopped_with_receipt(&self) -> bool {
        self.stop.is_some() && self.stopped()
    }

    pub fn next_fence_stop(&self, requested: Option<&FenceStop>) -> Option<FenceStop> {
        if !self.running() {
            return None;
        }
        let previous_id = match &self.stop {
            None if requested.is_none() => None,
            Some(stop) => {
                let id = stop.id.as_deref()?.strip_prefix("stop_")?;
                if !matches!(id.len(), 16 | 32)
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
                {
                    return None;
                }
                if let Some(requested) = requested
                    && (!matches!(stop.status.as_str(), "failed" | "superseded")
                        || stop.id == requested.previous_id)
                {
                    return None;
                }
                stop.id.clone()
            }
            None => return None,
        };
        Some(FenceStop { previous_id })
    }
}

#[derive(Deserialize, Serialize)]
pub struct Hosting {
    pub origin: String,
    pub port_auth: String,
}

#[derive(Deserialize, Serialize)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

pub struct KeyInventory(Vec<Value>);

impl KeyInventory {
    pub fn record(
        &self,
        sandbox: &str,
        name: &str,
        known_id: Option<&str>,
    ) -> Result<Option<&Value>> {
        let mut matches = self
            .0
            .iter()
            .filter(|key| key["name"] == name || known_id.is_some_and(|id| key["id"] == id));
        let Some(record) = matches.next() else {
            return Ok(None);
        };
        ensure!(
            matches.next().is_none(),
            "multiple keys match the Worker key name or ID"
        );
        let id = matching_key(record, name, sandbox)?;
        ensure!(
            known_id.is_none_or(|known| id == known),
            "Boat returned a different Worker key ID"
        );
        ensure!(
            self.0.iter().filter(|key| key["id"] == id).count() == 1,
            "multiple keys match the Worker key ID"
        );
        Ok(Some(record))
    }

    pub fn has_worker_key(&self, base_name: &str, known_id: Option<&str>, except: &[&str]) -> bool {
        let prefix = format!("{base_name}-");
        self.0.iter().any(|key| {
            let name = key["name"].as_str().unwrap_or_default();
            known_id.is_some_and(|id| key["id"] == id)
                || (!except.contains(&name) && (name == base_name || name.starts_with(&prefix)))
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecReceipt {
    success: bool,
    exit_code: i32,
    timed_out: bool,
    launcher_failed: bool,
    oom_killed: bool,
    // A completed command must report null or a signal explicitly.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    signal: Option<String>,
    stdout_truncated: bool,
    stderr_truncated: bool,
    stdout: String,
    stderr: String,
}

fn start_reply(output: &Output) -> StartReply {
    if output.status.success() {
        return StartReply::Reconcile;
    }
    let stream = match (output.stdout.is_empty(), output.stderr.is_empty()) {
        (false, true) => &output.stdout,
        (true, false) => &output.stderr,
        _ => return StartReply::Reconcile,
    };
    let Ok(reply) = serde_json::from_slice::<Value>(stream) else {
        return StartReply::Reconcile;
    };
    let expected_error = |code: &Value| code == "no_ready_machine";
    let reported_code = reply.get("code");
    let error = reply.get("error");
    let nested_code = error.and_then(|error| error.get("code"));
    let direct_error = error.filter(|value| value.is_string());
    let codes = [reported_code, nested_code, direct_error];
    let documented_cli_refusal = reply["event"] == "error"
        && reported_code.is_some_and(expected_error)
        && reply["status"].as_u64() == Some(503);
    if (reply["ok"] == false || documented_cli_refusal)
        && reply.get("ok").is_none_or(|ok| ok == false)
        && reply
            .get("status")
            .is_none_or(|status| status.as_u64() == Some(503))
        && error
            .and_then(|error| error.get("status"))
            .is_none_or(|status| status.as_u64() == Some(503))
        && reply.get("event").is_none_or(|event| event == "error")
        && ["id", "sandboxId", "sandbox", "sandboxes"]
            .iter()
            .all(|field| reply[*field].is_null())
        && codes.into_iter().flatten().any(expected_error)
        && [reported_code, nested_code]
            .into_iter()
            .flatten()
            .all(expected_error)
    {
        StartReply::NoReadyMachine
    } else {
        StartReply::Reconcile
    }
}

fn included_window(window: &Value) -> bool {
    let (Some(limit), Some(used), Some(remaining)) = (
        window["limit"].as_u64(),
        window["used"].as_u64(),
        window["remaining"].as_u64(),
    ) else {
        return false;
    };
    remaining >= MIN_INCLUDED_STARTS && limit.checked_sub(used) == Some(remaining)
}

fn sandbox_id(id: &str) -> bool {
    id.strip_prefix("bx_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 32
            && suffix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

impl Boat {
    pub fn open(program: Option<PathBuf>) -> Result<Self> {
        if let Some(path) = &program {
            ensure!(
                path.is_absolute(),
                "Boat CLI override must be an absolute path"
            );
        }
        let home = std::env::home_dir().context("find Boat hold file")?;
        ensure!(home.is_absolute(), "home directory must be absolute");
        Ok(Self {
            program: program.unwrap_or_else(|| PathBuf::from("boat")),
            keep: home.join(".local/state/boat-clean/keep"),
            timeout: None,
        })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    fn output<I, S>(&self, args: I) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.program);
        command
            .args(["--org", "personal", "--no-update"])
            .args(args)
            .env_remove("BOAT_API_URL")
            .env_remove("BOAT_API_KEY")
            .env_remove("BOAT_ORG")
            .stdin(Stdio::null());
        let Some(timeout) = self.timeout else {
            return command.output().context("launch Boat CLI");
        };
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("launch Boat CLI")?;
        let mut child_stdout = child.stdout.take().context("capture Boat stdout")?;
        let mut child_stderr = child.stderr.take().context("capture Boat stderr")?;
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let (err_tx, err_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out_tx.send(child_stdout.read_to_end(&mut buf).map(|_| buf));
        });
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_tx.send(child_stderr.read_to_end(&mut buf).map(|_| buf));
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait().context("wait for Boat CLI")? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(anyhow!("Boat CLI timed out"));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let collect = |rx: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
                       stream: &str|
         -> Result<Vec<u8>> {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(result) => result.with_context(|| format!("read Boat {stream}")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    Err(anyhow!("Boat CLI timed out"))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    Err(anyhow!("read Boat {stream}"))
                }
            }
        };
        let stdout = collect(out_rx, "stdout")?;
        let stderr = collect(err_rx, "stderr")?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    fn json(&self, args: &[&str], operation: &str) -> Result<Value> {
        let output = self.output(args.iter().copied().chain(["--json"]))?;
        ensure!(
            output.status.success(),
            "Boat {operation} failed; reconcile before retrying"
        );
        let value: Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| anyhow!("invalid Boat {operation} reply"))?;
        ensure!(
            value.get("ok").is_none_or(|ok| ok == true),
            "Boat {operation} refused"
        );
        Ok(value)
    }

    fn run(&self, args: &[&str], operation: &str) -> Result<()> {
        ensure!(
            self.output(args)?.status.success(),
            "Boat {operation} failed; reconcile before retrying"
        );
        Ok(())
    }

    pub fn require_retention(&self) -> Result<()> {
        let policy = self.json(&["data-retention", "status"], "data retention")?;
        ensure!(
            policy["enabled"] == false && policy["snapshotsOff"] == false,
            "Boat did not confirm disk retention and enabled snapshots"
        );
        Ok(())
    }

    pub fn require_included_start(&self) -> Result<StartQuote> {
        let quote = StartQuote(Instant::now());
        let limits = self.json(&["limits"], "limits")?;
        quote.require_fresh()?;

        let plan = &limits["planIncluded"];
        let allowance = plan["vmHours"].as_f64();
        let end = plan["periodEnd"]
            .as_str()
            .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok());
        let headroom = f64::from(INCLUDED_HEADROOM_SECONDS);
        let capacity = limits["activeSandboxes"]
            .as_u64()
            .zip(limits["maxActiveSandboxes"].as_u64());
        let mut defaults = limits["machineTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|machine| machine["type"] == "default");
        let default_available = defaults
            .next()
            .is_some_and(|machine| machine["available"] == true && machine["reason"].is_null())
            && defaults.next().is_none();
        ensure!(
            limits["canStart"] == true
                && ["teamId", "teamRole", "team", "nextSeat", "startWindowFull"]
                    .iter()
                    .all(|field| limits[*field].is_null())
                && (limits["linearSeats"].is_null() || limits["linearSeats"].as_u64() == Some(0))
                && limits["nextStartDollars"].as_f64() == Some(0.0)
                && limits["keepGoing"]["enabled"] == false
                && matches!(
                    limits["keepGoing"]["mode"].as_str(),
                    Some("fail" | "wallet")
                )
                && limits["wallet"]["balanceDollars"]
                    .as_f64()
                    .is_some_and(|balance| balance >= 0.0)
                && capacity.is_some_and(|(active, maximum)| active < maximum)
                && plan["vmHoursRemaining"].as_f64().is_some_and(|hours| {
                    hours >= headroom / 3600.0 && allowance.is_some_and(|total| hours <= total)
                })
                && limits["subscriptionRemainingSeconds"]
                    .as_u64()
                    .is_some_and(|seconds| { seconds >= u64::from(INCLUDED_HEADROOM_SECONDS) })
                && end.is_some_and(|end| end
                    > OffsetDateTime::now_utc()
                        + time::Duration::seconds(i64::from(INCLUDED_HEADROOM_SECONDS)))
                && limits["starts"]["unlimited"] == false
                && ["minute", "hour", "day"]
                    .iter()
                    .all(|window| included_window(&limits["starts"][window]))
                && default_available,
            "Boat cannot confirm a zero-dollar personal start, three included starts per rolling window, and 35 minutes of included runtime in the current period"
        );
        Ok(quote)
    }

    fn check_holds(&self, id: &str) -> Result<()> {
        match fs::metadata(&self.keep) {
            Ok(metadata) => ensure!(metadata.is_file(), "Boat hold file is not a regular file"),
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && fs::symlink_metadata(&self.keep)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(());
            }
            Err(_) => return Err(anyhow!("Boat hold file is unreadable")),
        }
        let holds = fs::read_to_string(&self.keep).context("read Boat hold file")?;
        for hold in holds.lines().map(str::trim).filter(|line| !line.is_empty()) {
            ensure!(sandbox_id(hold), "Boat hold file is malformed");
            ensure!(hold != id, "Boat sandbox is held");
        }
        Ok(())
    }

    pub fn lookup(&self, task: &str, incarnation: &str) -> Result<Option<Sandbox>> {
        let task_label = format!("task={task}");
        let incarnation_label = format!("omb-incarnation={incarnation}");
        let response = self.json(
            &[
                "list",
                "--all",
                "--label",
                "project=omb-boat",
                "--label",
                &task_label,
                "--label",
                &incarnation_label,
            ],
            "label lookup",
        )?;
        let rows = array(&response, "sandboxes")?;
        ensure!(rows.len() <= 1, "Boat labels matched multiple sandboxes");
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let sandbox: Sandbox = serde_json::from_value(row.clone())
            .map_err(|_| anyhow!("Boat lookup omitted ownership, type, state or labels"))?;
        ensure!(
            sandbox_id(&sandbox.id)
                && sandbox.access == "owner"
                && sandbox.class == "default"
                && sandbox.snapshots
                && row.get("team") == Some(&Value::Null)
                && row["teamId"].is_null()
                && row["teamRole"].is_null()
                && row["visibility"].is_null()
                && sandbox.billing_multiplier == 1.0
                && sandbox
                    .labels
                    .get("project")
                    .is_some_and(|label| label == PROJECT)
                && sandbox
                    .labels
                    .get("task")
                    .is_some_and(|label| label == task)
                && sandbox
                    .labels
                    .get("omb-incarnation")
                    .is_some_and(|label| label == incarnation),
            "Boat returned an unexpected sandbox or owner"
        );
        self.check_holds(&sandbox.id)?;
        Ok(Some(sandbox))
    }

    pub fn create(&self, task: &str, incarnation: &str, quote: StartQuote) -> Result<StartReply> {
        self.check_holds("")?;
        quote.require_fresh()?;
        let output = self.output([
            "new",
            "--personal",
            "--name",
            "Independent Home",
            "--type",
            "default",
            "--ttl",
            &TTL_SECONDS.to_string(),
            "--fail-fast",
            "--no-env",
            "--network",
            "open",
            "--inbound",
            "boat-only",
            "--label",
            "project=omb-boat",
            "--label",
            &format!("task={task}"),
            "--label",
            &format!("omb-incarnation={incarnation}"),
            "--json",
        ])?;
        Ok(start_reply(&output))
    }

    pub fn resume(&self, id: &str, quote: StartQuote) -> Result<StartReply> {
        self.check_holds(id)?;
        quote.require_fresh()?;
        let output = self.output([
            "resume",
            id,
            "--no-env",
            "--ttl",
            &TTL_SECONDS.to_string(),
            "--fail-fast",
            "--json",
        ])?;
        Ok(start_reply(&output))
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        self.check_holds(id)?;
        self.run(&["stop", id, "--json"], "stop")
    }

    fn exec_receipt(&self, id: &str, argv: &[&str], timeout_seconds: &str) -> Result<ExecReceipt> {
        self.check_holds(id)?;
        let args = ["exec", id, "--timeout", timeout_seconds, "--json", "--"];
        let reply = self.output(args.into_iter().chain(argv.iter().copied()))?;
        ensure!(
            reply.status.success(),
            "Boat runtime command failed; remote stage remains unconfirmed"
        );
        let receipt: ExecReceipt = serde_json::from_slice(&reply.stdout)
            .map_err(|_| anyhow!("invalid Boat exec receipt; remote stage remains unconfirmed"))?;
        ensure!(
            receipt.success
                && receipt.exit_code == 0
                && !receipt.timed_out
                && !receipt.launcher_failed
                && !receipt.oom_killed
                && receipt.signal.is_none(),
            "Boat exec receipt did not confirm command success; remote stage remains unconfirmed"
        );
        ensure!(
            !receipt.stdout_truncated && !receipt.stderr_truncated,
            "Boat exec receipt shows truncated output; remote stage remains unconfirmed"
        );
        Ok(receipt)
    }

    pub fn exec(&self, id: &str, argv: &[&str]) -> Result<()> {
        self.exec_receipt(id, argv, "300")?;
        Ok(())
    }

    pub fn start_runtime(&self, id: &str, runtime: &str) -> Result<()> {
        self.exec_receipt(id, &[runtime, "start"], "420")?;
        Ok(())
    }

    pub fn exec_text(&self, id: &str, argv: &[&str]) -> Result<String> {
        let receipt = self.exec_receipt(id, argv, "300")?;
        ensure!(
            receipt.stdout.len() <= 1024,
            "Boat command reply exceeded its receipt limit"
        );
        Ok(receipt.stdout)
    }

    pub fn require_binary_digests(&self, id: &str, paths: &[&str], expected: &str) -> Result<()> {
        let argv: Vec<_> = ["sha256sum", "--"]
            .into_iter()
            .chain(paths.iter().copied())
            .collect();
        let receipt = self.exec_receipt(id, &argv, "300")?;
        ensure!(
            receipt.stderr.is_empty() && receipt.stdout == expected,
            "Boat did not confirm the exact live binary or manifest digest"
        );
        Ok(())
    }

    pub fn put(&self, id: &str, local: &Path, remote: &str) -> Result<()> {
        self.check_holds(id)?;
        ensure!(
            self.output([
                OsStr::new("files"),
                OsStr::new("put"),
                OsStr::new(id),
                local.as_os_str(),
                OsStr::new(remote),
                OsStr::new("--json"),
            ])?
            .status
            .success(),
            "Boat file upload failed"
        );
        Ok(())
    }

    pub fn scp(&self, id: &str, local: &Path, remote: &str) -> Result<()> {
        self.check_holds(id)?;
        let destination = format!("{id}:{remote}");
        ensure!(
            self.output([
                OsStr::new("scp"),
                local.as_os_str(),
                OsStr::new(&destination),
                OsStr::new("--json"),
            ])?
            .status
            .success(),
            "Boat SCP failed while transferring an opaque file"
        );
        Ok(())
    }

    fn network(&self, id: &str) -> Result<(bool, Vec<String>)> {
        self.check_holds(id)?;
        let value = self.json(&["network", "get", id], "network read")?;
        let policy = &value["network"];
        ensure!(
            policy["mode"] == "open"
                && policy["inbound"] == "boat-only"
                && matches!(policy["status"].as_str(), Some("enforced" | "pending")),
            "Boat did not confirm the requested network policy"
        );
        let sources = serde_json::from_value(policy["inboundAllow"].clone())
            .map_err(|_| anyhow!("Boat did not return the direct inbound list"))?;
        Ok((policy["status"] == "enforced", sources))
    }

    pub fn require_network(&self, id: &str) -> Result<()> {
        let (enforced, sources) = self.network(id)?;
        ensure!(
            enforced && sources.is_empty(),
            "Boat-only inbound isolation is not confirmed"
        );
        Ok(())
    }

    pub fn open_transfer(&self, id: &str, source: Ipv4Addr) -> Result<()> {
        self.require_network(id)?;
        self.check_holds(id)?;
        self.run(
            &[
                "network",
                "set",
                id,
                "--allow-from",
                &source.to_string(),
                "--wait",
                "--json",
            ],
            "open single-host transfer",
        )?;
        let (enforced, sources) = self.network(id)?;
        ensure!(
            enforced && single_source(&sources, source),
            "Boat did not enforce the dedicated host transfer exception"
        );
        Ok(())
    }

    pub fn close_transfer(&self, id: &str, source: Ipv4Addr, running: bool) -> Result<()> {
        let (enforced, sources) = self.network(id)?;
        if sources.is_empty() && (enforced || !running) {
            return Ok(());
        }
        ensure!(
            sources.is_empty() || single_source(&sources, source),
            "Boat inbound list contains unrelated entries; inspect without resetting it"
        );
        self.check_holds(id)?;
        let mut args = vec!["network", "set", id, "--inbound", "boat-only", "--json"];
        if running {
            args.push("--wait");
        }
        let _ = self.run(&args, "close single-host transfer");
        let (enforced, sources) = self.network(id)?;
        ensure!(
            sources.is_empty() && (enforced || !running),
            "Boat has not confirmed closure of the temporary inbound exception"
        );
        Ok(())
    }

    pub fn host(&self, sandbox: &Sandbox, directory: &Path) -> Result<Hosting> {
        let id = &sandbox.id;
        self.check_holds(id)?;
        let value = self.json(
            &["host", id, "8787", "--private", "--localhost"],
            "host private port",
        )?;
        ensure!(
            value["access"] == "private"
                && value["isProtected"] == true
                && value["localhost"] == true
                && value["port"] == 8787
                && value["sandboxId"] == id.as_str(),
            "Boat did not confirm a private port"
        );
        let url = value["url"]
            .as_str()
            .context("Boat did not return a private port URL")?;
        let url = Url::parse(url).map_err(|_| anyhow!("invalid Boat port URL"))?;
        let origin = url.origin().ascii_serialization();
        https_origin(&origin)?;
        ensure!(
            sandbox.matches_runtime_origin(&origin)
                && url.path() == "/"
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none(),
            "unexpected Boat port origin"
        );
        let mut token = None;
        let mut generation = None;
        for (name, value) in url.query_pairs() {
            ensure!(credential(&value), "invalid private port query value");
            match name.as_ref() {
                "_token" if token.is_none() => token = Some(value),
                "_generation" if generation.is_none() => generation = Some(value),
                _ => return Err(anyhow!("unexpected Boat private port query parameters")),
            }
        }
        ensure!(token.is_some(), "Boat private port token is missing");
        let query = url.query().context("Boat private port query is missing")?;
        let port_auth = Request {
            origin: &origin,
            path: &format!("/?{query}"),
            headers: &[],
            body: None,
        }
        .port_cookie(directory)?;
        Ok(Hosting { origin, port_auth })
    }

    pub fn create_key(&self, id: &str, name: &str) -> Result<Key> {
        self.check_holds(id)?;
        let reply = self.json(
            &[
                "api-key",
                "create",
                name,
                "--sandbox",
                id,
                "--actions",
                ACTIONS,
                "--ttl",
                "30d",
            ],
            "issue scoped Worker key",
        )?;
        self.import_key(id, name, &reply)
    }

    pub fn key_inventory(&self, id: &str) -> Result<KeyInventory> {
        self.check_holds(id)?;
        let reply = self.json(&["api-key", "list"], "list scoped keys")?;
        // The official CLI can omit the API catalog. An empty inventory does
        // not show whether the caller can see the account's keys.
        ensure!(reply.is_object(), "invalid Boat key inventory");
        let records = array(&reply, "apiKeys")?;
        ensure!(
            ["teamId", "teamRole", "team"]
                .iter()
                .all(|field| reply[*field].is_null())
                && records.iter().all(|key| key["teamId"].is_null()),
            "Boat key inventory contradicts the personal owner context"
        );
        ensure!(
            records.iter().all(|key| {
                key["id"].as_str().is_some_and(|id| !id.is_empty()) && key["name"].is_string()
            }),
            "Boat key inventory contains an incomplete record"
        );
        Ok(KeyInventory(records.clone()))
    }

    pub fn key_id(&self, id: &str, name: &str, known_id: Option<&str>) -> Result<Option<String>> {
        let inventory = self.key_inventory(id)?;
        Ok(inventory
            .record(id, name, known_id)?
            .and_then(|key| key["id"].as_str().map(str::to_owned)))
    }

    pub fn import_key(&self, id: &str, name: &str, reply: &Value) -> Result<Key> {
        let key = Key::from_reply(id, name, reply)?;
        let inventory = self.key_inventory(id)?;
        let record = inventory
            .record(id, name, Some(&key.id))?
            .context("Boat did not list the scoped Worker key")?;
        self.verify_key(id, &key, record)?;
        Ok(key)
    }

    pub fn key_days(&self, id: &str, name: &str, key: &Key) -> Result<i64> {
        let inventory = self.key_inventory(id)?;
        let record = inventory
            .record(id, name, Some(&key.id))?
            .context("missing Worker key")?;
        key.verify_record(record)?;
        let expires = key_expiry(record)?;
        if record["expired"] == true {
            return Ok(0);
        }
        let remaining = expires - OffsetDateTime::now_utc();
        // Round positive fractions up, so a valid key never looks expired.
        Ok(remaining.whole_days()
            + i64::from(
                remaining.is_positive()
                    && remaining != time::Duration::days(remaining.whole_days()),
            ))
    }

    pub fn verify_renewal_key(
        &self,
        id: &str,
        inventory: &KeyInventory,
        name: &str,
        key: &Key,
    ) -> Result<()> {
        let record = inventory
            .record(id, name, Some(&key.id))?
            .context("Boat did not list the renewal key")?;
        let created = timestamp(&record["createdAt"])
            .context("Boat renewal key creation time is missing or invalid")?;
        let expires = key_expiry(record)?;
        ensure!(
            expires > OffsetDateTime::now_utc()
                && expires > created
                && expires - created <= time::Duration::days(30),
            "Boat renewal key must be active and scoped to at most 30 days"
        );
        self.verify_key(id, key, record)
    }

    fn verify_key(&self, id: &str, key: &Key, record: &Value) -> Result<()> {
        key.verify_record(record)?;
        ensure!(
            record["expired"] != true,
            "private key does not match the live Boat key record"
        );
        let secret = &key.secret;
        let (status, response) = self.key_probe(id, secret)?;
        ensure!(
            status == 200 && response["ok"] == true && response["sandbox"]["id"] == id,
            "scoped Worker key could not read its assigned sandbox"
        );
        let auth = format!("Bearer {secret}");
        let access: Value = Request {
            origin: "https://boat.dev",
            path: "/api/v1/api-keys",
            headers: &[("Authorization", &auth), ("X-Boat-Org", "personal")],
            body: None,
        }
        .json()?;
        ensure!(
            access["ok"] == true && access["apiKeys"].as_array().is_some_and(Vec::is_empty),
            "Worker credential can see account-level key records"
        );
        Ok(())
    }

    fn key_probe(&self, id: &str, secret: &str) -> Result<(u16, Value)> {
        self.check_holds(id)?;
        ensure!(
            sandbox_id(id) && credential(secret),
            "invalid stored Boat credential"
        );
        let auth = format!("Bearer {secret}");
        Request {
            origin: "https://boat.dev",
            path: &format!("/api/v1/sandboxes/{id}"),
            headers: &[("Authorization", &auth), ("X-Boat-Org", "personal")],
            body: None,
        }
        .response()
    }

    pub fn verify_key_retired(&self, id: &str, key: &Key, allow_expired: bool) -> Result<()> {
        let (status, reply) = self.key_probe(id, &key.secret)?;
        let expired = reply["error"] == "api_key_expired"
            || (reply["code"] == "api_key_expired" && reply["error"]["code"] == "api_key_expired");
        ensure!(
            (status == 401 && reply["ok"] == false)
                || (allow_expired && status == 403 && reply["ok"] != true && expired),
            "Boat did not reject authentication with the retired Worker key"
        );
        Ok(())
    }

    pub fn revoke_key(&self, id: &str, known_id: &str) -> Result<()> {
        self.check_holds(id)?;
        ensure!(valid_key_id(known_id), "invalid stored Boat key ID");
        let reply = self.json(&["api-key", "revoke", known_id], "revoke Worker key")?;
        ensure!(
            (reply["ok"] == true || reply["apiKeys"].is_array())
                && reply["error"].is_null()
                && reply["event"] != "error"
                && reply.get("id").is_none_or(|id| id == known_id)
                && reply.get("revoked").is_none_or(|revoked| revoked == true)
                && reply.get("status").is_none_or(|status| status == 200)
                && reply.get("apiKeys").is_none_or(|keys| {
                    keys.as_array().is_some_and(|records| {
                        records
                            .iter()
                            .all(|record| record["id"].as_str().is_some_and(|id| id != known_id))
                    })
                }),
            "invalid Boat key revocation reply"
        );
        Ok(())
    }

    pub fn verify_key_usage(&self, id: &str, name: &str, key: &Key) -> Result<()> {
        self.check_holds(id)?;
        ensure!(valid_key_id(&key.id), "invalid stored Boat key ID");
        // Boat documents that owner access to exact-key usage survives revocation.
        let record = self.json(&["api-key", "usage", &key.id], "read exact key usage")?;
        matching_key(&record, name, id)?;
        key.verify_record(&record)
    }
}

impl Key {
    pub fn verify_record(&self, record: &Value) -> Result<()> {
        let secret = &self.secret;
        ensure!(
            secret.starts_with("boat_") && credential(secret),
            "invalid Worker key format"
        );
        let prefix = record["keyPrefix"]
            .as_str()
            .context("Boat key prefix is missing")?;
        let last_four = record["keyLastFour"]
            .as_str()
            .context("Boat key suffix is missing")?;
        ensure!(
            record["id"] == self.id
                && !prefix.is_empty()
                && last_four.len() == 4
                && secret.starts_with(prefix)
                && secret.ends_with(last_four),
            "private key does not match the live Boat key record"
        );
        Ok(())
    }

    pub fn from_reply(id: &str, name: &str, reply: &Value) -> Result<Self> {
        ensure!(
            reply.get("ok").is_none_or(|ok| ok == true),
            "Boat key creation was refused"
        );
        Ok(Self {
            id: matching_key(&reply["apiKey"], name, id)?.to_owned(),
            secret: reply["secret"]
                .as_str()
                .context("Boat did not return the Worker key")?
                .to_owned(),
        })
    }
}

fn single_source(sources: &[String], source: Ipv4Addr) -> bool {
    let source = source.to_string();
    matches!(sources, [only] if only == &source || only.strip_suffix("/32") == Some(&source))
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>> {
    ensure!(
        value["pageInfo"].is_null()
            || (value["pageInfo"]["hasMore"] == false && value["pageInfo"]["nextCursor"].is_null()),
        "Boat lookup returned an incomplete page"
    );
    value
        .as_array()
        .or_else(|| value[field].as_array())
        .context("Boat reply is missing its list")
}

fn scoped_key_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}

fn valid_key_id(id: &str) -> bool {
    scoped_key_id(id) || (id.starts_with("sak_") && credential(id))
}

fn timestamp(value: &Value) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value.as_str()?, &Rfc3339).ok()
}

fn key_expiry(record: &Value) -> Result<OffsetDateTime> {
    let expires =
        timestamp(&record["expiresAt"]).context("Boat renewal key must have a finite expiry")?;
    ensure!(
        record["scope"]
            .get("expiresAt")
            .is_none_or(|value| timestamp(value) == Some(expires)),
        "Boat renewal key must be active and scoped to at most 30 days"
    );
    Ok(expires)
}

fn matching_key<'a>(key: &'a Value, name: &str, id: &str) -> Result<&'a str> {
    let key_id = key["id"].as_str().context("Boat key is missing its ID")?;
    let actions = key["scope"]["actions"]
        .as_array()
        .context("Boat key is missing its actions")?;
    let mut expected = ACTIONS.split(',').collect::<Vec<_>>();
    expected.sort_unstable();
    let mut observed = actions.iter().filter_map(Value::as_str).collect::<Vec<_>>();
    observed.sort_unstable();
    ensure!(
        key["name"] == name
            && key["teamId"].is_null()
            && key["sandboxId"].is_null()
            && ((key_id.starts_with("sak_") && credential(key_id))
                || (scoped_key_id(key_id) && key["credentialLane"] == "scoped-v1"))
            && key["scope"]["sandboxes"] == serde_json::json!([id])
            && key["scope"]["restriction"] == "limited"
            && key["scope"]["environments"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && actions.len() == expected.len()
            && observed == expected,
        "Boat key does not have the requested single-machine scope"
    );
    Ok(key_id)
}

#[cfg(test)]
mod tests {
    use super::Boat;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn bounded_output_times_out_stalled_children_and_open_pipes() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("slow-boat", "#!/bin/sh\nexec sleep 30\n"),
            ("leaky-boat", "#!/bin/sh\n(sleep 2) &\nexit 0\n"),
        ] {
            let script = dir.path().join(name);
            fs::write(&script, body).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let boat = Boat::open(Some(script))
                .unwrap()
                .with_timeout(Duration::from_millis(150));
            let start = Instant::now();
            let error = boat.output(["list"]).unwrap_err();
            assert!(error.to_string().contains("timed out"), "{name}: {error}");
            assert!(start.elapsed() < Duration::from_secs(1), "{name}");
        }
    }
}
