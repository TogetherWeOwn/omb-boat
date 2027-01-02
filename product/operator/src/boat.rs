use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind::NotFound, Read};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use omb_home::parse_rfc3339_ns as rfc3339;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{Request, credential, https_origin};
use crate::{Ensure, key_name, private};

const PROJECT: &str = "omb-boat";
const TTL_SECONDS: u32 = 1800;
const HEADROOM: u32 = TTL_SECONDS + 300;
const MIN_STARTS: u64 = 3;
const MAX_QUOTE_TIME: Duration = Duration::from_secs(10);
const SEC_NS: i128 = 1_000_000_000;
const DAY_NS: i128 = 86_400 * SEC_NS;
pub const ACTIONS: &str =
    "sandbox.read,sandbox.resume,sandbox.update,sandbox.stop,exec,account.read";

fn now_ns() -> Result<i128> {
    let d = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(d.as_nanos().try_into()?)
}

fn ts_ns(v: &Value) -> Option<i128> {
    rfc3339(v.as_str()?)
}

fn text<'a>(v: &'a Value, msg: &'static str) -> Result<&'a str> {
    v.as_str().context(msg)
}

fn all_null(v: &Value, keys: &str) -> bool {
    keys.split(' ').all(|k| v[k].is_null())
}

pub struct Boat(PathBuf, PathBuf, Option<Duration>);

pub struct StartQuote(Instant);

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
#[serde(rename_all = "camelCase")]
pub struct Sandbox {
    pub id: String,
    pub state: String,
    subdomain: String,
    access: String,
    #[serde(rename = "type")]
    class: String,
    snapshots: bool,
    snapshot_available: Option<bool>,
    stopped_at: Option<String>,
    archive_after: Option<String>,
    data_expired_at: Option<String>,
    stop: Option<Stop>,
    billing_multiplier: f64,
    labels: BTreeMap<String, String>,
}

impl Sandbox {
    fn stop_terminal(&self) -> bool {
        let term = |s: &Stop| matches!(s.status.as_str(), "completed" | "failed" | "superseded");
        self.stop.as_ref().is_none_or(term)
    }

    pub fn matches_runtime_origin(&self, origin: &str) -> bool {
        let ch = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let sub = &self.subdomain;
        let ok = (1..=58).contains(&sub.len()) && sub.bytes().all(ch);
        ok && origin == format!("https://{sub}-8787.on.boat.dev")
    }

    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "running" | "idle") && self.stop_terminal()
    }

    pub fn stopped(&self) -> bool {
        let done = |s: &Stop| s.status == "completed" && !s.forced && s.error.is_none();
        let st = matches!(self.state.as_str(), "stopped" | "archived");
        let off = (self.stop.as_ref().is_some_and(done) && st)
            || (self.state == "archived" && self.stop.is_none());
        let at = self.stopped_at.as_deref().and_then(rfc3339).is_some();
        let clean = self.archive_after.is_none() && self.data_expired_at.is_none();
        off && self.snapshot_available == Some(true) && at && clean
    }

    pub fn permits_loss_attestation(&self) -> bool {
        let err = self.state == "error" && self.archive_after.is_none() && self.stop_terminal();
        self.stopped() || err
    }

    pub fn legacy_fencing(&self) -> bool {
        (self.stop.is_some() && self.stopped()) || self.next_fence_stop(None).is_some()
    }

    pub fn next_fence_stop(&self, req: Option<&FenceStop>) -> Option<FenceStop> {
        let Some(s) = self.running().then_some(&self.stop)? else {
            return req.is_none().then_some(FenceStop { previous_id: None });
        };
        let id = s.id.as_deref()?.strip_prefix("stop_")?;
        let ok = matches!(id.len(), 16 | 32) && private::is_hex(id);
        let retry = matches!(s.status.as_str(), "failed" | "superseded");
        let fresh = !req.is_some_and(|r| !retry || s.id == r.previous_id);
        let prev = s.id.clone();
        (ok && fresh).then_some(FenceStop { previous_id: prev })
    }
}

#[derive(Deserialize, Serialize)]
pub struct Hosting {
    pub origin: String,
    pub port_auth: String,
}

impl Hosting {
    pub fn cookie(&self) -> String {
        format!("_port_auth={}", self.port_auth)
    }
}

#[derive(Deserialize, Serialize)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

pub struct KeyInventory(Vec<Value>);

impl KeyInventory {
    pub fn record(&self, sb: &str, name: &str, known: Option<&str>) -> Result<Option<&Value>> {
        let hit = |k: &&Value| k["name"] == name || known.is_some_and(|id| k["id"] == id);
        let mut hits = self.0.iter().filter(hit);
        let Some(rec) = hits.next() else {
            return Ok(None);
        };
        (hits.next().is_none()).or_bail("multiple keys match Worker key")?;
        let id = matching_key(rec, name, sb)?;
        (known.is_none_or(|k| id == k)).or_bail("Boat returned a different Worker key ID")?;
        (self.0.iter().filter(|k| k["id"] == id).count() == 1).or_bail("multiple keys match ID")?;
        Ok(Some(rec))
    }

    fn require(&self, sb: &str, name: &str, id: &str, msg: &'static str) -> Result<&Value> {
        self.record(sb, name, Some(id))?.context(msg)
    }

    pub fn has_worker_key(&self, base: &str, known: Option<&str>, except: &[&str]) -> bool {
        let pfx = format!("{base}-");
        self.0.iter().any(|k| {
            let n = k["name"].as_str().unwrap_or_default();
            let hit = !except.contains(&n) && (n == base || n.starts_with(&pfx));
            known.is_some_and(|id| k["id"] == id) || hit
        })
    }

    pub fn check_clean(&self, inc: &str, known: Option<&str>, except: &[&str]) -> Result<()> {
        let ok = !self.has_worker_key(&key_name(inc), known, except);
        ok.or_bail("another Worker key remains; reconcile with Boat owner")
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
    #[serde(deserialize_with = "Deserialize::deserialize")]
    signal: Option<String>,
    stdout_truncated: bool,
    stderr_truncated: bool,
    stdout: String,
    stderr: String,
}

fn is_no_ready_machine(out: &Output) -> bool {
    let (so, se) = (&out.stdout, &out.stderr);
    let stream = match (out.status.success(), so.is_empty(), se.is_empty()) {
        (false, false, true) => so,
        (false, true, false) => se,
        _ => return false,
    };
    let Ok(r) = serde_json::from_slice::<Value>(stream) else {
        return false;
    };
    let is_c = |v: &Value| v == "no_ready_machine";
    let (code, err) = (r.get("code"), r.get("error"));
    let nested = err.and_then(|e| e.get("code"));
    let st503 = |v: Option<&Value>| v.is_none_or(|x| *x == 503);
    let cli = r["event"] == "error" && code.is_some_and(is_c) && r["status"] == 503;
    let errs = [code, nested, err.filter(|v| v.is_string())];
    let any_c = errs.into_iter().flatten().any(is_c);
    let all_c = [code, nested].into_iter().flatten().all(is_c);
    let ok = (r["ok"] == false || cli) && r.get("ok").is_none_or(|v| v == false);
    let st = st503(r.get("status")) && st503(err.and_then(|e| e.get("status")));
    let ev = r.get("event").is_none_or(|v| v == "error");
    ok && st && ev && all_null(&r, "id sandboxId sandbox sandboxes") && any_c && all_c
}

fn sandbox_id(id: &str) -> bool {
    let ch = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let ok = |s: &str| (1..=32).contains(&s.len()) && s.bytes().all(ch);
    id.strip_prefix("bx_").is_some_and(ok)
}

fn spawn_pipe(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = tx.send(pipe.read_to_end(&mut buf).map(|_| buf));
    });
    rx
}

impl Boat {
    pub fn open(program: Option<PathBuf>) -> Result<Self> {
        let abs = program.as_ref().is_none_or(|p| p.is_absolute());
        abs.or_bail("Boat CLI override must be an absolute path")?;
        let home = std::env::home_dir().context("find Boat hold file")?;
        (home.is_absolute()).or_bail("home directory must be absolute")?;
        let keep = home.join(".local/state/boat-clean/keep");
        Ok(Self(program.unwrap_or_else(|| "boat".into()), keep, None))
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.2 = Some(timeout);
        self
    }

    fn output(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Output> {
        let mut cmd = Command::new(&self.0);
        cmd.args(["--org", "personal", "--no-update"]).args(args);
        cmd.stdin(Stdio::null());
        for k in ["BOAT_API_URL", "BOAT_API_KEY", "BOAT_ORG"] {
            cmd.env_remove(k);
        }
        let Some(timeout) = self.2 else {
            return cmd.output().context("launch Boat CLI");
        };
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().context("launch Boat CLI")?;
        let out = spawn_pipe(child.stdout.take().context("capture stdout")?);
        let err = spawn_pipe(child.stderr.take().context("capture stderr")?);
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(st) = child.try_wait().context("wait for Boat CLI")? {
                break st;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Boat CLI timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let read = |rx: mpsc::Receiver<std::io::Result<Vec<u8>>>, n| match rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(r) => r.with_context(|| format!("read Boat {n}")),
            Err(RecvTimeoutError::Timeout) => bail!("Boat CLI timed out"),
            Err(RecvTimeoutError::Disconnected) => bail!("read Boat {n}"),
        };
        Ok(Output {
            status,
            stdout: read(out, "stdout")?,
            stderr: read(err, "stderr")?,
        })
    }

    fn json_words(&self, id: Option<&str>, cmd: &str, op: &str) -> Result<Value> {
        if let Some(id) = id {
            self.check_holds(id)?;
        }
        let out = self.output(cmd.split(' ').chain(["--json"]))?;
        ensure!(out.status.success(), "Boat {op} failed; reconcile");
        let val: Value =
            serde_json::from_slice(&out.stdout).map_err(|_| anyhow!("invalid Boat {op} reply"))?;
        ensure!(val.get("ok").is_none_or(|v| v == true), "Boat {op} refused");
        Ok(val)
    }

    fn run_words(&self, id: &str, cmd: &str, err: &str) -> Result<()> {
        self.check_holds(id)?;
        (self.output(cmd.split(' '))?.status.success()).or_bail(err)
    }

    pub fn require_retention(&self) -> Result<()> {
        let p = self.json_words(None, "data-retention status", "data retention")?;
        let ok = p["enabled"] == false && p["snapshotsOff"] == false;
        ok.or_bail("Boat did not confirm disk retention and snapshots")
    }

    pub fn require_included_start(&self) -> Result<StartQuote> {
        let quote = StartQuote(Instant::now());
        let l = self.json_words(None, "limits", "limits")?;
        let fresh = quote.0.elapsed() <= MAX_QUOTE_TIME;
        fresh.or_bail("Boat limits quote expired before dispatch")?;
        let (plan, head) = (&l["planIncluded"], f64::from(HEADROOM));
        let u = |v: &Value, k: &str| v[k].as_u64();
        let f = |v: &Value, k: &str| v[k].as_f64();
        let types = l["machineTypes"].as_array().into_iter().flatten();
        let mut defs = types.filter(|m| m["type"] == "default");
        let avail = |m: &Value| m["available"] == true && m["reason"].is_null();
        let def = defs.next().is_some_and(avail) && defs.next().is_none();
        let cap = u(&l, "activeSandboxes").zip(u(&l, "maxActiveSandboxes"));
        let cap = cap.is_some_and(|(a, m)| a < m);
        let hrs = f(plan, "vmHoursRemaining").zip(f(plan, "vmHours"));
        let hrs = hrs.is_some_and(|(h, t)| h >= head / 3600.0 && h <= t);
        let sub = u(&l, "subscriptionRemainingSeconds").is_some_and(|s| s >= u64::from(HEADROOM));
        let cutoff = now_ns().unwrap_or(i128::MAX) + i128::from(HEADROOM) * SEC_NS;
        let end = ts_ns(&plan["periodEnd"]).is_some_and(|e| e > cutoff);
        let win_ok = |w: &Value| {
            let lim = (u(w, "limit"), u(w, "used"), u(w, "remaining"));
            matches!(lim, (Some(l), Some(u), Some(r)) if r >= MIN_STARTS && l.checked_sub(u) == Some(r))
        };
        let s = &l["starts"];
        let win = win_ok(&s["minute"]) && win_ok(&s["hour"]) && win_ok(&s["day"]);
        let personal = l["canStart"] == true
            && all_null(&l, "teamId teamRole team nextSeat startWindowFull")
            && (l["linearSeats"].is_null() || u(&l, "linearSeats") == Some(0));
        let kg = &l["keepGoing"];
        let mode = matches!(kg["mode"].as_str(), Some("fail" | "wallet"));
        let wal = f(&l["wallet"], "balanceDollars").is_some_and(|b| b >= 0.0);
        let pr = f(&l, "nextStartDollars") == Some(0.0) && kg["enabled"] == false && mode && wal;
        let quota = cap && hrs && sub && end && l["starts"]["unlimited"] == false && win && def;
        (personal && pr && quota).or_bail("Boat cannot confirm a zero-dollar personal start")?;
        Ok(quote)
    }

    fn check_holds(&self, id: &str) -> Result<()> {
        match fs::metadata(&self.1) {
            Ok(m) => (m.is_file()).or_bail("Boat hold file is not a regular file")?,
            Err(e) if e.kind() == NotFound && private::is_missing(&self.1) => return Ok(()),
            Err(_) => bail!("Boat hold file is unreadable"),
        }
        let txt = fs::read_to_string(&self.1).context("read Boat hold file")?;
        for h in txt.lines().map(str::trim).filter(|l| !l.is_empty()) {
            sandbox_id(h).or_bail("Boat hold file is malformed")?;
            (h != id).or_bail("Boat sandbox is held")?;
        }
        Ok(())
    }

    pub fn lookup(&self, task: &str, inc: &str) -> Result<Option<Sandbox>> {
        let cmd = format!(
            "list --all --label project=omb-boat --label task={task} --label omb-incarnation={inc}"
        );
        let reply = self.json_words(None, &cmd, "label lookup")?;
        let rows = array(&reply, "sandboxes")?;
        (rows.len() <= 1).or_bail("Boat labels matched multiple sandboxes")?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let sb: Sandbox = serde_json::from_value(row.clone()).context("incomplete lookup")?;
        let lbl = |k, v| sb.labels.get(k).is_some_and(|l| l == v);
        let labels = lbl("project", PROJECT) && lbl("task", task) && lbl("omb-incarnation", inc);
        let own = sandbox_id(&sb.id) && sb.access == "owner" && sb.class == "default";
        let per =
            row.get("team") == Some(&Value::Null) && all_null(row, "teamId teamRole visibility");
        let ok = own && sb.snapshots && per && sb.billing_multiplier == 1.0 && labels;
        ok.or_bail("Boat returned an unexpected sandbox or owner")?;
        self.check_holds(&sb.id)?;
        Ok(Some(sb))
    }

    fn start(&self, id: &str, q: StartQuote, a: &[&str]) -> Result<bool> {
        self.check_holds(id)?;
        let fresh = q.0.elapsed() <= MAX_QUOTE_TIME;
        fresh.or_bail("Boat limits quote expired before dispatch")?;
        Ok(is_no_ready_machine(&self.output(a)?))
    }

    pub fn create(&self, task: &str, inc: &str, quote: StartQuote) -> Result<bool> {
        let rest = format!(
            "--type default --ttl {TTL_SECONDS} --fail-fast --no-env --network open --inbound boat-only --label project=omb-boat --label task={task} --label omb-incarnation={inc} --json"
        );
        let mut a = vec!["new", "--personal", "--name", "Independent Home"];
        a.extend(rest.split(' '));
        self.start("", quote, &a)
    }

    pub fn resume(&self, id: &str, quote: StartQuote) -> Result<bool> {
        let cmd = format!("resume {id} --no-env --ttl {TTL_SECONDS} --fail-fast --json");
        let a: Vec<_> = cmd.split(' ').collect();
        self.start(id, quote, &a)
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        self.run_words(id, &format!("stop {id} --json"), "Boat stop failed")
    }

    fn exec_in(&self, id: &str, a: &[&str], t: &str) -> Result<ExecReceipt> {
        self.check_holds(id)?;
        let pfx = ["exec", id, "--timeout", t, "--json", "--"];
        let reply = self.output(pfx.into_iter().chain(a.iter().copied()))?;
        (reply.status.success()).or_bail("Boat runtime command failed")?;
        let r: ExecReceipt =
            serde_json::from_slice(&reply.stdout).context("invalid Boat exec receipt")?;
        let ok = r.success && r.exit_code == 0 && !r.timed_out && !r.launcher_failed;
        let ok = ok && !r.oom_killed && r.signal.is_none();
        ok.or_bail("Boat exec receipt did not confirm command success")?;
        let trunc = r.stdout_truncated || r.stderr_truncated;
        (!trunc).or_bail("Boat exec receipt shows truncated output")?;
        Ok(r)
    }

    pub fn exec(&self, id: &str, a: &[&str]) -> Result<()> {
        self.exec_in(id, a, "300").map(|_| ())
    }

    pub fn start_runtime(&self, id: &str, runtime: &str) -> Result<()> {
        self.exec_in(id, &[runtime, "start"], "420").map(|_| ())
    }

    pub fn exec_text(&self, id: &str, a: &[&str]) -> Result<String> {
        let r = self.exec_in(id, a, "300")?;
        (r.stdout.len() <= 1024).or_bail("Boat command reply exceeded its receipt limit")?;
        Ok(r.stdout)
    }

    pub fn require_binary_digests(&self, id: &str, paths: &[&str], expected: &str) -> Result<()> {
        let mut a = vec!["sha256sum", "--"];
        a.extend_from_slice(paths);
        let r = self.exec_in(id, &a, "300")?;
        let ok = r.stderr.is_empty() && r.stdout == expected;
        ok.or_bail("Boat did not confirm live binary or manifest digest")
    }

    pub fn upload(&self, id: &str, local: &Path, remote: &str, scp: bool) -> Result<()> {
        self.check_holds(id)?;
        let (o, s, dst) = (OsStr::new, local.as_os_str(), format!("{id}:{remote}"));
        let (a, err) = if scp {
            (vec![o("scp"), s, o(&dst), o("--json")], "Boat SCP failed")
        } else {
            let put = vec![o("files"), o("put"), o(id), s, o(remote), o("--json")];
            (
                put,
                "Boat file upload failed; if file upload is blocked, use transfer option",
            )
        };
        (self.output(a)?.status.success()).or_bail(err)
    }

    fn network(&self, id: &str) -> Result<(bool, Vec<String>)> {
        let val = self.json_words(Some(id), &format!("network get {id}"), "network read")?;
        let p = &val["network"];
        let st = matches!(p["status"].as_str(), Some("enforced" | "pending"));
        let ok = p["mode"] == "open" && p["inbound"] == "boat-only" && st;
        ok.or_bail("Boat did not confirm network policy")?;
        let srcs = serde_json::from_value(p["inboundAllow"].clone()).context("missing inbound")?;
        Ok((p["status"] == "enforced", srcs))
    }

    pub fn require_network(&self, id: &str) -> Result<()> {
        let (enforced, srcs) = self.network(id)?;
        (enforced && srcs.is_empty()).or_bail("Boat-only inbound isolation is not confirmed")
    }

    pub fn open_transfer(&self, id: &str, source: Ipv4Addr) -> Result<()> {
        self.require_network(id)?;
        let cmd = format!("network set {id} --allow-from {source} --wait --json");
        self.run_words(id, &cmd, "Boat open transfer failed")?;
        let (enforced, srcs) = self.network(id)?;
        (enforced && single_source(&srcs, source)).or_bail("Boat did not enforce host transfer")
    }

    pub fn close_transfer(&self, id: &str, source: Ipv4Addr, running: bool) -> Result<()> {
        let done = |e, s: &[String]| s.is_empty() && (e || !running);
        let (e, srcs) = self.network(id)?;
        if done(e, &srcs) {
            return Ok(());
        }
        let ok = srcs.is_empty() || single_source(&srcs, source);
        ok.or_bail("Boat inbound list contains unrelated entries")?;
        let wait = if running { " --wait" } else { "" };
        let cmd = format!("network set {id} --inbound boat-only --json{wait}");
        let _ = self.run_words(id, &cmd, "close");
        let (e, srcs) = self.network(id)?;
        done(e, &srcs).or_bail("closure of the temporary inbound exception unconfirmed")
    }

    pub fn host(&self, sb: &Sandbox, dir: &Path) -> Result<Hosting> {
        let id = &sb.id;
        let cmd = format!("host {id} 8787 --private --localhost");
        let v = self.json_words(Some(id), &cmd, "host private port")?;
        let ok = v["access"] == "private" && v["isProtected"] == true && v["localhost"] == true;
        let ok = ok && v["port"] == 8787 && v["sandboxId"] == id.as_str();
        ok.or_bail("Boat did not confirm a private port")?;
        let url = text(&v["url"], "Boat did not return private port URL")?;
        let split = url.split_once("/?").filter(|_| !url.contains('#'));
        let (origin, query) = split.context("unexpected Boat port origin")?;
        https_origin(origin)?;
        (sb.matches_runtime_origin(origin)).or_bail("unexpected Boat port origin")?;
        let (mut tok, mut g) = (false, false);
        for pair in query.split('&') {
            let (name, val) = pair.split_once('=').context("unexpected Boat port query")?;
            credential(val).or_bail("invalid private port query value")?;
            match name {
                "_token" if !tok => tok = true,
                "_generation" if !g => g = true,
                _ => bail!("unexpected Boat port query"),
            }
        }
        tok.or_bail("Boat private port token is missing")?;
        let port_auth = Request(origin, &format!("/?{query}"), &[], None).port_cookie(dir)?;
        let origin = origin.to_owned();
        Ok(Hosting { origin, port_auth })
    }

    pub fn create_key(&self, id: &str, name: &str) -> Result<Key> {
        let cmd = format!("api-key create {name} --sandbox {id} --actions {ACTIONS} --ttl 30d");
        let reply = self.json_words(Some(id), &cmd, "issue scoped Worker key")?;
        self.import_key(id, name, &reply)
    }

    pub fn key_inventory(&self, id: &str) -> Result<KeyInventory> {
        let reply = self.json_words(Some(id), "api-key list", "list scoped keys")?;
        reply.is_object().or_bail("invalid Boat key inventory")?;
        let records = array(&reply, "apiKeys")?;
        let personal = all_null(&reply, "teamId teamRole team")
            && records.iter().all(|k| k["teamId"].is_null());
        personal.or_bail("inventory contradicts the personal owner context")?;
        let valid =
            |k: &Value| k["id"].as_str().is_some_and(|s| !s.is_empty()) && k["name"].is_string();
        (records.iter().all(valid)).or_bail("incomplete key record")?;
        Ok(KeyInventory(records.clone()))
    }

    pub fn has_key(&self, id: &str, name: &str, known: Option<&str>) -> Result<bool> {
        Ok(self.key_inventory(id)?.record(id, name, known)?.is_some())
    }

    pub fn import_key(&self, id: &str, name: &str, reply: &Value) -> Result<Key> {
        let key = Key::from_reply(id, name, reply)?;
        let inv = self.key_inventory(id)?;
        let rec = inv.require(id, name, &key.id, "Boat did not list the scoped key")?;
        self.verify_key(id, &key, rec)?;
        Ok(key)
    }

    pub fn key_days(&self, id: &str, name: &str, key: &Key) -> Result<i64> {
        let inv = self.key_inventory(id)?;
        let rec = inv.require(id, name, &key.id, "missing Worker key")?;
        key.verify_record(rec)?;
        let rem = key_expiry(rec)? - now_ns()?;
        let d = (rem / DAY_NS) as i64 + i64::from(rem > 0 && rem % DAY_NS != 0);
        Ok(if rec["expired"] == true { 0 } else { d })
    }

    pub fn check_renewal(&self, inv: &KeyInventory, id: &str, n: &str, k: &Key) -> Result<()> {
        let rec = inv.require(id, n, &k.id, "Boat did not list renewal key")?;
        let created = ts_ns(&rec["createdAt"]).context("renewal createdAt missing")?;
        let expires = key_expiry(rec)?;
        let ok = expires > now_ns()? && expires > created && expires - created <= 30 * DAY_NS;
        ok.or_bail("renewal key must be active and at most 30 days")?;
        self.verify_key(id, k, rec)
    }

    fn api_get(&self, id: &str, secret: &str, path: &str) -> Result<(u16, Value)> {
        self.check_holds(id)?;
        (sandbox_id(id) && credential(secret)).or_bail("invalid stored Boat credential")?;
        let auth = format!("Bearer {secret}");
        let hdrs = [("Authorization", auth.as_str()), ("X-Boat-Org", "personal")];
        Request("https://boat.dev", path, &hdrs, None).json_status(20)
    }

    fn verify_key(&self, id: &str, key: &Key, rec: &Value) -> Result<()> {
        key.verify_record(rec)?;
        (rec["expired"] != true).or_bail("key does not match the live Boat key record")?;
        let (st, resp) = self.api_get(id, &key.secret, &format!("/api/v1/sandboxes/{id}"))?;
        let ok = st == 200 && resp["ok"] == true && resp["sandbox"]["id"] == id;
        ok.or_bail("scoped key could not read its assigned sandbox")?;
        let (st, acc) = self.api_get(id, &key.secret, "/api/v1/api-keys")?;
        ensure!(st == 200, "private endpoint returned HTTP {st}");
        let ok = acc["ok"] == true && acc["apiKeys"].as_array().is_some_and(Vec::is_empty);
        ok.or_bail("Worker key can see account-level key records")
    }

    pub fn verify_key_retired(&self, id: &str, key: &Key, allow_expired: bool) -> Result<()> {
        let (st, r) = self.api_get(id, &key.secret, &format!("/api/v1/sandboxes/{id}"))?;
        let exp = r["error"] == "api_key_expired"
            || (r["code"] == "api_key_expired" && r["error"]["code"] == "api_key_expired");
        let ok = (st == 401 && r["ok"] == false)
            || (allow_expired && st == 403 && r["ok"] != true && exp);
        ok.or_bail("Boat did not reject authentication with retired key")
    }

    pub fn revoke_key(&self, id: &str, known_id: &str) -> Result<()> {
        valid_key_id(known_id).or_bail("invalid stored Boat key ID")?;
        let cmd = format!("api-key revoke {known_id}");
        let r = self.json_words(Some(id), &cmd, "revoke Worker key")?;
        let not_id = |v: &Value| v["id"].as_str().is_some_and(|s| s != known_id);
        let ks = r.get("apiKeys");
        let gone = ks.is_none_or(|ks| ks.as_array().is_some_and(|rs| rs.iter().all(not_id)));
        let f =
            r.get("id").is_none_or(|v| v == known_id) && r.get("revoked").is_none_or(|v| v == true);
        let ok = (r["ok"] == true || r["apiKeys"].is_array()) && r["error"].is_null();
        let st = r.get("status").is_none_or(|v| v == 200) && r["event"] != "error";
        (ok && st && f && gone).or_bail("invalid Boat key revocation reply")
    }

    pub fn verify_key_usage(&self, id: &str, name: &str, key: &Key) -> Result<()> {
        valid_key_id(&key.id).or_bail("invalid stored Boat key ID")?;
        let cmd = format!("api-key usage {}", key.id);
        let rec = self.json_words(Some(id), &cmd, "read exact key usage")?;
        matching_key(&rec, name, id)?;
        key.verify_record(&rec)
    }
}

impl Key {
    pub fn verify_record(&self, rec: &Value) -> Result<()> {
        let s = &self.secret;
        (s.starts_with("boat_") && credential(s)).or_bail("invalid Worker key")?;
        let pfx = text(&rec["keyPrefix"], "Boat key prefix is missing")?;
        let sfx = text(&rec["keyLastFour"], "Boat key suffix is missing")?;
        let ok = rec["id"] == self.id && !pfx.is_empty() && sfx.len() == 4;
        let ok = ok && s.starts_with(pfx) && s.ends_with(sfx);
        ok.or_bail("key does not match the live Boat key record")
    }

    pub fn from_reply(id: &str, name: &str, reply: &Value) -> Result<Self> {
        let ok = reply.get("ok").is_none_or(|ok| ok == true);
        ok.or_bail("Boat key creation was refused")?;
        let secret = text(&reply["secret"], "Boat did not return Worker key")?.to_owned();
        let id = matching_key(&reply["apiKey"], name, id)?.to_owned();
        Ok(Self { id, secret })
    }
}

fn single_source(sources: &[String], source: Ipv4Addr) -> bool {
    let s = source.to_string();
    matches!(sources, [only] if only == &s || only.strip_suffix("/32") == Some(&s))
}

fn array<'a>(v: &'a Value, field: &str) -> Result<&'a Vec<Value>> {
    let pi = &v["pageInfo"];
    let ok = pi.is_null() || (pi["hasMore"] == false && pi["nextCursor"].is_null());
    ok.or_bail("Boat lookup returned an incomplete page")?;
    v.as_array()
        .or_else(|| v[field].as_array())
        .context("Boat reply missing list")
}

fn scoped_key_id(id: &str) -> bool {
    let ok = id.len() == 36 && id.split('-').map(str::len).eq([8, 4, 4, 4, 12]);
    ok && id.split('-').all(private::is_hex)
}

fn valid_key_id(id: &str) -> bool {
    scoped_key_id(id) || (id.starts_with("sak_") && credential(id))
}

fn key_expiry(rec: &Value) -> Result<i128> {
    let exp = ts_ns(&rec["expiresAt"]).context("renewal key must have finite expiry")?;
    let sc = rec["scope"].get("expiresAt");
    (sc.is_none_or(|v| ts_ns(v) == Some(exp)))
        .or_bail("renewal key must be active and at most 30 days")?;
    Ok(exp)
}

fn matching_key<'a>(key: &'a Value, name: &str, id: &str) -> Result<&'a str> {
    let kid = text(&key["id"], "Boat key is missing its ID")?;
    let scope = &key["scope"];
    let acts = scope["actions"].as_array();
    let acts = acts.context("Boat key missing actions")?;
    let mut exp: Vec<_> = ACTIONS.split(',').collect();
    let mut obs: Vec<_> = acts.iter().filter_map(Value::as_str).collect();
    exp.sort_unstable();
    obs.sort_unstable();
    let id_ok = (kid.starts_with("sak_") && credential(kid))
        || (scoped_key_id(kid) && key["credentialLane"] == "scoped-v1");
    let envs = scope["environments"].as_array().is_some_and(Vec::is_empty);
    let sc_ok = scope["sandboxes"] == json!([id]) && scope["restriction"] == "limited" && envs;
    let ok = key["name"] == name && all_null(key, "teamId sandboxId") && id_ok && sc_ok;
    (ok && acts.len() == exp.len() && obs == exp)
        .or_bail("key lacks requested single-machine scope")?;
    Ok(kid)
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
        let cases = [
            ("slow-boat", "#!/bin/sh\nexec sleep 30\n"),
            ("leaky-boat", "#!/bin/sh\n(sleep 2) &\nexit 0\n"),
        ];
        for (name, body) in cases {
            let script = dir.path().join(name);
            fs::write(&script, body).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let boat = Boat::open(Some(script)).unwrap();
            let boat = boat.with_timeout(Duration::from_millis(150));
            let start = Instant::now();
            let err = boat.output(["list"]).unwrap_err();
            assert!(err.to_string().contains("timed out"), "{name}: {err}");
            assert!(start.elapsed() < Duration::from_secs(1), "{name}");
        }
    }
}
