use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const CONTROL: &str = "https://home.example.workers.dev";
const APP: &str = "https://home.example.com";
const UPGRADE: &str = "ghcr.io/milind-soni/openmausbot-cloud-home:next";
const ALIASES: &str = "@inst=install --runtime $R --vault $V|@rec=recover --runtime $R --vault $V|@exp=export --vault $V|@fnc=fence --vault $V|@act=activate --vault $V|@bind=bindings --approved-private-deployment --issue-key|@stg=renew-key stage --key-file $D/owner-candidate.json|@ab_c=renew-key abort --current-deployment-confirmed|@audit=check --verify-backup --vault $V|@cfm=confirm-runtime --previous $R --runtime $D/bin/next-runtime --vault $V --confirm-switch|@upg=upgrade-image --image ghcr.io/milind-soni/openmausbot-cloud-home:next --vault $V --confirm-upgrade|$R=$D/bin/runtime|$V=$D/bin/vault";

fn pjson(p: &Path, v: &Value) {
    fs::write(p, serde_json::to_vec(v).unwrap()).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o600)).unwrap();
}
fn rjson(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}
fn sha(p: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(p).unwrap()))
}
fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().mode() & 0o777
}
fn pval(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.into()))
}

fn set_key(root: &mut Value, k: &str, v: Option<Value>) {
    if let Some(i) = k.strip_prefix("@stop") {
        let m = &mut root["machines"][i.parse::<usize>().unwrap()];
        let s = json!({"state": "stopped", "stop": {"status": "completed", "forced": false}, "snapshotAvailable": true, "stoppedAt": "2026-03-01T04:30:00Z", "archiveAfter": null});
        m.as_object_mut()
            .unwrap()
            .extend(s.as_object().unwrap().clone());
        return;
    }
    let (pp, leaf) = match k.strip_prefix('/').and_then(|p| p.rsplit_once('/')) {
        Some((p, l)) => (format!("/{p}"), l),
        None => (String::new(), k.strip_prefix('/').unwrap_or(k)),
    };
    let par = if pp.is_empty() {
        root
    } else {
        root.pointer_mut(&pp).unwrap()
    };
    if let Some(d) = leaf.strip_prefix('!') {
        par.as_object_mut().unwrap().remove(d);
    } else if let Ok(i) = leaf.parse::<usize>() {
        par.as_array_mut().unwrap()[i] = v.unwrap();
    } else {
        par.as_object_mut().unwrap().insert(leaf.into(), v.unwrap());
    }
}

fn apply_spec(root: &mut Value, spec: &str) {
    for t in spec.split_whitespace() {
        match t.split_once('=') {
            Some((k, r)) => set_key(root, k, Some(pval(r))),
            None => set_key(root, t, None),
        }
    }
}
fn patch_json(p: &Path, spec: &str) {
    let mut doc = rjson(p);
    apply_spec(&mut doc, spec);
    pjson(p, &doc);
}

fn check_fields(doc: &Value, spec: &str, tag: &str) {
    for t in spec.split_whitespace() {
        if let Some(p) = t.strip_suffix("?str") {
            assert!(doc.pointer(p).is_some_and(Value::is_string), "{tag} {t}");
        } else if let Some(p) = t.strip_suffix("?absent") {
            assert!(doc.pointer(p).is_none(), "{tag} {t}");
        } else {
            let (p, r) = t.split_once('=').unwrap();
            let got = doc.pointer(p).cloned().unwrap_or(Value::Null);
            assert_eq!(got, pval(r), "{tag} {p}");
        }
    }
}

fn utc_plus_hours(hours: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let s = now.as_secs() + hours * 3600;
    let (h, z) = ((s % 86_400) / 3600, (s / 86_400) as i64 + 719_468);
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097) as u64);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe as i64 + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:00:00Z")
}

fn summary(out: Output, ok: bool) -> Value {
    assert_eq!(out.status.code(), Some(i32::from(!ok)), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.stderr.is_empty() && text.lines().count() == 1);
    for s in "private- https: boat_live synthetic pauseId exportKey vault.key".split(' ') {
        assert!(!text.contains(s));
    }
    let rep: Value = serde_json::from_str(&text).unwrap();
    assert!(rep["v"] == 1 && rep["ok"] == ok);
    rep
}

struct Lab(TempDir);

impl Lab {
    fn uninitialized() -> Self {
        let lab = Self(tempfile::tempdir().unwrap());
        let (bin, op) = (lab.rp("bin"), lab.rp("operator"));
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&op).unwrap();
        let p700 = fs::Permissions::from_mode(0o700);
        fs::set_permissions(&op, p700.clone()).unwrap();
        let fix = bin.join("fake.py");
        fs::write(&fix, include_bytes!("fake.py")).unwrap();
        fs::set_permissions(&fix, p700).unwrap();
        for p in ["boat", "curl"] {
            symlink(&fix, bin.join(p)).unwrap();
        }
        for p in ["vault", "runtime"] {
            fs::copy(&fix, bin.join(p)).unwrap();
        }
        lab.set_prov(&json!({"machines": [], "keys": [], "limits": {
            "ok": true, "canStart": true, "nextStartDollars": 0, "activeSandboxes": 0, "maxActiveSandboxes": 5, "hasSeatPlan": true,
            "wallet": {"balanceDollars": 12.5}, "keepGoing": {"enabled": false, "mode": "wallet"}, "subscriptionRemainingSeconds": 4000,
            "planIncluded": {"vmHours": 10, "vmHoursRemaining": 1.0, "periodEnd": "2099-12-31T23:59:59Z"},
            "starts": {"unlimited": false, "minute": {"limit": 5, "used": 2, "remaining": 3}, "hour": {"limit": 50, "used": 40, "remaining": 10}, "day": {"limit": 100, "used": 90, "remaining": 10}},
            "machineTypes": [{"type": "default", "available": true}],
        }}));
        lab
    }
    fn new() -> Self {
        let l = Self::uninitialized();
        l.init(None, None);
        l
    }
    fn with_app() -> Self {
        let l = Self::uninitialized();
        l.init(Some(json!(APP)), None);
        l
    }
    fn ready() -> Self {
        let l = Self::new();
        l.flow("ok: @inst | ok: start | issue");
        l
    }
    fn exported(m: &str) -> (Self, Value) {
        let l = Self::ready();
        let p = l.snapshot(1, None, m);
        l.ok("@exp");
        (l, p)
    }
    fn fenced(m: &str) -> (Self, Value) {
        let (l, p) = Self::exported(m);
        l.ok("@fnc");
        (l, p)
    }
    fn recovered() -> (Self, Value) {
        let (l, p) = Self::fenced("synthetic-write");
        l.flow("ok: @rec | ok: start | issue");
        (l, p)
    }
    fn signed() -> Self {
        let l = Self::with_app();
        l.flow("ok: @inst | ok: start | issue");
        l.pset(json!({"signedReports": {
            "health": {"body": {"v": 1, "version": "0.1.227", "at": 1798751234567_u64, "bootedAt": 1798751200000_u64, "system": {"disk": {"totalBytes": 1000, "freeBytes": 600}, "eventLogWritable": true}, "clock": {"v": 1, "errorMs": -2300, "measuredAt": 1798751234000_u64}, "cursor": "private-cursor", "truncated": false, "incidents": [{"botId": "private-bot", "threadId": "private-thread"}]}},
            "box": {"body": {"v": 1, "at": 1798751234568_u64, "box": "bwrap", "reason": null, "checks": "4/5", "failed": ["private-check"], "boxed": 2, "refused": {"egress": 0, "harness": 0}, "broker": {"on": true, "unbrokered": ["private-key-name"]}, "hardening": {"seccomp": "on", "hidepid": true, "denied": 1, "flyApiPrivate": true}}},
            "diagnose": {"body": {"v": 1, "version": "0.1.227", "at": 1798751234570_u64, "bootedAt": 1798751200000_u64, "incomplete": true, "reused": true, "tookMs": 8000, "disk": {"detail": {"entries": 500, "tooDeep": 2, "unreadable": 1, "incomplete": true, "stoppedBy": "time", "tookMs": 8000, "buckets": [{"name": "private-bucket", "path": "/private/path"}]}, "bots": {"shown": [{"id": "private-bot", "name": "private-name"}]}}, "memory": {"availableBytes": 2048, "totalBytes": 4096}, "failures": [{"code": "private-code"}]}},
        }}));
        l
    }
    fn upgrade_ready() -> Self {
        let l = Self::signed();
        l.snapshot(1, None, "initial");
        l.flow("p: reportCurrentPauseId=true");
        patch_json(&l.rp("bx_sample1/omb/runtime.json"), "filesMount=true");
        fs::write(l.rp("calls"), "").unwrap();
        l
    }

    fn rp(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }
    fn op(&self, rel: &str) -> PathBuf {
        self.0.path().join("operator").join(rel)
    }
    fn prov(&self) -> Value {
        rjson(&self.rp("provider.json"))
    }
    fn set_prov(&self, v: &Value) {
        pjson(&self.rp("provider.json"), v);
    }
    fn pset(&self, patch: Value) {
        let mut p = self.prov();
        for (k, v) in patch.as_object().unwrap() {
            set_key(&mut p, k, Some(v.clone()));
        }
        self.set_prov(&p);
    }
    fn pr(&self, ptr: &str) -> Value {
        self.prov().pointer(ptr).cloned().unwrap_or(Value::Null)
    }
    fn state(&self) -> Value {
        rjson(&self.op("state.json"))
    }
    fn st(&self, ptr: &str) -> Value {
        self.state().pointer(ptr).cloned().unwrap_or(Value::Null)
    }
    fn count(&self, ev: &str) -> usize {
        let s = fs::read_to_string(self.rp("calls")).unwrap_or_default();
        s.lines().filter(|c| *c == ev).count()
    }

    fn cli(&self, args: &[&str]) -> Output {
        let mut path = vec![self.rp("bin")];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut c = Command::new(env!("CARGO_BIN_EXE_omb-operator"));
        c.arg("--state-dir")
            .arg(self.rp("operator"))
            .arg("--boat")
            .arg(self.rp("bin/boat"));
        c.args(args)
            .current_dir(self.0.path())
            .env("HOME", self.0.path());
        c.env("OMB_OPERATOR_FIXTURE", self.0.path())
            .env("SSLKEYLOGFILE", self.rp("sslkeylog"));
        c.env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap()
    }
    fn run(&self, spec: &str) -> Output {
        let d = self.0.path().to_str().unwrap();
        let mut s = spec.to_owned();
        for pair in ALIASES.split('|') {
            let (k, v) = pair.split_once('=').unwrap();
            s = s.replace(k, v);
        }
        for (k, v) in [("$D", d), ("$A", APP), ("$U", UPGRADE)] {
            s = s.replace(k, v);
        }
        self.cli(&s.split_whitespace().collect::<Vec<_>>())
    }
    fn ok(&self, spec: &str) -> Output {
        let out = self.run(spec);
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{spec}: {se}");
        out
    }
    fn err(&self, spec: &str, msg: &str) {
        let out = self.run(spec);
        assert!(!out.status.success(), "unexpected success: {spec}");
        let (want, leak) = match msg.split_once(" !") {
            Some((m, l)) => (m, Some(l)),
            None => (msg, None),
        };
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(se.contains(want), "want {want:?} in {se}");
        if let Some(l) = leak {
            assert!(!se.contains(l) && !String::from_utf8_lossy(&out.stdout).contains(l));
        }
    }
    fn health(&self, spec: &str) -> Value {
        let out = self.run(spec);
        assert!(out.status.success() && out.stderr.is_empty());
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn flow(&self, script: &str) {
        self.run_flow(script, false);
    }
    fn flow_r(&self, script: &str) {
        self.run_flow(script, true);
    }
    fn run_flow(&self, script: &str, reset: bool) {
        let (base, sb) = (self.prov(), fs::read(self.op("state.json")).ok());
        for line in script.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let mut snap = None;
            for c in line.split(" | ").map(str::trim).filter(|c| !c.is_empty()) {
                if reset && snap.is_none() && !c.starts_with("p: ") && !c.starts_with("s: ") {
                    snap = Some(fs::read(self.op("state.json")).ok());
                }
                match c.split_once(": ") {
                    Some(("p", v)) => patch_json(&self.rp("provider.json"), v),
                    Some(("s", v)) => patch_json(&self.op("state.json"), v),
                    Some(("ok", v)) => _ = self.ok(v),
                    Some(("ok2", v)) => _ = (self.ok(v), self.ok(v)),
                    Some(("err", v)) => {
                        let (a, m) = v.split_once(" => ").unwrap();
                        self.err(a, m);
                    }
                    Some(("err2", v)) => {
                        let (a, m) = v.split_once(" => ").unwrap();
                        self.err(a, m);
                        self.err(a, m);
                    }
                    Some(("cnt", v)) => {
                        for pair in v.split_whitespace() {
                            let (k, n) = pair.rsplit_once('=').unwrap();
                            assert_eq!(self.count(k), n.parse::<usize>().unwrap(), "{k}");
                        }
                    }
                    Some(("st", v)) => check_fields(&self.state(), v, "state"),
                    Some(("pr", v)) => check_fields(&self.prov(), v, "provider"),
                    Some(("hlth", v)) => {
                        let (a, st) = v.split_once(" => ").unwrap();
                        assert_eq!(self.health(a), json!({"v": 1, "status": st}), "{line}");
                    }
                    Some(("chk", v)) => {
                        let (h, sp) = v.split_once(" => ").unwrap();
                        let (o, a) = h.split_once(' ').unwrap();
                        check_fields(&summary(self.run(a), o == "ok"), sp, line);
                    }
                    None if c == "issue" => self.issue(),
                    _ => panic!("bad flow clause: {c}"),
                }
            }
            if reset {
                if let Some(before) = snap {
                    assert_eq!(fs::read(self.op("state.json")).ok(), before, "{line}");
                }
                self.set_prov(&base);
                if let Some(b) = &sb {
                    fs::write(self.op("state.json"), b).unwrap();
                }
            }
        }
    }

    fn init(&self, origin: Option<Value>, err: Option<&str>) {
        let mut cfg = json!({"publicOrigin": CONTROL, "cloudAdminUrl": "https://admin.example.test", "ownerEmail": "owner@example.test"});
        if let Some(o) = origin {
            cfg["appOrigin"] = o;
        }
        pjson(&self.rp("config.json"), &cfg);
        let cmd = "init --config $D/config.json --vault $V";
        match err {
            Some(m) => self.err(cmd, m),
            None => _ = self.ok(cmd),
        }
    }
    fn assert_app_config(&self, machine: &str, origin: Option<&str>) {
        let (dir, canon) = (self.rp(machine).join("omb"), origin.unwrap_or(CONTROL));
        let cfg = rjson(&dir.join("runtime.json"));
        let loaded = self.count(&format!("sandbox:load:{machine}")) >= 1;
        assert!(cfg["sandbox"] == true && cfg["publicOrigin"] == canon && loaded);
        let env = fs::read_to_string(dir.join("home.env")).unwrap();
        let vars: BTreeMap<_, _> = env.lines().map(|l| l.split_once('=').unwrap()).collect();
        assert!(env.lines().count() == 5 && vars["OMB_PUBLIC_URL"] == canon);
        assert_eq!(vars["OMB_CLOUD_ADMIN_URL"], "https://admin.example.test");
        let want: Vec<_> = "OMB_CLOUD_ADMIN_URL OMB_CLOUD_BOOTSTRAP_SECRET OMB_CLOUD_MACHINE_ID OMB_CLOUD_ROLE OMB_PUBLIC_URL".split(' ').collect();
        assert_eq!(vars.keys().copied().collect::<Vec<_>>(), want);
    }
    fn bindings(&self) -> Value {
        let inc = self.st("/machine/incarnation");
        let p = self.op(&format!("bindings-{}.json", inc.as_str().unwrap()));
        assert_eq!(mode(&p), 0o600);
        rjson(&p)
    }
    fn issue(&self) {
        self.ok("@bind");
        let b = self.bindings();
        self.pset(json!({"exportKey": b["EXPORT_KEY"], "workerMachine": b["BOAT_MACHINE_ID"]}));
    }
    fn snapshot(&self, g: u64, parent: Option<&Value>, marker: &str) -> Value {
        let p = parent.map(|v| &v["sha256"]);
        let bytes =
            serde_json::to_vec(&json!({"generation": g, "parent": p, "marker": marker})).unwrap();
        fs::write(self.rp(&format!("worker-{g}")), &bytes).unwrap();
        let head = json!({"generation": g, "bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(&bytes))});
        self.pset(json!({"head": head}));
        head
    }
    fn pause_for_runtime_switch(&self) -> PathBuf {
        self.flow("ok: @inst | ok: start | issue");
        self.snapshot(1, None, "before-runtime-switch");
        self.flow("ok: pause | ok: @exp | p: reportCurrentPauseId=true");
        let next = self.rp("bin/next-runtime");
        let mut b = fs::read(self.rp("bin/runtime")).unwrap();
        b.extend_from_slice(b"\n# Reviewed replacement fixture\n");
        fs::write(&next, b).unwrap();
        fs::set_permissions(&next, fs::Permissions::from_mode(0o700)).unwrap();
        next
    }
    fn stage_bins(&self, rt: &Path, vault: &Path) {
        let id = self.st("/machine/id");
        let live = self.rp(id.as_str().unwrap()).join("omb");
        fs::copy(rt, live.join("bin/omb-runtime")).unwrap();
        fs::copy(vault, live.join("bin/omb-vault")).unwrap();
        let (rs, vs) = (sha(rt), sha(vault));
        let mf =
            format!("{rs}  /home/user/omb/bin/omb-runtime\n{vs}  /home/user/omb/bin/omb-vault\n");
        fs::write(live.join("binaries.sha256"), mf).unwrap();
    }
    fn prepare_renewal(&self) -> Value {
        self.ok("renew-key prepare");
        let p = self.op("renewal-request.json");
        assert_eq!(mode(&p), 0o600);
        rjson(&p)
    }
    fn owner_create_key(&self, req: &Value) -> Output {
        let g = |k| req[k].as_str().unwrap();
        let (n, s, a, t) = (g("name"), g("sandboxId"), g("actions"), g("ttl"));
        let cmd = format!(
            "--org personal --no-update api-key create {n} --sandbox {s} --actions {a} --ttl {t} --json"
        );
        let mut c = Command::new(self.rp("bin/boat"));
        c.args(cmd.split_whitespace());
        c.env("OMB_OPERATOR_FIXTURE", self.0.path())
            .output()
            .unwrap()
    }
    fn issue_candidate(&self, req: &Value) -> Value {
        let out = self.owner_create_key(req);
        assert!(out.status.success());
        let key: Value = serde_json::from_slice(&out.stdout).unwrap();
        pjson(&self.rp("owner-candidate.json"), &key);
        key
    }
}

#[test]
fn install_sandbox_port_and_start_receipt() {
    let lab = Lab::new();
    let host = lab.rp("bx_sample1");
    lab.flow("p: corruptStagedSandbox=true | err: @inst => did not match the trusted asset | cnt: sandbox:load:bx_sample1=0");
    assert!(!host.join("etc/apparmor.d/omb-home-narrow").exists());
    assert!(!host.join("etc/sudoers.d/omb-sandbox").exists());
    lab.flow("p: corruptStagedSandbox=false failSandboxLoad=true | err: @inst => could not load the pinned Home sandbox profiles | err: start => installation or restore is incomplete");
    assert!(!host.join("omb/data").exists());
    lab.flow("p: failSandboxLoad=false | ok: @inst");
    let cfg = host.join("omb/runtime.json");
    assert_eq!(rjson(&cfg)["sandbox"], true);
    let modes = "etc/apparmor.d/omb-home-narrow=644 etc/mausbot/seccomp-omb-home.json=644 usr/local/libexec/omb-sandbox-check=755 etc/sudoers.d/omb-sandbox=440";
    for pair in modes.split(' ') {
        let (p, m) = pair.split_once('=').unwrap();
        assert_eq!(mode(&host.join(p)), u32::from_str_radix(m, 8).unwrap());
    }
    patch_json(&cfg, "!sandbox");
    let existing = rjson(&cfg);
    lab.flow("ok: @inst | cnt: sandbox:load:bx_sample1=2 boat:new=1");
    assert_eq!(rjson(&cfg), existing);

    let lab = Lab::new();
    lab.flow(r#"p: wrongOrigin=true | err: @inst => unexpected Boat port origin | cnt: https:/=0 | p: wrongOrigin=false cookieMissing=true | err: @inst => did not set a private port cookie | cnt: runtime:start:bx_sample1=0 | p: cookieMissing=false /machines/0/!team | err: @inst => unexpected sandbox or owner | p: /machines/0/team=null | ok: @inst | p: execReceipts={"omb-runtime":{"fields":{"success":false}}} | err: start => Boat exec receipt did not confirm command success !fixture runtime startup diagnostic | st: /machine/phase=installed | cnt: https:/api/health=0 | p: execReceipts={} healthFailures=2"#);
    let out = lab.ok("start");
    assert!(out.stdout == b"Private Home readiness verified.\n" && out.stderr.is_empty());
    lab.flow(
        "st: /machine/phase=ready | cnt: boat:new=1 runtime:start:bx_sample1=2 https:/api/health=3",
    );
}

#[test]
fn boat_limits_refusals_and_create_resume_safety() {
    let lab = Lab::new();
    lab.flow(r#"p: /limits/ok=false | err: @inst => Boat limits refused | p: /limits/ok=null | err: @inst => Boat limits refused | p: /limits/ok="true" | err: @inst => Boat limits refused | p: /limits/!ok /limits/nextStartDollars=0.03 | err: @inst => cannot confirm | cnt: boat:new=0 | p: /limits/nextStartDollars=0 | ok: @inst | cnt: boat:new=1"#);

    let lab = Lab::new();
    lab.flow("p: deleteOnStop=true | err: @inst => did not confirm disk retention | p: deleteOnStop=false");
    let bad_limits = r#"/limits/nextStartDollars=1|/limits/nextStartDollars=null|/limits/subscriptionRemainingSeconds=2099|/limits/planIncluded/vmHoursRemaining=0.58|/limits/planIncluded/vmHoursRemaining=11|/limits/planIncluded/periodEnd=unknown|/limits/keepGoing={"enabled":true,"mode":"wallet"}|/limits/keepGoing={"enabled":false,"mode":"invoice"}|/limits/keepGoing={"mode":"wallet"}|/limits/starts/minute={"limit":5,"used":3,"remaining":2}|/limits/starts/hour={"limit":50,"used":48,"remaining":2}|/limits/starts/day={"limit":100,"used":98,"remaining":2}|/limits/starts/day/remaining=13|/limits/starts/day=null|/limits/activeSandboxes=5|/limits/machineTypes/0/available=false|/limits/wallet/balanceDollars=-1|/limits/teamId=organization|/limits/teamRole=organization|periodSeconds=2099"#;
    for p in bad_limits.split('|') {
        lab.flow_r(&format!("p: {p} | err: @inst => cannot confirm"));
    }
    lab.flow_r("p: quoteDelaySeconds=11 | err: @inst => quote expired before dispatch\np: failList=true | err: @inst => Boat label lookup failed");
    lab.flow("cnt: boat:new=0 | p: noCreate=true | err2: @inst => outcome is unresolved | cnt: boat:new=1 boat:files=0");

    let lab = Lab::new();
    let ce = json!({"event": "error", "error": "No machine is ready", "code": "no_ready_machine", "status": 503});
    lab.pset(json!({"noCreate": true, "createError": ce}));
    lab.flow("err: @inst => Boat refused this start because no machine was ready | p: noCreate=false | ok: @inst | cnt: boat:new=2 | p: @stop0 resumeRefused=true | err: start => Boat refused this resume because no machine was ready | p: resumeRefused=false | ok: start | cnt: boat:resume=2");

    let bad_ref = r#"{"ok":false,"error":"no_ready_machine","status":500};{"event":"error","code":"no_ready_machine"};{"event":"error","ok":true,"code":"no_ready_machine","status":503};{"ok":false,"error":"no_ready_machine","event":"ready","sandboxId":"bx_sample1"};{"ok":false,"error":"network happened after no_ready_machine text"}"#;
    for row in bad_ref.split(';') {
        let lab = Lab::new();
        lab.pset(json!({"noCreate": true, "createError": pval(row)}));
        lab.flow("err: @inst => outcome is unresolved | p: noCreate=false | err: @inst => no second create was issued | cnt: boat:new=1");
    }

    let lab = Lab::new();
    lab.flow("p: lostCreateReply=true duplicate=true | err: @inst => multiple sandboxes | cnt: boat:files=0 | p: duplicate=false | ok2: @inst | cnt: boat:new=1 runtime:start:bx_sample1=0");
    let keep = lab.rp(".local/state/boat-clean");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("keep"), "bx_sample1\n").unwrap();
    lab.flow("err: start => sandbox is held | cnt: runtime:start:bx_sample1=0");
    fs::write(keep.join("keep"), "").unwrap();
    lab.flow("p: @stop0 resumeUnresolved=true /limits/nextStartDollars=0.03 | err: start => cannot confirm | cnt: boat:resume=0 | p: /limits/nextStartDollars=0 | err: start => not ready | err: start => resume outcome is unresolved | cnt: boat:resume=1 | p: /machines/0/state=ready | ok: start | cnt: runtime:start:bx_sample1=1");
}

#[test]
fn scp_exception_and_scoped_key_import() {
    let lab = Lab::new();
    lab.flow(r#"p: denyFilePut=true | err: @inst => file upload is blocked | p: denyScp=true | err: @inst --transfer-source-ipv4 192.0.2.24 => SCP failed | pr: /machines/0/inboundAllow=[] | cnt: network:close=1 | p: denyClose=true | err: @inst --transfer-source-ipv4 192.0.2.24 => closure of the temporary inbound exception | pr: /machines/0/inboundAllow=["192.0.2.24/32"] | err: start => incomplete | p: denyClose=false /machines/0/inboundAllow=["192.0.2.25/32"] | err: @inst --transfer-source-ipv4 192.0.2.24 => contains unrelated entries | cnt: network:close=1 | p: /machines/0/inboundAllow=["192.0.2.24/32"] denyScp=false | ok: @inst --transfer-source-ipv4 192.0.2.24 | ok: start | cnt: boat:new=1 network:close=3 | pr: /machines/0/inboundAllow=[] | err: bindings => require approved | ok: bindings --approved-private-deployment | p: denyKeyCreate=true | err: @bind => requires a Boat owner sign-in"#);
    let req = rjson(&lab.op("key-request.json"));
    let acts: Vec<_> = req["actions"].as_str().unwrap().split(',').collect();
    let sc = json!({"apiKey": {"name": req["name"], "id": "12345678-9abc-4def-8123-456789abcdef", "keyPrefix": "boat_live", "keyLastFour": "0001", "credentialLane": "scoped-v1", "teamId": null, "sandboxId": null, "scope": {"restriction": "limited", "sandboxes": [req["sandboxId"]], "environments": [], "actions": acts}}, "secret": "boat_live_synthetic_key_0001"});
    let file = lab.rp("owner-key.json");
    let imp = "bindings --approved-private-deployment --key-file $D/owner-key.json";
    pjson(&file, &sc);
    lab.err(imp, "did not list");
    lab.pset(json!({"keys": [{"metadata": sc["apiKey"]}]}));
    for spec in [
        "/apiKey/id=12345678-9ABC-4DEF-8123-456789ABCDEF",
        r#"/apiKey/scope/environments=["unrelated"]"#,
    ] {
        pjson(&file, &sc);
        patch_json(&file, spec);
        lab.err(imp, "single-machine scope");
    }
    pjson(&file, &sc);
    lab.flow(&format!("p: broadImportedSecret=true | err: {imp} => account-level key records | p: broadImportedSecret=false"));
    let out = lab.ok(imp);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("boat_live"));
    assert_eq!(lab.bindings()["BOAT_MACHINE_ID"], req["sandboxId"]);
}

#[test]
fn app_origin_validation_and_immutability() {
    let lab = Lab::uninitialized();
    let lbl = "a".repeat(63);
    let bad = "|http://home.example.com|https://Home.example.com|https://home.example.com/|https://home.example.com/app|https://home.example.com:443|https://home.example.com?key=value|https://home.example.com#app|https://home.example.com.|https://home.example.com\n|https://home.example.com,https://other.example.com|https://user@home.example.com|https://*.example.com|https://127.0.0.1|https://[::1]|https://home|https://home.internal|https://home.invalid|https://home.test|https://home.boat.dev|https://home.workers.dev|https://home..example.com|https://-home.example.com|https://home-.example.com|https://home_alias.example.com|https://%68ome.example.com|https://xn--a.example.com";
    let l64 = format!("https://{lbl}a.example.com");
    let l254 = format!("https://{lbl}.{lbl}.{lbl}.{}", "b".repeat(62));
    let l253 = format!("https://{lbl}.{lbl}.{lbl}.{}", "b".repeat(61));
    for o in bad.split('|').chain([CONTROL, &l64, &l254]) {
        lab.init(Some(json!(o)), Some("invalid appOrigin"));
    }
    for v in [Value::Null, json!([APP])] {
        lab.init(Some(v), Some("invalid private JSON record"));
    }
    assert!(!lab.op("state.json").exists() && lab.count("boat:new") == 0);
    lab.init(Some(json!(l253)), None);
    Lab::uninitialized().init(Some(json!("https://xn--bcher-kva.example.com")), None);

    let legacy = Lab::new();
    let orig = legacy.state();
    assert!(orig["settings"].get("appOrigin").is_none());
    legacy.init(None, None);
    legacy.init(Some(json!(APP)), Some("already belongs"));
    assert_eq!(legacy.state(), orig);
    legacy.flow("ok: @inst | ok: start | issue");
    legacy.assert_app_config("bx_sample1", None);
    let b = legacy.bindings();
    assert!(b["PUBLIC_ORIGIN"] == CONTROL && b.get("BOOKMARK_ORIGIN").is_none());

    let opted = Lab::with_app();
    let orig = opted.state();
    opted.init(Some(json!(APP)), None);
    for v in [None, Some(json!("https://other.example.com"))] {
        opted.init(v, Some("already belongs"));
    }
    assert_eq!(opted.state(), orig);
}

#[test]
fn health_reports_isolation_gating_and_races() {
    let lab = Lab::signed();
    let (cp, sp) = (lab.rp("calls"), lab.op("state.json"));
    let (n0, sb) = (fs::read(&cp).unwrap().len(), fs::read(&sp).unwrap());
    let (prov, mtime) = (lab.prov(), fs::metadata(&sp).unwrap().modified().unwrap());
    let exp = json!({"v": 1, "status": "ok", "health": {"status": "ok", "disk": {"totalBytes": 1000, "freeBytes": 600}, "clock": {"errorMs": -2300}},
        "isolation": {"status": "ok", "box": "bwrap", "checks": {"passed": 4, "total": 5, "warnings": 0}, "hardening": {"seccomp": "on", "hidepid": true}}});
    assert!(lab.health("health") == exp && lab.health("health") == exp);
    lab.flow("cnt: https:/api/cloud/diagnose=0");
    let diag = lab.health("health --diagnose");
    let exp_d = json!({"status": "ok", "incomplete": true, "reused": true, "tookMs": 8000, "availableMemoryBytes": 2048, "walk": {"entries": 500, "tooDeep": 2, "unreadable": 1}});
    assert!(diag["status"] == "partial" && diag["health"] == exp["health"]);
    assert!(diag["isolation"] == exp["isolation"] && diag["diagnose"] == exp_d);
    lab.flow("cnt: https:/api/cloud/diagnose=1");
    assert!(lab.prov() == prov && fs::read(&sp).unwrap() == sb);
    assert_eq!(fs::metadata(&sp).unwrap().modified().unwrap(), mtime);
    let ro = "boat:list boat:network https:/_omb/status https:/api/cloud/health https:/api/cloud/box https:/api/cloud/diagnose";
    let calls = fs::read_to_string(&cp).unwrap();
    assert!(calls[n0..].lines().all(|c| ro.split(' ').any(|a| a == c)));

    let stock = lab.pr("/signedReports");
    let rcases = [
        ("userns-refused", "userns-refused"),
        ("private-off-reason", "unknown"),
    ];
    for (reason, want) in rcases {
        lab.flow(&format!("p: /signedReports/box/body/box=off /signedReports/box/body/reason={reason} /signedReports/box/body/checks=null /signedReports/box/body/failed=[]"));
        let r = lab.health("health");
        assert!(r["isolation"]["reason"] == want && r["isolation"]["checks"].is_null());
        assert!(!r.to_string().contains("private-"));
    }
    let wcases = r#"["nested-userns-blocked"]|1;["private-check"]|0;[]|null;["hostname-private","hostname-private"]|null"#;
    for row in wcases.split(';') {
        let (f, w) = row.split_once('|').unwrap();
        lab.flow(&format!("p: /signedReports/box/body/box=bwrap /signedReports/box/body/reason=null /signedReports/box/body/checks=33/34 /signedReports/box/body/failed={f}"));
        let r = lab.health("health");
        let t = r.to_string();
        assert_eq!(r["isolation"]["checks"]["warnings"], pval(w));
        assert!(
            r["isolation"].get("reason").is_none()
                && !t.contains("private-")
                && !t.contains("nested-userns-blocked")
        );
    }

    let err_cases = json!([
        ["health --diagnose", {"/signedReports/health/body/v": 2, "/signedReports/box/body/box": "private-marker", "/signedReports/diagnose/raw": "private oversized reply".repeat(9000)}, {"v": 1, "status": "unavailable", "health": {"status": "invalid_response"}, "isolation": {"status": "invalid_response"}, "diagnose": {"status": "unavailable"}}],
        ["health", {"/signedReports/health/interrupted": true, "/signedReports/box/status": 302, "/signedReports/box/raw": "https://private-redirect.example.test/"}, {"v": 1, "status": "unavailable", "health": {"status": "unavailable"}, "isolation": {"status": "invalid_response"}}],
        ["health --diagnose", {"/signedReports/health/body/clock": null, "/signedReports/health/body/system/disk": null, "/signedReports/box": {"status": 503, "body": {"error": "busy", "text": "private"}}, "/signedReports/diagnose/body/bootedAt": 1798751200001_u64}, {"v": 1, "status": "partial", "health": {"status": "ok", "clock": null, "disk": null}, "isolation": {"status": "busy"}, "diagnose": {"status": "changed"}}],
        ["health", {"/signedReports/health": {"status": 401, "body": {"error": "stale_request", "clockErrorMs": -31000, "text": "private"}}, "/signedReports/box": {"status": 401, "body": {"error": "private"}}}, {"v": 1, "status": "unavailable", "health": {"status": "clock_skew", "errorMs": -31000}, "isolation": {"status": "refused"}}],
        ["health --diagnose", {"/signedReports/health": {"status": 500, "body": {"error": "down"}}, "/signedReports/box": {"status": 500, "body": {"error": "down"}}, "/signedReports/diagnose": {"status": 503, "body": {"error": "busy"}}}, {"v": 1, "status": "busy", "health": {"status": "unavailable"}, "isolation": {"status": "unavailable"}, "diagnose": {"status": "busy"}}],
    ]);
    for row in err_cases.as_array().unwrap() {
        lab.pset(json!({"signedReports": stock}));
        lab.pset(row[1].clone());
        assert_eq!(lab.health(row[0].as_str().unwrap()), row[2]);
    }

    let lab = Lab::signed();
    let gates = r#"p:/machines/0/state=stopped|offline;p:/machines/0/state=stopping|busy;p:paused=true|paused;p:boundMachine=bx_other|changed;p:/machines/0/id=bx_other|changed;p:/machines/0/subdomain=other|changed;s:/machine/phase=fenced|changed;s:maintenance={"state":"requesting"}|paused;s:/machine/activation=pending|unavailable;p:/machines/0/inboundAllow=["192.0.2.1/32"]|unavailable"#;
    for row in gates.split(';') {
        let (k, rest) = row.split_once(':').unwrap();
        let (p, st) = rest.split_once('|').unwrap();
        lab.flow_r(&format!("{k}: {p} | hlth: health --diagnose => {st}"));
    }
    lab.flow("cnt: https:/api/cloud/health=0 https:/api/cloud/box=0 https:/api/cloud/diagnose=0");
    let empty = Lab::uninitialized();
    empty.flow("hlth: health => unavailable");
    assert_eq!(fs::read_dir(empty.rp("operator")).unwrap().count(), 0);

    let races = r#"health|health --diagnose|boundMachine=bx_other|changed;diagnose|health --diagnose|paused=true|paused;box|health --diagnose|/machines/0/inboundAllow=["192.0.2.1/32"]|unavailable;box|health|/signedReports/health/body/bootedAt=1798751209999|changed"#;
    for row in races.split(';') {
        let p: Vec<_> = row.split('|').collect();
        let (kind, cmd, patch, want) = (p[0], p[1], p[2], p[3]);
        let lab = Lab::signed();
        lab.flow(&format!("p: /signedReports/{kind}/wait=true"));
        std::thread::scope(|s| {
            let h = s.spawn(|| lab.health(cmd));
            let dl = Instant::now() + Duration::from_secs(3);
            while lab.count(&format!("signed:waiting:{kind}")) == 0 {
                assert!(Instant::now() < dl, "report did not start");
                std::thread::sleep(Duration::from_millis(10));
            }
            if cmd.contains("--diagnose") {
                lab.flow("hlth: health => busy");
            }
            lab.flow(&format!("p: {patch}"));
            fs::write(lab.rp("release-report"), []).unwrap();
            assert_eq!(h.join().unwrap(), json!({"v": 1, "status": want}));
        });
        if cmd.contains("--diagnose") {
            let n = usize::from(kind != "health");
            let c = format!(
                "cnt: https:/api/cloud/health=1 https:/api/cloud/box={n} https:/api/cloud/diagnose={n}"
            );
            lab.flow(&c);
        }
    }
}

#[test]
fn confirm_runtime_switch_rollback_vault_upgrade_and_recovery() {
    let lab = Lab::new();
    let (next, vault, rt) = (
        lab.pause_for_runtime_switch(),
        lab.rp("bin/vault"),
        lab.rp("bin/runtime"),
    );
    let before = lab.state();
    lab.err("@cfm", "live binary or manifest digest");
    lab.stage_bins(&next, &vault);
    lab.ok("@cfm");
    let rec = lab.state();
    let ino = fs::metadata(lab.op("state.json")).unwrap().ino();
    let mut exp = before.clone();
    exp["machine"]["binaries"]["runtime_sha256"] = json!(sha(&next));
    exp["machine"]["runtime_switch"] = rec["machine"]["runtime_switch"].clone();
    assert!(rec == exp && lab.count("runtime:confirm-read") == 2);
    lab.ok("@cfm");
    assert_eq!(fs::metadata(lab.op("state.json")).unwrap().ino(), ino);
    assert!(lab.count("runtime:confirm-read") == 3 && lab.state() == rec);

    lab.flow_r("p: pauseId=ffffffffffffffffffffffffffffffff | err: @cfm => recorded pause");
    lab.flow("err: @inst => trusted binaries changed within an installation | ok: install --runtime $D/bin/next-runtime --vault $V");
    lab.stage_bins(&rt, &vault);
    lab.err("@cfm", "live binary or manifest digest");
    assert_eq!(lab.state(), rec);
    lab.flow("ok2: confirm-runtime --previous $D/bin/next-runtime --runtime $R --vault $V --confirm-switch | ok: @inst | cnt: runtime:start:bx_sample1=1 boat:resume=0 boat:stop=0 boat:scp=0 worker:activated=0 network:open=0 https:/_omb/pause=1");
    let mut rolled = lab.state();
    let obj = rolled["machine"].as_object_mut().unwrap();
    assert!(obj.remove("runtime_switch").is_some() && rolled == before);

    let nv = lab.rp("next-vault/vault");
    fs::create_dir(nv.parent().unwrap()).unwrap();
    let mut vb = fs::read(&vault).unwrap();
    vb.extend_from_slice(b"\n# upgraded vault\n");
    fs::write(&nv, &vb).unwrap();
    fs::set_permissions(&nv, fs::Permissions::from_mode(0o755)).unwrap();
    lab.stage_bins(&next, &nv);
    lab.flow("err: confirm-runtime --previous $R --runtime $D/bin/next-runtime --vault $D/next-vault/vault --confirm-switch => Vault does not match the recorded executable | ok2: confirm-runtime --previous $R --runtime $D/bin/next-runtime --previous-vault $V --vault $D/next-vault/vault --confirm-switch");
    assert_eq!(lab.st("/machine/binaries/runtime_sha256"), sha(&next));
    assert_eq!(lab.st("/machine/binaries/vault_sha256"), sha(&nv));

    let lab = Lab::with_app();
    let (next, vault) = (lab.pause_for_runtime_switch(), lab.rp("bin/vault"));
    let init = lab.bindings();
    lab.stage_bins(&next, &vault);
    lab.flow("ok2: @cfm");
    lab.assert_app_config("bx_sample1", Some(APP));
    assert_eq!(lab.bindings(), init);
    lab.flow("ok: @fnc | ok2: recover --runtime $D/bin/next-runtime --vault $V | cnt: boat:new=2 | st: /machine/runtime_switch?absent | ok: start | issue");
    lab.assert_app_config("bx_sample2", Some(APP));
    let repl = lab.bindings();
    assert_ne!(repl["BOAT_MACHINE_ID"], init["BOAT_MACHINE_ID"]);
    let same = "PUBLIC_ORIGIN BOOKMARK_ORIGIN OMB_CLOUD_MACHINE_ID";
    assert!(same.split(' ').all(|k| repl[k] == init[k]));
    lab.pset(json!({"workerMachine": repl["BOAT_MACHINE_ID"]}));
    lab.ok("@act");
}

#[test]
fn confirm_runtime_rejects_stale_conflicting_and_interrupted_evidence() {
    let lab = Lab::new();
    let (next, vault) = (lab.pause_for_runtime_switch(), lab.rp("bin/vault"));
    let (before, base) = (lab.state(), lab.prov());
    lab.stage_bins(&next, &vault);
    let wp = lab.rp("bin/wrong-previous");
    fs::write(&wp, b"#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&wp, fs::Permissions::from_mode(0o700)).unwrap();
    lab.flow("err: confirm-runtime --previous $R --runtime $D/bin/next-runtime --vault $V => --confirm-switch | err: @cfm --unexpected => unexpected argument | err: confirm-runtime --previous $R --runtime $R --vault $V --confirm-switch => runtime binaries must differ | err: confirm-runtime --previous $D/bin/wrong-previous --runtime $D/bin/next-runtime --vault $V --confirm-switch => previous runtime does not match | err: confirm-runtime --previous $R --runtime $D/bin/next-runtime --vault $D/bin/next-runtime --confirm-switch => Vault does not match | cnt: runtime:confirm-read=0");
    let cfm_faults = r#"p:reportCurrentPauseId=false|current pause ID;p:paused=false|recorded pause;p:pauseId=ffffffffffffffffffffffffffffffff|recorded pause;p:statusBoatMachineId=bx_sample2|recorded pause;p:statusGeneration=2|backup generation;p:head={"generation":0,"sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":1}|invalid backup receipt;p:head={"generation":1,"sha256":"1111111111111111111111111111111111111111111111111111111111111111","bytes":1}|verified pin;p:duplicate=true|multiple sandboxes;p:/machines/0/state=stopped|currently running;p:/machines/0/id=bx_sample2|changed the bound sandbox ID;p:/machines/0/access=member|unexpected sandbox or owner;p:/machines/0/inboundAllow=["192.0.2.18"]|inbound isolation;s:/machine/transfer=192.0.2.18|pending machine operations;s:/machine/resume_pending=true|pending machine operations;s:/machine/activation=pending|pending machine operations;s:/machine/renewal={"id":"AAAAAAAAAAA","key":null,"phase":"pending"} version=2|pending machine operations;s:/machine/phase=fencing|ready Home"#;
    for row in cfm_faults.split(';') {
        let (k, rest) = row.split_once(':').unwrap();
        let (p, msg) = rest.split_once('|').unwrap();
        lab.flow_r(&format!("{k}: {p} | err: @cfm => {msg}"));
    }
    let arc = lab.op("archives/1.ombv");
    let orig_arc = fs::read(&arc).unwrap();
    fs::write(&arc, "changed encrypted artifact").unwrap();
    lab.flow("err: @cfm => payload does not match | cnt: runtime:confirm-read=0");
    assert_eq!(lab.state(), before);
    fs::write(&arc, orig_arc).unwrap();

    let live = lab.rp(lab.st("/machine/id").as_str().unwrap()).join("omb");
    let (lv, mf) = (live.join("bin/omb-vault"), live.join("binaries.sha256"));
    let orig_mf = fs::read_to_string(&mf).unwrap();
    fs::write(&lv, "changed remote Vault").unwrap();
    lab.err("@cfm", "live binary or manifest digest");
    fs::copy(&vault, &lv).unwrap();
    fs::write(&mf, format!("{orig_mf}\n")).unwrap();
    lab.err("@cfm", "live binary or manifest digest");
    fs::write(&mf, orig_mf).unwrap();
    let rc_faults = json!([[{"status": 1}, "Boat runtime command failed"], [{"omit": ["signal"]}, "invalid Boat exec receipt"], [{"fields": {"stdoutTruncated": true}}, "truncated output"], [{"fields": {"stderrTruncated": true}}, "truncated output"], [{"fields": {"stdout": "fixture diagnostic"}}, "live binary or manifest digest"], [{"fields": {"stderr": "fixture diagnostic"}}, "live binary or manifest digest"]]);
    for row in rc_faults.as_array().unwrap() {
        lab.pset(json!({"execReceipts": {"sha256sum": row[0]}}));
        let msg = format!("{} !fixture diagnostic", row[1].as_str().unwrap());
        lab.err("@cfm", &msg);
        assert_eq!(lab.state(), before);
    }
    lab.set_prov(&base);
    lab.flow_r("p: replacePauseDuringRuntimeRead=true | err: @cfm => recorded pause");
    lab.ok("@cfm");
}

#[test]
fn renewal_lifecycle_and_bindings_republication() {
    let lab = Lab::ready();
    let (old, old_st) = (lab.bindings(), lab.state());
    let vm = "boat:new boat:resume boat:stop runtime:start:bx_sample1";
    let vm0: Vec<_> = vm.split(' ').map(|c| lab.count(c)).collect();
    assert_eq!(old_st["version"], 1);
    lab.flow("p: @stop0 /keys/0/metadata/expired=true");
    let req = lab.prepare_renewal();
    assert!(req == lab.prepare_renewal() && lab.st("/version") == 2);
    assert_eq!(req["sandboxId"], old["BOAT_MACHINE_ID"]);
    let key = lab.issue_candidate(&req);
    let bp = lab.op(req["bindingsFile"].as_str().unwrap());
    let tx = key["apiKey"]["id"].as_str().unwrap();
    let cm = format!("renew-key commit --deployed-key-id {tx}");
    fs::create_dir(&bp).unwrap();
    assert!(!lab.run("@stg").status.success() && lab.st("/machine/renewal/key/id") == tx);
    fs::remove_dir(&bp).unwrap();
    lab.flow("ok2: @stg");
    let mut exp = old.clone();
    exp["BOAT_API_KEY"] = key["secret"].clone();
    assert!(mode(&bp) == 0o600 && rjson(&bp) == exp && lab.bindings() == old);
    patch_json(&bp, "BOAT_MACHINE_ID=bx_other");
    let s1 = format!(
        "err: renew-key commit --deployed-key-id other => exact staged key ID | err: {cm} => candidate binding file does not match | ok: @stg | p: statusBoatMachineId=bx_other | err: {cm} => same active sandbox | p: !statusBoatMachineId paused=true | err: {cm} => same active sandbox | cnt: key:revoke=0 | p: paused=false denyKeyRevoke=true | err: {cm} => through the Boat owner | st: /machine/renewal/phase=committed"
    );
    lab.flow(&s1);
    assert_eq!(
        lab.st("/machine/worker_key"),
        old_st["machine"]["worker_key"]
    );
    let s2 = format!(
        "err: @ab_c => deployment was confirmed | p: denyKeyRevoke=false lostKeyRevokeReply=true | ok2: {cm} | cnt: key:revoke=2 | st: /machine/worker_key/key/id={tx}"
    );
    lab.flow(&s2);
    assert!(lab.st("/home") == old_st["home"] && lab.st("/machine/id") == old_st["machine"]["id"]);
    assert_eq!(vm.split(' ').map(|c| lab.count(c)).collect::<Vec<_>>(), vm0);

    let next = lab.prepare_renewal();
    assert_ne!(next["name"], req["name"]);
    let k2 = lab.issue_candidate(&next);
    let id2 = k2["apiKey"]["id"].as_str().unwrap();
    lab.flow(&format!("ok: @stg | ok: renew-key commit --deployed-key-id {id2} | pr: /keys/1/revoked=true /keys/2/revoked=null"));
    lab.snapshot(1, None, "after-renewal");
    lab.flow("ok: @exp | ok: @fnc | pr: /keys/2/revoked=true | ok: @rec");
    let ret = rjson(&lab.op("key-retirement.json"));
    assert!(ret["keyId"] == id2 && ret["name"] == next["name"]);

    let lab = Lab::with_app();
    lab.flow("ok: @inst | ok: start | issue");
    let req = lab.prepare_renewal();
    let key = lab.issue_candidate(&req);
    lab.ok("@stg");
    let bp = lab.op(req["bindingsFile"].as_str().unwrap());
    let saved = rjson(&bp);
    assert!(saved["PUBLIC_ORIGIN"] == CONTROL && saved["BOOKMARK_ORIGIN"] == APP);
    let cand = key["apiKey"]["id"].as_str().unwrap();
    let cm = format!("renew-key commit --deployed-key-id {cand}");
    fs::remove_file(&bp).unwrap();
    lab.flow(&format!(
        "err: {cm} => open private file | cnt: key:revoke=0 | ok: @stg"
    ));
    patch_json(&bp, "!BOOKMARK_ORIGIN");
    let s3 = format!(
        "err: {cm} => candidate binding file does not match | cnt: key:revoke=0 | ok: @stg | p: denyKeyRevoke=true | err: {cm} => through the Boat owner | st: /machine/renewal/phase=committed"
    );
    lab.flow(&s3);
    fs::remove_file(lab.rp("owner-candidate.json")).unwrap();
    fs::remove_file(&bp).unwrap();
    lab.flow(&format!(
        "p: denyKeyRevoke=false /keys/0/revoked=true paused=true | err: {cm} => same active sandbox"
    ));
    assert!(!bp.exists());
    lab.flow("p: paused=false");
    pjson(&bp, &json!({"BOAT_MACHINE_ID": "bx_other"}));
    lab.err(&cm, "candidate binding file does not match");
    fs::remove_file(&bp).unwrap();
    lab.flow(&format!(
        "ok2: {cm} | cnt: key:revoke=1 key:create=2 | st: /machine/worker_key/key/id={cand}"
    ));
    assert!(rjson(&bp) == saved && mode(&bp) == 0o600);
}

#[test]
fn renewal_inventory_scope_expiry_and_rollback() {
    let lab = Lab::ready();
    let (init_st, rec) = (lab.state(), lab.pr("/keys/0/metadata"));
    let req_path = lab.op("renewal-request.json");
    let mut unrel = rec.clone();
    unrel["id"] = json!("00000000-0000-4000-8000-000000000099");
    (unrel["name"], unrel["scope"]["sandboxes"]) = (json!("unrelated"), json!(["bx_other"]));
    let inv_cases = r#"restrictedKeyInventory=true|personal owner key visibility;keyInventoryScenario=empty-with-catalog|personal owner key visibility;keyInventoryScenario=team|contradicts the personal owner context;keyInventoryScenario=incomplete-page|incomplete page;/keys/0/metadata/id=00000000-0000-4000-8000-000000000099|different Worker key ID;/keys/0/metadata/name=unrelated|requested single-machine scope;/keys/0/metadata/sandboxId=bx_other|requested single-machine scope;/keys/0/metadata/teamId=team_fixture|contradicts the personal owner context;/keys/0/metadata/keyLastFour=aabb|does not match the live Boat key record;/keys/0/metadata/scope/sandboxes=["bx_other"]|requested single-machine scope"#;
    for row in inv_cases.split(';') {
        let (p, msg) = row.split_once('|').unwrap();
        lab.flow_r(&format!("p: {p} | err: renew-key prepare => {msg}"));
    }
    lab.pset(json!({"keys": [{"metadata": unrel}]}));
    lab.err("renew-key prepare", "personal owner key visibility");
    lab.pset(json!({"keys": [{"metadata": rec}, {"metadata": rec}]}));
    lab.err("renew-key prepare", "multiple keys match");
    assert!(lab.state() == init_st && !req_path.exists() && lab.count("key:revoke") == 0);
    lab.pset(json!({"keys": [{"metadata": rec}, {"metadata": unrel}]}));

    let req = lab.prepare_renewal();
    assert!(req_path.exists());
    let key = lab.issue_candidate(&req);
    let cid = key["apiKey"]["id"].as_str().unwrap();
    let cm = format!("renew-key commit --deployed-key-id {cid}");
    let cf = lab.rp("owner-candidate.json");
    patch_json(&cf, r#"/apiKey/scope/sandboxes=["bx_other"]"#);
    lab.err("@stg", "requested single-machine scope");
    pjson(&cf, &key);
    let stg_cases = "/keys/2/metadata/scope/actions/0=account.admin|requested single-machine scope;/keys/2/metadata/expiresAt=null /keys/2/metadata/scope/expiresAt=null|finite expiry;/keys/2/metadata/expiresAt=2099-12-31T23:59:59Z /keys/2/metadata/scope/expiresAt=2099-12-31T23:59:59Z|at most 30 days;/keys/2/metadata/expiresAt=2020-01-01T00:00:00Z /keys/2/metadata/scope/expiresAt=2020-01-01T00:00:00Z|at most 30 days";
    for row in stg_cases.split(';') {
        let (p, msg) = row.split_once('|').unwrap();
        lab.flow_r(&format!("p: {p} | err: @stg => {msg}"));
    }
    let created = utc_plus_hours(0);
    let exp_base = utc_plus_hours(30 * 24);
    let exp_plus_1us = exp_base.replace('Z', ".000001Z");
    let exp_plus_2us = exp_base.replace('Z', ".000002Z");
    for (e, se) in [(&exp_plus_1us, &exp_plus_1us), (&exp_base, &exp_plus_2us)] {
        lab.flow_r(&format!(
            "p: /keys/2/metadata/createdAt={created} /keys/2/metadata/expiresAt={e} /keys/2/metadata/scope/expiresAt={se} | err: @stg => at most 30 days"
        ));
    }
    let pub_lab = Lab::ready();
    let public = pub_lab.pr("/keys/0/metadata");
    let mut extra = public.clone();
    extra["secret"] = json!("synthetic private fixture field");
    extra["scope"]["secret"] = json!("synthetic private fixture field");
    extra["resources"]["secret"] = json!("synthetic private fixture field");
    pub_lab.pset(json!({"/keys/0/metadata": extra}));
    let boat_cmd = |args: &[&str]| {
        Command::new(pub_lab.rp("bin/boat"))
            .args(["--org", "personal", "--no-update"])
            .args(args)
            .env("OMB_OPERATOR_FIXTURE", pub_lab.0.path())
            .output()
            .unwrap()
    };
    let out = boat_cmd(&["api-key", "list", "--json"]);
    assert!(
        out.status.success()
            && serde_json::from_slice::<Value>(&out.stdout).unwrap()
                == json!({"apiKeys": [public]})
    );
    pub_lab.pset(json!({"keyInventoryScenario": {"apiKeys": [public]}}));
    let out = boat_cmd(&["api-key", "list", "--json"]);
    assert!(!out.status.success() && out.stdout.is_empty());
    let out = boat_cmd(&[
        "api-key",
        "revoke",
        public["id"].as_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success()
            && serde_json::from_slice::<Value>(&out.stdout).unwrap() == json!({"ok": true})
    );
    let ab = format!(
        "ok: @stg | p: /keys/2/metadata/expired=true | err: {cm} => does not match the live Boat key record | err: renew-key abort => restore the previous bindings | cnt: key:revoke=0 | p: denyKeyRevoke=true | err: @ab_c => through the Boat owner | err: {cm} => finish aborting | p: denyKeyRevoke=false | ok2: renew-key abort | pr: /keys/2/revoked=true /keys/0/revoked=null"
    );
    lab.flow(&ab);
    assert_ne!(req["name"], lab.prepare_renewal()["name"]);

    let (lab, pin) = Lab::exported("before-maintenance");
    lab.ok("pause");
    let paused = lab.state();
    let rc = json!({"pauseId": paused["maintenance"]["pauseId"], "boatMachineId": paused["machine"]["id"], "generation": pin["generation"], "sha256": pin["sha256"]});
    lab.flow("err: renew-key prepare => complete Home maintenance | err: pause --reconcile => same-machine rollback");
    lab.pset(json!({"paused": false, "boundMachine": lab.pr("/workerMachine")}));
    lab.err("pause --reconcile", "same-machine rollback");
    for patch in "pauseId=00000000000000000000000000000000|boatMachineId=bx_other|generation=2|sha256=invalid".split('|') {
        let mut m = rc.clone();
        apply_spec(&mut m, patch);
        lab.pset(json!({"statusReceipt": m}));
        lab.err("pause --reconcile", "same-machine rollback");
    }
    assert_eq!(lab.st("/maintenance"), paused["maintenance"]);
    lab.pset(json!({"!statusReceipt": null, "acceptedActivation": rc}));
    lab.snapshot(2, Some(&pin), "after-rollback");
    let rev = lab.pr("/pauseRevision");
    lab.flow("ok2: pause --reconcile | cnt: worker:activated=0");
    assert_eq!(lab.pr("/pauseRevision"), rev);
    lab.prepare_renewal();
    lab.flow("ok: pause | err: pause --reconcile => same-machine rollback | err: renew-key prepare => complete Home maintenance");
}

#[test]
fn renewal_abort_and_unimported_candidate_reconciliation() {
    let lab = Lab::ready();
    let req = lab.prepare_renewal();
    let key = lab.issue_candidate(&req);
    let kid = key["apiKey"]["id"].as_str().unwrap();
    let s = format!(
        "ok: @stg | p: restrictedKeyInventory=true | err: @ab_c => personal owner key visibility | cnt: key:revoke=0 | st: /machine/renewal/key/id={kid} | p: restrictedKeyInventory=false /keys/1/hiddenFromInventory=true | err: renew-key abort => did not reject authentication | cnt: key:revoke=0 | st: /machine/renewal/phase=aborting | p: /keys/1/hiddenFromInventory=false /keys/0/revoked=true lostKeyRevokeReply=true | ok2: renew-key abort | cnt: key:revoke=1 | pr: /keys/1/revoked=true | st: /machine/renewal=null"
    );
    lab.flow(&s);

    let lab = Lab::ready();
    let req = lab.prepare_renewal();
    lab.flow("p: lostKeyCreateReply=true");
    let out = lab.owner_create_key(&req);
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(lab.prepare_renewal() == req && lab.pr("/keys").as_array().unwrap().len() == 2);
    lab.flow_r("s: /machine/renewal/id=../invalid | err: status => invalid private JSON record");
    lab.snapshot(1, None, "before-fence");
    lab.flow("ok: @exp | p: restrictedKeyInventory=true | err: @fnc => personal owner key visibility | cnt: key:revoke=0 | p: restrictedKeyInventory=false denyKeyRevoke=true | err: @fnc => through the Boat owner | cnt: boat:stop=0");
    assert_eq!(rjson(&lab.op("key-retirement.json"))["name"], req["name"]);
    let cand = lab.pr("/keys/1/metadata");
    lab.flow("p: /keys/1/metadata/id=00000000-0000-4000-8000-000000000099 denyKeyRevoke=false | err: @fnc => different Worker key ID | cnt: key:revoke=1");
    lab.pset(json!({"/keys/1/metadata": cand, "lostKeyRevokeReply": true}));
    lab.flow("err: @fnc => candidate retirement was not confirmed | cnt: boat:stop=0 | pr: /keys/0/revoked=null /keys/1/revoked=true | p: lostKeyRevokeReply=false | ok: @fnc | pr: /keys/0/revoked=true /keys/1/revoked=true | p: /keys/1/revoked=false | err: @rec => old Worker key reappeared | p: /keys/1/revoked=true | ok: @rec");
}

#[test]
fn renewal_omitted_and_never_attempted_candidates() {
    for act in ["@fnc", "renew-key abort"] {
        let fencing = act == "@fnc";
        let (lab, _) = Lab::exported("before-retirement");
        let req = lab.prepare_renewal();
        let name = req["name"].as_str().unwrap();
        lab.flow("p: lostKeyCreateReply=true");
        assert!(!lab.owner_create_key(&req).status.success());
        let kid = lab.pr("/keys/1/metadata/id");
        let ks = kid.as_str().unwrap();
        if !fencing {
            let ret = json!({"keyId": kid, "name": name, "sandboxId": req["sandboxId"]});
            pjson(&lab.op("key-retirement.json"), &ret);
            lab.flow("s: /machine/renewal/phase=aborting | p: /keys/1/hiddenFromInventory=true");
        }
        let s1 = format!(
            "p: denyRevokeAndHideId={ks} | err2: {act} => candidate retirement was not confirmed | st: /machine/renewal/retiring_id={ks} /machine/renewal/revoked_id=null | err: renew-key abort --confirm-create-never-attempted {name} => candidate creation was recorded | st: /machine/renewal/retiring_id={ks} | p: !denyRevokeAndHideId ambiguousRevokeId={ks} | err: {act} => invalid Boat key revocation reply | pr: /keys/1/revoked=null /keys/0/revoked=null | err: @rec => fence the old writer | cnt: boat:stop=0 boat:new=1 | p: !ambiguousRevokeId failKeyInventoryAfterRevokeId={ks} | err: {act} => list scoped keys failed | st: /machine/renewal/revoked_id={ks} | cnt: key:revoke=4 | p: failKeyInventory=false | ok2: {act} | st: /machine/renewal=null | pr: /keys/1/revoked=true"
        );
        lab.flow(&s1);
        if fencing {
            lab.flow("cnt: key:revoke=5 boat:stop=1 | ok2: @rec | cnt: boat:new=2");
        } else {
            lab.flow("cnt: key:revoke=4 boat:stop=0");
        }

        let (lab, _) = Lab::exported("before-retirement");
        let req = lab.prepare_renewal();
        let name = req["name"].as_str().unwrap();
        lab.flow("p: lostKeyCreateReply=true");
        assert!(!lab.owner_create_key(&req).status.success());
        let s2 = format!(
            "p: /keys/1/hiddenFromInventory=true | err2: {act} => candidate creation is unresolved | st: /machine/renewal/id?str /machine/renewal/retiring_id=null /machine/renewal/phase=pending | err: @rec => fence the old writer | cnt: key:revoke=0 boat:stop=0 boat:new=1 | pr: /keys/1/revoked=null | p: /keys/1/hiddenFromInventory=false | err: renew-key abort --confirm-create-never-attempted {name} => candidate creation was recorded | ok: {act} | st: /machine/renewal=null | pr: /keys/1/revoked=true"
        );
        lab.flow(&s2);

        let (lab, _) = Lab::exported("before-retirement");
        let req = lab.prepare_renewal();
        let name = req["name"].as_str().unwrap();
        let s3 = format!(
            "err: {act} => candidate creation is unresolved | err: renew-key abort --confirm-create-never-attempted other => confirm the exact journaled candidate name | p: restrictedKeyInventory=true | err: renew-key abort --confirm-create-never-attempted {name} => personal owner key visibility | st: /machine/renewal/id?str | p: restrictedKeyInventory=false | ok: renew-key abort --confirm-create-never-attempted {name} | st: /machine/renewal=null | err: renew-key abort --confirm-create-never-attempted {name} => no Worker key renewal is pending | cnt: key:create=1 key:revoke=0 boat:stop=0"
        );
        lab.flow(&s3);
        if fencing {
            lab.flow("ok: @fnc | cnt: boat:stop=1");
        }
    }
}

#[test]
fn legacy_fence_retirement_and_ambiguous_stops() {
    let (lab, _) = Lab::exported("retained");
    lab.ok("pause");
    let (key, ret) = (lab.pr("/keys/0/metadata"), lab.op("key-retirement.json"));
    let saved =
        json!({"keyId": key["id"], "name": key["name"], "sandboxId": lab.st("/machine/id")});
    pjson(&ret, &saved);
    lab.flow("p: @stop0 /keys/0/revoked=true | err: @fnc => personal owner key visibility | st: /machine/phase=ready | s: /machine/phase=fencing | p: /machines/0/stop/status=pending | err: @fnc => personal owner key visibility | cnt: key:usage=0 | p: @stop0 restrictedKeyInventory=true | err: @fnc => read exact key usage failed | p: restrictedKeyInventory=false");
    patch_json(&ret, "sandboxId=bx_other");
    lab.err("@fnc", "does not match the journaled key and sandbox");
    pjson(&ret, &saved);
    lab.flow(r#"p: /keys/0/metadata/scope/sandboxes=["bx_other"] | err: @fnc => requested single-machine scope"#);
    lab.pset(json!({"/keys/0/metadata": key, "/keys/0/hiddenFromInventory": true, "/keys/0/revoked": false}));
    lab.flow("err: @fnc => did not reject authentication | p: /keys/0/metadata/expired=true | err: @fnc => did not reject authentication | err: @rec => fence the old writer | cnt: boat:new=1 | p: /keys/0/revoked=true failKeyInventoryAfterUsage=true | err: @fnc => list scoped keys failed | st: /machine/fence_keys=null | p: failKeyInventoryAfterUsage=false failKeyInventory=false /machines/0/state=running | err: @fnc => personal owner key visibility | cnt: boat:stop=0 | p: @stop0 | ok2: @fnc | st: /machine/phase=fenced | cnt: key:revoke=0 boat:stop=0 | ok2: @rec | cnt: boat:new=2");

    let (lab, _) = Lab::exported("retained");
    lab.ok("pause");
    let key = lab.pr("/keys/0/metadata");
    let rec = json!({"keyId": key["id"], "name": key["name"], "sandboxId": lab.st("/machine/id")});
    pjson(&lab.op("key-retirement.json"), &rec);
    lab.flow(r#"s: /machine/phase=fencing | p: /keys/0/hiddenFromInventory=true /machines/0/stop={"status":"pending"} | err: @fnc => personal owner key visibility | p: /machines/0/stop=null | err: @fnc => did not reject authentication | p: /keys/0/revoked=true deleteOnStop=true | err: @fnc => retention | cnt: boat:stop=0 key:revoke=0 | p: deleteOnStop=false pendingStop=true hideStopReadback=true lostStopReply=true | err: @fnc => completed Boat snapshot is unconfirmed | err: @rec => fence the old writer | err: @fnc => completed Boat snapshot is unconfirmed | err: @rec => fence the old writer | cnt: boat:stop=1 key:revoke=0 boat:new=1 | p: hideStopReadback=false /machines/0/stop/status=completed /machines/0/snapshotAvailable=true | ok2: @fnc | ok2: @rec | cnt: boat:stop=1 key:revoke=0 boat:new=2"#);

    let (lab, _) = Lab::exported("retained");
    lab.flow(r#"p: /machines/0/stop={"status":"failed","id":"stop_aaaaaaaaaaaaaaaa"} denyStop=true | err: @fnc => completed Boat snapshot is unconfirmed | p: denyStop=false | err: @fnc => completed Boat snapshot is unconfirmed | p: /machines/0/stop={"status":"pending","id":"stop_bbbbbbbbbbbbbbbb"} | err: @fnc => completed Boat snapshot is unconfirmed | cnt: boat:stop=1 key:revoke=1 | p: /machines/0/stop/status=failed | ok2: @fnc | cnt: key:revoke=1 boat:stop=2"#);

    let (lab, _) = Lab::exported("before-fence");
    lab.flow("p: /keys/0/metadata/expired=true denyKeyRevoke=true hideInventoryAfterDeniedRevoke=true | err2: @fnc => did not reject authentication | st: /machine/phase=fencing | cnt: key:revoke=1 boat:stop=0 | p: /keys/0/metadata/expired=false restrictedKeyInventory=false denyKeyRevoke=false lostKeyRevokeReply=true pendingStop=true | err: @fnc => stop or completed Boat snapshot is unconfirmed | cnt: key:revoke=2 boat:stop=1 | p: @stop0 restrictedKeyInventory=true /keys/0/revoked=false | err: @fnc => did not reject authentication | p: /keys/0/revoked=true | ok2: @fnc | cnt: key:revoke=2 boat:stop=1");
}

#[test]
fn export_stop_validation_and_loss_proof() {
    let (lab, first) = Lab::exported("one");
    let second = lab.snapshot(2, Some(&first), "two");
    fs::write(lab.rp("worker-2"), "truncated").unwrap();
    lab.err("@exp", "does not match the independent pin");
    assert_eq!(rjson(&lab.op("head.json")), first);
    lab.snapshot(2, Some(&first), "two");
    lab.flow("ok2: @exp");
    lab.pset(json!({"head": first}));
    lab.err("@exp", "regressed");
    assert!(rjson(&lab.op("head.json")) == second && rjson(&lab.op("pins/1.json")) == first);

    let (lab, _) = Lab::exported("synthetic-write");
    lab.flow("p: pendingStop=true | err: @fnc => completed Boat snapshot is unconfirmed");
    let bad_stops = r#"/machines/0/snapshotAvailable=false|/machines/0/stop={"status":"pending"}|/machines/0/stop={"status":"failing"}|/machines/0/stop={"status":"unknown"}|/machines/0/stop={"status":"completed","forced":true}|/machines/0/stop=null|/machines/0/stoppedAt=null|/machines/0/archiveAfter=2026-03-01T04:40:00Z|/machines/0/dataExpiredAt=2026-03-01T04:40:00Z"#;
    for patch in bad_stops.split('|') {
        lab.flow(&format!("p: @stop0 /machines/0/dataExpiredAt=null {patch} | err: @fnc => completed Boat snapshot is unconfirmed | err: @rec => fence the old writer | cnt: boat:new=1"));
    }
    lab.flow("p: @stop0 /machines/0/dataExpiredAt=null | ok: @fnc | p: /limits/canStart=false | err: @rec => cannot confirm a zero-dollar personal start");
    lab.flow_r("err: @rec --app-origin $A => select --app-origin before a replacement is planned | cnt: boat:new=1");
    lab.flow("p: /limits/canStart=true | ok2: @rec | st: /settings/appOrigin?absent | cnt: boat:new=2 boat:stop=1");
    lab.assert_app_config("bx_sample2", None);

    let (lab, _) = Lab::exported("last-accepted-write");
    lab.flow("p: /machines/0/state=error /machines/0/missing=true | err: @fnc => missing sandbox is insufficient | cnt: key:revoke=0");
    let pf = lab.rp("loss.json");
    let mut proof = json!({"machineId": "bx_other", "providerReference": "synthetic-ticket", "writerPermanentlyUnavailable": true});
    pjson(&pf, &proof);
    lab.err("@fnc --loss-proof $D/loss.json", "does not establish");
    proof["machineId"] = json!("bx_sample1");
    pjson(&pf, &proof);
    lab.flow("ok: @fnc --loss-proof $D/loss.json | cnt: boat:stop=0 | ok: @rec");
    let marker = fs::read_to_string(lab.rp("bx_sample2/omb/data/marker")).unwrap();
    assert_eq!(marker, "last-accepted-write");
}

#[test]
fn replacement_recovery_and_app_origin_opt_in() {
    let lab = Lab::with_app();
    lab.flow("p: legacyKeyIds=true | ok: @inst | ok: start | issue");
    let b1 = lab.bindings();
    lab.assert_app_config("bx_sample1", Some(APP));
    assert!(b1["PUBLIC_ORIGIN"] == CONTROL && b1["BOOKMARK_ORIGIN"] == APP);
    let p1 = lab.snapshot(1, None, "captured-one");
    lab.flow(
        "ok: @exp | err: @rec => fence the old writer | p: draining=true | err: @fnc => HTTP 409",
    );
    let p2 = lab.snapshot(2, Some(&p1), "last-accepted-write");
    lab.flow("p: draining=false | err: @fnc => final head | cnt: key:revoke=0 | ok: @exp | p: denyKeyRevoke=true | err: @fnc => through the Boat owner | cnt: boat:stop=0 | err: @rec => fence the old writer | p: /keys/0/revoked=true | ok2: @fnc | pr: /machines/0/state=stopped | cnt: boat:stop=1");
    lab.flow_r("err: @rec --app-origin https://other.example.com => does not match the journaled appOrigin | cnt: boat:new=1");
    lab.flow("p: failRestore=true | err: @rec => restore did not publish | err: start => incomplete | p: failRestore=false denyFilePut=true failPublish=true | err: @rec --transfer-source-ipv4 192.0.2.24 => publication is unresolved | err: start => incomplete | p: failPublish=false lostPublishReply=true | ok: @rec --transfer-source-ipv4 192.0.2.24 | ok: @rec | cnt: vault:restore:bx_sample2=2 vault:publish:bx_sample2=1 boat:new=2 runtime:start:bx_sample2=0");
    let repl = lab.rp("bx_sample2/omb");
    lab.assert_app_config("bx_sample2", Some(APP));
    assert_eq!(
        fs::read_to_string(repl.join("data/marker")).unwrap(),
        "last-accepted-write"
    );
    assert_eq!(rjson(&lab.op("head.json")), p2);
    for g in 1..=2 {
        let p = repl.join(format!("runtime-state/chain/{g}.ombv"));
        assert_eq!(mode(&p), 0o600);
        let w = lab.rp(&format!("worker-{g}"));
        assert_eq!(fs::read(&p).unwrap(), fs::read(w).unwrap());
    }
    lab.flow("ok: start | ok: @bind");
    let b2 = lab.bindings();
    assert_eq!(b2["BOAT_PORT_AUTH"], "synthetic-cookie:gen17");
    let diff = "BOAT_MACHINE_ID BOAT_API_KEY RUNTIME_TOKEN";
    let same = "OMB_CLOUD_MACHINE_ID OMB_CLOUD_BOOTSTRAP_SECRET OWNER_KEY EXPORT_KEY PUBLIC_ORIGIN BOOKMARK_ORIGIN";
    assert!(diff.split(' ').all(|k| b1[k] != b2[k]) && same.split(' ').all(|k| b1[k] == b2[k]));
    lab.flow("err: @act => HTTP 409 | pr: /paused=true");
    lab.pset(json!({"workerMachine": b2["BOAT_MACHINE_ID"]}));
    lab.flow("ok: @act | pr: /paused=false");
    let p3 = lab.snapshot(3, Some(&p2), "on-replacement");
    lab.flow("ok: @exp | ok: pause --refresh");
    lab.pset(json!({"paused": false, "acceptedActivation": {"pauseId": lab.st("/maintenance/pauseId"), "boatMachineId": b2["BOAT_MACHINE_ID"], "generation": p3["generation"], "sha256": p3["sha256"]}}));
    lab.ok("pause --reconcile");
    assert_eq!(lab.prepare_renewal()["sandboxId"], b2["BOAT_MACHINE_ID"]);

    let lab = Lab::ready();
    lab.flow_r("err: @rec --app-origin $A => fence the old writer");
    let pin = lab.snapshot(1, None, "synthetic-write");
    lab.flow("ok: @exp | ok: @fnc");
    let fenced = lab.state();
    lab.flow_r("err: @rec --app-origin https://invalid.test => invalid appOrigin\np: hideStopReadback=true | err: @rec --app-origin $A => old writer fence is unconfirmed");
    let arc = lab.op("archives/1.ombv");
    let ct = fs::read(&arc).unwrap();
    fs::write(&arc, b"corrupted synthetic archive").unwrap();
    lab.err(
        "@rec --app-origin $A",
        "encrypted head payload does not match",
    );
    fs::write(&arc, ct).unwrap();
    assert!(lab.state() == fenced && lab.count("boat:new") == 1);
    lab.flow("p: /limits/canStart=false | err: @rec --app-origin $A => cannot confirm a zero-dollar personal start");
    let pl = lab.state();
    let mut exp_s = fenced["settings"].clone();
    exp_s["appOrigin"] = json!(APP);
    assert_ne!(
        pl["machine"]["incarnation"],
        fenced["machine"]["incarnation"]
    );
    assert!(pl["settings"] == exp_s && pl["machine"]["phase"] == "planned");
    assert!(
        pl["machine"]["restore"] == pin
            && "home maintenance fenced"
                .split(' ')
                .all(|k| pl[k] == fenced[k])
    );
    lab.flow_r("cnt: boat:new=1 | err: @rec --app-origin https://other.example.com => does not match the journaled appOrigin");
    lab.flow("p: /limits/canStart=true failRestore=true | err: @rec --app-origin $A => restore did not publish | p: failRestore=false | ok: @rec | ok: @rec --app-origin $A | cnt: boat:new=2 | ok: start | ok: @bind");
    lab.assert_app_config("bx_sample2", Some(APP));
    let b = lab.bindings();
    assert_eq!(lab.st("/machine/incarnation"), pl["machine"]["incarnation"]);
    assert!(b["PUBLIC_ORIGIN"] == CONTROL && b["BOOKMARK_ORIGIN"] == APP);
    lab.pset(json!({"workerMachine": b["BOAT_MACHINE_ID"]}));
    lab.ok("@act");
}

#[test]
fn recovery_exec_receipts_and_stage_reconciliation() {
    let (lab, _) = Lab::fenced("synthetic-write");
    let (rt, vault) = (lab.rp("bx_sample2/omb"), lab.rp("bin/vault"));
    let (staged, trusted) = (
        rt.join("restore-stage/omb-vault"),
        fs::read(&vault).unwrap(),
    );
    let raw = format!("{}  /home/user/omb/restore-stage/omb-vault", sha(&vault));
    lab.flow(
        "p: corruptStagedVault=true | err: @rec => root-owned Vault executable does not match",
    );
    assert_ne!(fs::read(&staged).unwrap(), trusted);
    lab.flow("p: corruptStagedVault=false");
    let inv = "invalid Boat exec receipt";
    let fail = "Boat exec receipt did not confirm command success";
    let trunc = "Boat exec receipt shows truncated output";
    let cases = json!([
        [{"raw": "{fixture diagnostic"}, inv], [{"raw": raw}, inv], [{"omit": ["success"]}, inv], [{"omit": ["signal"]}, inv],
        [{"fields": {"stdout": ["fixture diagnostic"]}}, inv], [{"fields": {"exitCode": null}}, inv],
        [{"fields": {"success": false}}, fail], [{"fields": {"exitCode": 7}}, fail], [{"fields": {"timedOut": true}}, fail],
        [{"fields": {"launcherFailed": true}}, fail], [{"fields": {"oomKilled": true}}, fail], [{"fields": {"signal": "SIGTERM"}}, fail],
        [{"fields": {"stdoutTruncated": true}}, trunc], [{"fields": {"stderrTruncated": true}}, trunc],
        [{"fields": {"stdout": "a".repeat(1025)}}, "Boat command reply exceeded its receipt limit"], [{"status": 1}, "Boat runtime command failed"],
    ]);
    for row in cases.as_array().unwrap() {
        lab.pset(json!({"execReceipts": {"sudo sha256sum": row[0]}}));
        let msg = format!("{} !fixture diagnostic", row[1].as_str().unwrap());
        lab.err("@rec", &msg);
        assert!(fs::read(&staged).unwrap() == trusted && !rt.join("data").exists());
        assert!(lab.st("/machine/restore_parent").is_null());
    }
    lab.flow(
        "cnt: vault:restore:bx_sample2=0 vault:publish:bx_sample2=0 | err: start => incomplete",
    );
    lab.pset(json!({"execReceipts": {"sudo sha256sum": {"fields": {"stderr": "a".repeat(1025)}}}}));
    lab.flow("ok: @rec | cnt: boat:new=2 vault:restore:bx_sample2=1 vault:publish:bx_sample2=1");

    let (lab, _) = Lab::fenced("synthetic-write");
    let rt = lab.rp("bx_sample2/omb");
    lab.flow("p: lostRestoreReply=true | err: @rec => could not reconcile the root-owned restore staging path | err: start => incomplete | p: lostRestoreReply=false hideRestoredTree=false");
    assert!(!rt.join("data").exists());
    let (stage, orig) = (rt.join("restore-stage"), rt.join("original-stage"));
    fs::rename(&stage, &orig).unwrap();
    fs::create_dir(&stage).unwrap();
    lab.flow("err: @rec => staging directory changed since the pinned restore intent | cnt: vault:restore:bx_sample2=1 vault:publish:bx_sample2=0");
    fs::rename(&stage, rt.join("different-stage")).unwrap();
    fs::rename(&orig, &stage).unwrap();
    lab.flow("p: failPublish=true | err: @rec => restore publication is unresolved");
    let (data, ver) = (stage.join("data"), stage.join("verified-data"));
    fs::rename(&data, &ver).unwrap();
    fs::create_dir(&data).unwrap();
    lab.flow("err: @rec => staged data identity differs from the verified restore | cnt: vault:publish:bx_sample2=0");
    assert!(!rt.join("data").exists());
    fs::rename(&data, stage.join("different-data")).unwrap();
    fs::rename(&ver, &data).unwrap();
    lab.flow("p: failPublish=false | ok2: @rec | cnt: vault:restore:bx_sample2=1 vault:publish:bx_sample2=1");
    let marker = fs::read_to_string(rt.join("data/marker")).unwrap();
    assert_eq!(marker, "synthetic-write");
}

#[test]
fn pause_and_activation_reconciliation() {
    let (lab, first) = Lab::recovered();
    lab.flow("p: lostActivationReply=true | err: @act => private HTTPS request failed | p: lostActivationReply=false @stop1");
    lab.snapshot(2, Some(&first), "worker-advanced");
    lab.flow("ok: @exp | st: /machine/activation=pending");
    let committed = lab.prov();
    for patch in "boatMachineId=bx_other|pauseId=f0000000000000000000000000000001|generation=2|sha256=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".split('|') {
        let mut m = committed["acceptedActivation"].clone();
        apply_spec(&mut m, patch);
        lab.pset(json!({"statusReceipt": m}));
        lab.flow("err: @act => status did not confirm the saved activation | st: /machine/activation=pending");
        lab.set_prov(&committed);
    }
    let bad_st = "omitStatusReceipt=true statusReceipt=null statusGeneration=0 omitStatusBoatMachineId=true statusBoatMachineId=null statusBoatMachineId=bx_other";
    for p in bad_st.split(' ') {
        lab.flow_r(&format!(
            "p: {p} | err: @act => status did not confirm the saved activation"
        ));
    }
    lab.flow("ok2: @act | st: /machine/activation=confirmed | cnt: https:/_omb/activate=1 worker:activated=1");

    let (lab, _) = Lab::recovered();
    lab.flow("p: dropActivationRequest=true | err: @act => private HTTPS request failed | pr: /paused=true | st: /machine/activation=pending | p: dropActivationRequest=false | ok: @act | st: /machine/activation=confirmed | cnt: https:/_omb/activate=2 https:/_omb/pause=1 worker:activated=1");

    let (lab, _) = Lab::recovered();
    lab.flow("p: allowMissingPauseId=true lostActivationReply=true | err: @act => private HTTPS request failed");
    lab.flow_r("s: /machine/activation_request/pauseId=f0000000000000000000000000000001 | err: @act => does not match the recorded pause | cnt: https:/_omb/activate=1");
    lab.pset(json!({"paused": true, "pauseRevision": 2, "pauseId": "00000000000000000000000000000002", "statusReceipt": lab.pr("/acceptedActivation"), "lostActivationReply": false}));
    lab.flow("err: @act => HTTP 503 | pr: /paused=true | st: /machine/activation=pending | cnt: worker:activated=1 | err: pause => activation is unresolved | cnt: https:/_omb/pause=1 | ok: pause --refresh | ok: @act | pr: /paused=false | cnt: worker:activated=2");
    assert_eq!(lab.pr("/acceptedActivation/pauseId"), lab.pr("/pauseId"));
    lab.flow("p: paused=true pauseRevision=4 pauseId=00000000000000000000000000000004 | err: @act => status did not confirm the saved activation | pr: /paused=true | cnt: https:/_omb/activate=3 worker:activated=2");

    let (lab, _) = Lab::exported("synthetic-write");
    lab.flow("p: lostPauseReply=true | err: pause => private HTTPS request failed | p: lostPauseReply=false invalidPauseId=true | err: pause => invalid Worker pause ID | p: invalidPauseId=false | ok2: pause | cnt: https:/_omb/pause=3");
    let pause = lab.pr("/pauseId");
    lab.flow("ok: @fnc | ok: @rec | ok: start | issue | ok: @act | err: pause => already confirmed activation | cnt: https:/_omb/pause=3");
    assert_eq!(lab.pr("/acceptedActivation/pauseId"), pause);

    let (lab, _) = Lab::exported("synthetic-write");
    lab.flow("p: lostPauseReply=true | err: pause => private HTTPS request failed | p: lostPauseReply=false paused=false | err: pause => pause outcome is unresolved while the Worker is active | err: @fnc => pause outcome is unresolved while the Worker is active | cnt: https:/_omb/pause=1 key:revoke=0 boat:stop=0");

    let (lab, _) = Lab::fenced("synthetic-write");
    lab.flow("s: !maintenance | err: @rec => record a Worker pause | cnt: boat:new=1 | ok: pause | ok: @rec | ok: start | issue | s: /machine/activation=pending /machine/!activation_request | err: @act => legacy activation | cnt: https:/_omb/activate=0 | ok: pause --refresh | ok: @act");
}

#[test]
fn check_monitoring_expiry_chain_audit_and_fail_closed() {
    let lab = Lab::signed();
    let (before, calls) = (lab.state(), lab.rp("calls"));
    fs::write(&calls, "").unwrap();
    lab.flow("chk: ok check => /home/diskFreePercent=60.0 /home/isolation/box=bwrap /worker/machineMatches=true /worker/lastHomeWake/receivedAt=456 /worker/resumeRequests=3 /key/status=ok");
    let ro = "boat:list boat:network boat:api-key key:list https:/_omb/status";
    for st in ["stopped", "archived"] {
        fs::write(&calls, "").unwrap();
        lab.flow(&format!(
            "p: @stop0 /machines/0/state={st} | chk: ok check => /home/status=asleep"
        ));
        let c = fs::read_to_string(&calls).unwrap();
        assert!(c.lines().all(|l| ro.split(' ').any(|r| r == l)));
    }
    lab.flow(
        r#"p: /machines/0/inboundAllow=["0.0.0.0/0"] | chk: err check => /errors=["boat_network"]"#,
    );
    assert_eq!(lab.state(), before);

    let lab = Lab::signed();
    let d = utc_plus_hours(35);
    let s = format!(
        r#"p: @stop0 /keys/0/metadata/expiresAt={d} /keys/0/metadata/scope/expiresAt={d} | chk: err check => /warnings=["expiring_soon"] /key/daysRemaining=2 | chk: ok check --warn-key-days 1 => /ok=true | p: /keys/0/metadata/expired=true | chk: err check => /key/status=expired | p: /keys/0/metadata/scope/actions=[] statusBoatMachineId=https://private-marker | chk: err check => /errors=["worker_mismatch","key_unavailable"]"#
    );
    lab.flow(&s);

    let lab = Lab::signed();
    lab.flow("p: @stop0");
    let pin = lab.snapshot(1, None, "one");
    lab.flow("ok: @exp | chk: ok @audit => /backup/localPin=current");
    lab.snapshot(2, Some(&pin), "two");
    lab.flow("chk: err @audit => /backup/localPin=behind");
    fs::write(lab.rp("worker-1"), "corrupt").unwrap();
    lab.flow("chk: err @audit => /backup/status=failed | cnt: https:/api/cloud/health=0");
    assert_eq!(rjson(&lab.op("head.json")), pin);
    assert!(!lab.op("archives/2.ombv").exists() && !lab.op("pins/2.json").exists());

    let lab = Lab::signed();
    lab.flow(r#"p: omitStatusCounters=true | chk: err check => /worker/reachable=false /errors=["worker_unavailable"] | p: omitStatusCounters=false paused=true | chk: err check => /warnings=["worker_paused"] | p: paused=false statusBoatMachineId=bx_wrong | chk: err @audit => /worker/machineMatches=false | cnt: https:/api/cloud/health=0 https:/_omb/export/head=0 | p: @stop0 !statusBoatMachineId"#);
    lab.snapshot(1, None, "initial");
    lab.flow("chk: err @audit => /backup/status=failed");
    assert!(!lab.op("head.json").exists());
    fs::remove_file(lab.op("operator.lock")).unwrap();
    summary(lab.run("check"), false);
    assert!(!lab.op("operator.lock").exists());
}

#[test]
fn upgrade_image_lifecycle_mounts_rollbacks_and_guards() {
    let lab = Lab::new();
    let before = fs::read(lab.rp("calls")).unwrap();
    let bad = "|--help|x;echo|x\n|private-marker|ghcr.io/milind-soni/openmausbot-cloud-home:tag$(whoami)|ghcr.io/milind-soni/openmausbot-cloud-home@sha256:abc";
    let v = lab.rp("bin/vault");
    for b in bad.split('|') {
        let out = lab.cli(&[
            "upgrade-image",
            "--image",
            b,
            "--vault",
            v.to_str().unwrap(),
        ]);
        assert_eq!(summary(out, false)["stage"], "validate");
    }
    lab.flow("chk: ok upgrade-image --image $U --vault $V => /dryRun=true");
    assert_eq!(fs::read(lab.rp("calls")).unwrap(), before);

    let lab = Lab::upgrade_ready();
    let rt = lab.rp("bx_sample1/omb");
    let cfg_path = rt.join("runtime.json");
    let mut exp = rjson(&cfg_path);
    lab.flow("p: lostActivationReply=true | chk: ok @upg => /stage=complete /paused=false /backupGeneration=2 | st: /maintenance/state=resumed");
    assert_eq!(rjson(&rt.join("runtime.json.pre-upgrade")), exp);
    let dig = "a".repeat(64);
    exp["image"] = json!(format!(
        "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:{dig}"
    ));
    let mut pre = fs::read_dir(lab.op("pre-upgrade")).unwrap();
    let bk = pre.next().unwrap().unwrap().path();
    assert!(rjson(&cfg_path) == exp && lab.st("/machine/image") == exp["image"]);
    assert!(rjson(&lab.op("head.json"))["generation"] == 1 && !lab.op("archives/2.ombv").exists());
    assert!(
        rjson(&bk.join("2.ombv"))["marker"] == "fresh"
            && rjson(&bk.join("receipt.json"))["generation"] == 2
    );
    let calls = fs::read_to_string(lab.rp("calls")).unwrap();
    let mut lines = calls.lines();
    let seq = "image:pull https:/_omb/pause vault:verify https:/api/cloud/power/sleep https:/_omb/prepare https:/_omb/archive https:/_omb/thaw vault:verify image:switch runtime:start:bx_sample1 https:/api/health files:checked https:/api/cloud/box worker:activated";
    for ev in seq.split(' ') {
        assert!(lines.any(|c| c == ev), "missing {ev}: {calls}");
    }
    lab.flow("cnt: data:checked=0 | chk: ok @upg => /stage=already_current | cnt: image:switch=1 https:/_omb/pause=1");

    let lab = Lab::upgrade_ready();
    let cfg_path = lab.rp("bx_sample1/omb/runtime.json");
    patch_json(&cfg_path, "dataMount=true");
    let cfg = rjson(&cfg_path);
    lab.flow("p: failNewData=true | chk: err @upg => /stage=verify /rollback=verified | cnt: data:checked=2");
    assert_eq!(rjson(&cfg_path), cfg);

    let rbs = "failNewStart failNewHealth failNewIsolation failNewFiles lostSwitchReply";
    for fault in rbs.split(' ') {
        let lab = Lab::upgrade_ready();
        let cfg = lab.rp("bx_sample1/omb/runtime.json");
        let before = fs::read(&cfg).unwrap();
        lab.flow(&format!("p: {fault}=true | chk: err @upg => /rollback=verified /paused=false | cnt: image:rollback=1 worker:activated=1"));
        assert_eq!(fs::read(&cfg).unwrap(), before);
        assert_eq!(lab.st("/machine/image"), omb_home::CLOUD_HOME_IMAGE);
    }
    for fault in "badCapture failRollback dropActivationRequest".split(' ') {
        let lab = Lab::upgrade_ready();
        let (iso, sw) = (fault == "failRollback", usize::from(fault != "badCapture"));
        let rb = if iso { "unconfirmed" } else { "not_attempted" };
        lab.flow(&format!("p: {fault}=true failNewIsolation={iso} | chk: err @upg => /paused=true /pauseMatches=true /rollback={rb} | cnt: https:/_omb/thaw=1"));
        lab.flow(&format!("chk: err @upg => /ok=false | cnt: image:switch={sw} https:/_omb/pause=1 worker:activated=0"));
    }

    let lab = Lab::upgrade_ready();
    lab.flow("p: failPull=true !digest stopDuringPull=false | chk: err @upg => /stage=pull | p: failPull=false digest=https://private-marker stopDuringPull=false | chk: err @upg => /stage=pull | p: failPull=false !digest stopDuringPull=true | chk: err @upg => /stage=pull | cnt: https:/_omb/pause=0 image:switch=0 boat:resume=0");
}
