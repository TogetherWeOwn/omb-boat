use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const CONTROL_ORIGIN: &str = "https://home.example.workers.dev";
const APP_ORIGIN: &str = "https://home.example.com";

struct Lab {
    root: TempDir,
    programs: PathBuf,
    operator: PathBuf,
    vault: PathBuf,
    runtime: PathBuf,
}

fn private_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn mark_stopped(machine: &mut Value) {
    machine["state"] = json!("stopped");
    machine["stop"] = json!({"status": "completed", "forced": false});
    machine["snapshotAvailable"] = json!(true);
    machine["stoppedAt"] = json!("2026-03-01T04:30:00Z");
    machine["archiveAfter"] = Value::Null;
}

impl Lab {
    fn new() -> Self {
        let lab = Self::uninitialized();
        lab.init(None, None);
        lab
    }

    fn with_app_origin() -> Self {
        let lab = Self::uninitialized();
        lab.init(Some(json!(APP_ORIGIN)), None);
        lab
    }

    fn uninitialized() -> Self {
        let root = tempfile::tempdir().unwrap();
        let programs = root.path().join("bin");
        let operator = root.path().join("operator");
        fs::create_dir(&programs).unwrap();
        fs::create_dir(&operator).unwrap();
        fs::set_permissions(&operator, fs::Permissions::from_mode(0o700)).unwrap();
        let fixture = programs.join("fake.py");
        fs::write(&fixture, include_bytes!("fake.py")).unwrap();
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
        for program in ["boat", "curl", "vault", "runtime"] {
            symlink(&fixture, programs.join(program)).unwrap();
        }
        // Keep the installed executable basenames after canonicalization.
        for program in ["vault", "runtime"] {
            let path = programs.join(program);
            fs::remove_file(&path).unwrap();
            fs::copy(&fixture, path).unwrap();
        }
        let lab = Self {
            root,
            operator,
            vault: programs.join("vault"),
            runtime: programs.join("runtime"),
            programs,
        };
        lab.set_provider(&json!({
            "machines": [],
            "keys": [],
            "limits": {
                "ok": true, "canStart": true, "nextStartDollars": 0,
                "activeSandboxes": 0, "maxActiveSandboxes": 5, "hasSeatPlan": true,
                "keepGoing": {"enabled": false, "mode": "wallet"},
                "subscriptionRemainingSeconds": 4000,
                "planIncluded": {"vmHours": 10, "vmHoursRemaining": 1.0, "periodEnd": "2099-12-31T23:59:59Z"},
                "wallet": {"balanceDollars": 12.5},
                "starts": {
                    "unlimited": false,
                    "minute": {"limit": 5, "used": 2, "remaining": 3},
                    "hour": {"limit": 50, "used": 40, "remaining": 10},
                    "day": {"limit": 100, "used": 90, "remaining": 10},
                },
                "machineTypes": [{"type": "default", "available": true}],
            },
        }));
        lab
    }

    fn init(&self, app_origin: Option<Value>, expected_error: Option<&str>) {
        let path = self.root.path().join("config.json");
        let mut settings = json!({
            "publicOrigin": CONTROL_ORIGIN,
            "cloudAdminUrl": "https://admin.example.test",
            "ownerEmail": "owner@example.test",
        });
        if let Some(app_origin) = app_origin {
            settings["appOrigin"] = app_origin;
        }
        private_json(&path, &settings);
        let args = [
            "init",
            "--config",
            path.to_str().unwrap(),
            "--vault",
            self.vault(),
        ];
        if let Some(error) = expected_error {
            self.fails(&args, error);
        } else {
            self.ok(&args);
        }
    }

    fn vault(&self) -> &str {
        self.vault.to_str().unwrap()
    }

    fn runtime(&self) -> &str {
        self.runtime.to_str().unwrap()
    }

    fn cli(&self, args: &[&str]) -> Output {
        let mut path = vec![self.programs.clone()];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        Command::new(env!("CARGO_BIN_EXE_omb-operator"))
            .args(["--state-dir", self.operator.to_str().unwrap(), "--boat"])
            .arg(self.programs.join("boat"))
            .args(args)
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("OMB_OPERATOR_FIXTURE", self.root.path())
            .env("SSLKEYLOGFILE", self.root.path().join("sslkeylog"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let output = self.cli(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn fails(&self, args: &[&str], message: &str) -> Output {
        let output = self.cli(args);
        assert!(!output.status.success(), "unexpected success: {args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn install_args(&self, action: &'static str) -> [&str; 5] {
        [action, "--runtime", self.runtime(), "--vault", self.vault()]
    }

    fn provider(&self) -> Value {
        read_json(&self.root.path().join("provider.json"))
    }

    fn set_provider(&self, value: &Value) {
        private_json(&self.root.path().join("provider.json"), value);
    }

    fn provider_change(&self, change: impl FnOnce(&mut Value)) {
        let mut value = self.provider();
        change(&mut value);
        self.set_provider(&value);
    }

    fn count(&self, event: &str) -> usize {
        fs::read_to_string(self.root.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|call| *call == event)
            .count()
    }

    fn settings(&self) -> Value {
        read_json(&self.operator.join("state.json"))
    }

    fn assert_app_config(&self, machine: &str, app_origin: Option<&str>) {
        let path = self.root.path().join(machine).join("omb");
        let canonical = app_origin.unwrap_or(CONTROL_ORIGIN);
        assert_eq!(read_json(&path.join("runtime.json"))["sandbox"], true);
        assert!(self.count(&format!("sandbox:load:{machine}")) >= 1);
        assert_eq!(
            read_json(&path.join("runtime.json"))["publicOrigin"],
            canonical
        );
        let env = fs::read_to_string(path.join("home.env")).unwrap();
        assert_eq!(env.lines().count(), 5);
        let vars: std::collections::BTreeMap<_, _> = env
            .lines()
            .map(|line| line.split_once('=').unwrap())
            .collect();
        assert_eq!(vars["OMB_PUBLIC_URL"], canonical);
        assert_eq!(vars["OMB_CLOUD_ADMIN_URL"], "https://admin.example.test");
        assert_eq!(
            vars.keys().copied().collect::<Vec<_>>(),
            [
                "OMB_CLOUD_ADMIN_URL",
                "OMB_CLOUD_BOOTSTRAP_SECRET",
                "OMB_CLOUD_MACHINE_ID",
                "OMB_CLOUD_ROLE",
                "OMB_PUBLIC_URL",
            ]
        );
    }

    fn bindings(&self) -> Value {
        let machine = self.settings()["machine"]["incarnation"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = self.operator.join(format!("bindings-{machine}.json"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        read_json(&path)
    }

    fn issue(&self) {
        self.ok(&["bindings", "--approved-private-deployment", "--issue-key"]);
        let bindings = self.bindings();
        self.provider_change(|p| {
            p["exportKey"] = bindings["EXPORT_KEY"].clone();
            p["workerMachine"] = bindings["BOAT_MACHINE_ID"].clone();
        });
    }

    fn snapshot(&self, generation: u64, parent: Option<&Value>, marker: &str) -> Value {
        let bytes = serde_json::to_vec(&json!({
            "generation": generation, "parent": parent.map(|p| &p["sha256"]), "marker": marker,
        }))
        .unwrap();
        fs::write(
            self.root.path().join(format!("worker-{generation}")),
            &bytes,
        )
        .unwrap();
        let head = json!({
            "generation": generation, "bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(&bytes))
        });
        self.provider_change(|p| p["head"] = head.clone());
        head
    }

    fn start_fixture(&self) {
        self.ok(&self.install_args("install"));
        self.ok(&["start"]);
        self.issue();
    }

    fn pause_for_runtime_switch(&self) -> PathBuf {
        self.start_fixture();
        self.snapshot(1, None, "before-runtime-switch");
        self.ok(&["pause"]);
        self.ok(&["export", "--vault", self.vault()]);
        self.provider_change(|p| p["reportCurrentPauseId"] = json!(true));
        let next = self.programs.join("next-runtime");
        let mut bytes = fs::read(&self.runtime).unwrap();
        bytes.extend_from_slice(b"\n# Reviewed replacement fixture\n");
        fs::write(&next, bytes).unwrap();
        fs::set_permissions(&next, fs::Permissions::from_mode(0o700)).unwrap();
        next
    }

    fn live_installation(&self) -> PathBuf {
        let state = self.settings();
        self.root
            .path()
            .join(state["machine"]["id"].as_str().unwrap())
            .join("omb")
    }

    fn stage_runtime(&self, runtime: &Path) {
        let live = self.live_installation();
        fs::copy(runtime, live.join("bin/omb-runtime")).unwrap();
        fs::write(
            live.join("binaries.sha256"),
            format!(
                "{:x}  /home/user/omb/bin/omb-runtime\n{:x}  /home/user/omb/bin/omb-vault\n",
                Sha256::digest(fs::read(runtime).unwrap()),
                Sha256::digest(fs::read(&self.vault).unwrap())
            ),
        )
        .unwrap();
    }

    fn confirm_runtime_args<'a>(&'a self, previous: &'a Path, next: &'a Path) -> [&'a str; 8] {
        [
            "confirm-runtime",
            "--previous",
            previous.to_str().unwrap(),
            "--runtime",
            next.to_str().unwrap(),
            "--vault",
            self.vault(),
            "--confirm-switch",
        ]
    }

    fn prepare_renewal(&self) -> Value {
        self.ok(&["renew-key", "prepare"]);
        let path = self.operator.join("renewal-request.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        read_json(&path)
    }

    fn owner_boat(&self, args: &[&str]) -> Output {
        Command::new(self.programs.join("boat"))
            .args(["--org", "personal", "--no-update"])
            .args(args)
            .env("OMB_OPERATOR_FIXTURE", self.root.path())
            .output()
            .unwrap()
    }

    fn owner_create_key(&self, request: &Value) -> Output {
        self.owner_boat(&[
            "api-key",
            "create",
            request["name"].as_str().unwrap(),
            "--sandbox",
            request["sandboxId"].as_str().unwrap(),
            "--actions",
            request["actions"].as_str().unwrap(),
            "--ttl",
            request["ttl"].as_str().unwrap(),
            "--json",
        ])
    }

    fn issue_candidate(&self, request: &Value) -> (PathBuf, Value) {
        let output = self.owner_create_key(request);
        assert!(output.status.success());
        let key = serde_json::from_slice(&output.stdout).unwrap();
        let path = self.root.path().join("owner-candidate.json");
        private_json(&path, &key);
        (path, key)
    }
}

#[test]
fn sandbox_install_verifies_assets_before_publication_and_retries_failed_load() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    let host = lab.root.path().join("bx_sample1");
    lab.provider_change(|p| p["corruptStagedSandbox"] = json!(true));
    lab.fails(&install, "did not match the trusted asset");
    assert!(!host.join("etc/apparmor.d/omb-home-narrow").exists());
    assert!(!host.join("etc/sudoers.d/omb-sandbox").exists());
    assert_eq!(lab.count("sandbox:load:bx_sample1"), 0);

    lab.provider_change(|p| {
        p["corruptStagedSandbox"] = json!(false);
        p["failSandboxLoad"] = json!(true);
    });
    lab.fails(&install, "could not load the pinned Home sandbox profiles");
    lab.fails(&["start"], "installation or restore is incomplete");
    assert!(!host.join("omb/data").exists());

    lab.provider_change(|p| p["failSandboxLoad"] = json!(false));
    lab.ok(&install);
    let config = host.join("omb/runtime.json");
    assert_eq!(read_json(&config)["sandbox"], true);
    for (path, mode) in [
        ("etc/apparmor.d/omb-home-narrow", 0o644),
        ("etc/mausbot/seccomp-omb-home.json", 0o644),
        ("usr/local/libexec/omb-sandbox-check", 0o755),
        ("etc/sudoers.d/omb-sandbox", 0o440),
    ] {
        assert_eq!(fs::metadata(host.join(path)).unwrap().mode() & 0o777, mode);
    }
    // Re-running install on an installed deployment leaves its setting alone.
    let mut existing = read_json(&config);
    existing.as_object_mut().unwrap().remove("sandbox");
    private_json(&config, &existing);
    lab.ok(&install);
    assert_eq!(read_json(&config), existing);
    assert_eq!(lab.count("sandbox:load:bx_sample1"), 2);
    assert_eq!(lab.count("boat:new"), 1);
}

fn signed_home() -> Lab {
    let lab = Lab::with_app_origin();
    lab.ok(&lab.install_args("install"));
    lab.ok(&["start"]);
    lab.issue();
    lab.provider_change(|p| {
        p["signedReports"] = json!({
            "health": {"body": {
                "v": 1, "version": "0.1.227", "at": 1798751234567_u64,
                "bootedAt": 1798751200000_u64,
                "system": {"disk": {"totalBytes": 1000, "freeBytes": 600}, "eventLogWritable": true},
                "clock": {"v": 1, "errorMs": -2300, "measuredAt": 1798751234000_u64},
                "cursor": "private-cursor", "truncated": false,
                "incidents": [{"botId": "private-bot", "threadId": "private-thread"}],
            }},
            "box": {"body": {
                "v": 1, "at": 1798751234568_u64, "box": "bwrap", "reason": null,
                "checks": "4/5", "failed": ["private-check"], "boxed": 2,
                "refused": {"egress": 0, "harness": 0},
                "broker": {"on": true, "unbrokered": ["private-key-name"]},
                "hardening": {"seccomp": "on", "hidepid": true, "denied": 1, "flyApiPrivate": true},
            }},
            "diagnose": {"body": {
                "v": 1, "version": "0.1.227", "at": 1798751234570_u64,
                "bootedAt": 1798751200000_u64, "incomplete": true, "reused": true, "tookMs": 8000,
                "disk": {"detail": {
                    "entries": 500, "tooDeep": 2, "unreadable": 1,
                    "incomplete": true, "stoppedBy": "time", "tookMs": 8000,
                    "buckets": [{"name": "private-bucket", "path": "/private/path"}],
                }, "bots": {"shown": [{"id": "private-bot", "name": "private-name"}]}},
                "memory": {"availableBytes": 2048, "totalBytes": 4096},
                "failures": [{"code": "private-code"}],
            }},
        });
    });
    lab
}

fn health_json(output: Output) -> Value {
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn health_explains_isolation_without_echoing_report_text() {
    let lab = signed_home();
    for (reason, expected) in [
        ("userns-refused", "userns-refused"),
        ("private-off-reason", "unknown"),
    ] {
        lab.provider_change(|p| {
            let report = &mut p["signedReports"]["box"]["body"];
            report["box"] = json!("off");
            report["reason"] = json!(reason);
            report["checks"] = Value::Null;
            report["failed"] = json!([]);
        });
        let report = health_json(lab.cli(&["health"]));
        assert_eq!(report["isolation"]["reason"], expected);
        assert!(report["isolation"]["checks"].is_null());
        assert!(!report.to_string().contains("private-"));
    }

    for (failed, warnings) in [
        (json!(["nested-userns-blocked"]), json!(1)),
        (json!(["private-check"]), json!(0)),
        (json!([]), Value::Null),
        (json!(["hostname-private", "hostname-private"]), Value::Null),
    ] {
        lab.provider_change(|p| {
            let report = &mut p["signedReports"]["box"]["body"];
            report["box"] = json!("bwrap");
            report["reason"] = Value::Null;
            report["checks"] = json!("33/34");
            report["failed"] = failed;
        });
        let report = health_json(lab.cli(&["health"]));
        assert_eq!(report["isolation"]["checks"]["warnings"], warnings);
        assert!(report["isolation"].get("reason").is_none());
        let text = report.to_string();
        assert!(!text.contains("private-") && !text.contains("nested-userns-blocked"));
    }
}

#[test]
fn health_reads_signed_stock_reports_without_writing_or_diagnosing_by_default() {
    let lab = signed_home();
    let calls_path = lab.root.path().join("calls");
    let initial_calls = fs::read(&calls_path).unwrap().len();
    let state_path = lab.operator.join("state.json");
    let state = fs::read(&state_path).unwrap();
    let mtime = fs::metadata(&state_path).unwrap().modified().unwrap();
    let provider = lab.provider();
    let expected = json!({
        "v": 1, "status": "ok",
        "health": {
            "status": "ok", "disk": {"totalBytes": 1000, "freeBytes": 600}, "clock": {"errorMs": -2300},
        },
        "isolation": {
            "status": "ok", "box": "bwrap", "checks": {"passed": 4, "total": 5, "warnings": 0},
            "hardening": {"seccomp": "on", "hidepid": true},
        },
    });
    assert_eq!(health_json(lab.cli(&["health"])), expected);
    assert_eq!(health_json(lab.cli(&["health"])), expected);
    assert_eq!(lab.count("https:/api/cloud/diagnose"), 0);

    let diagnosed = health_json(lab.cli(&["health", "--diagnose"]));
    assert_eq!(diagnosed["status"], "partial");
    assert_eq!(diagnosed["health"], expected["health"]);
    assert_eq!(diagnosed["isolation"], expected["isolation"]);
    assert_eq!(
        diagnosed["diagnose"],
        json!({
            "status": "ok", "incomplete": true, "reused": true, "tookMs": 8000,
            "availableMemoryBytes": 2048, "walk": {"entries": 500, "tooDeep": 2, "unreadable": 1},
        })
    );
    assert_eq!(lab.count("https:/api/cloud/diagnose"), 1);
    assert_eq!(lab.provider(), provider);
    assert_eq!(fs::read(&state_path).unwrap(), state);
    assert_eq!(
        fs::metadata(&state_path).unwrap().modified().unwrap(),
        mtime
    );
    let calls = fs::read_to_string(calls_path).unwrap();
    assert!(calls[initial_calls..].lines().all(|call| matches!(
        call,
        "boat:list"
            | "boat:network"
            | "https:/_omb/status"
            | "https:/api/cloud/health"
            | "https:/api/cloud/box"
            | "https:/api/cloud/diagnose"
    )));
}

#[test]
fn health_rejects_malformed_and_interrupted_reports_without_exposing_them() {
    let lab = signed_home();
    let stock = lab.provider()["signedReports"].clone();
    lab.provider_change(|p| {
        p["signedReports"]["health"]["body"]["v"] = json!(2);
        p["signedReports"]["box"]["body"]["box"] = json!("private-marker");
        p["signedReports"]["diagnose"]["raw"] = json!("private oversized reply".repeat(9000));
    });
    assert_eq!(
        health_json(lab.cli(&["health", "--diagnose"])),
        json!({
            "v": 1, "status": "unavailable", "health": {"status": "invalid_response"},
            "isolation": {"status": "invalid_response"}, "diagnose": {"status": "unavailable"},
        })
    );

    lab.provider_change(|p| {
        p["signedReports"] = stock.clone();
        p["signedReports"]["health"]["interrupted"] = json!(true);
        p["signedReports"]["box"]["status"] = json!(302);
        p["signedReports"]["box"]["raw"] = json!("https://private-redirect.example.test/");
    });
    assert_eq!(
        health_json(lab.cli(&["health"])),
        json!({
            "v": 1, "status": "unavailable", "health": {"status": "unavailable"},
            "isolation": {"status": "invalid_response"},
        })
    );

    lab.provider_change(|p| {
        p["signedReports"] = stock;
        p["signedReports"]["health"]["body"]["clock"] = Value::Null;
        p["signedReports"]["health"]["body"]["system"]["disk"] = Value::Null;
        p["signedReports"]["box"] =
            json!({"status": 503, "body": {"error": "busy", "text": "private"}});
        p["signedReports"]["diagnose"]["body"]["bootedAt"] = json!(1798751200001_u64);
    });
    assert_eq!(
        health_json(lab.cli(&["health", "--diagnose"])),
        json!({
            "v": 1, "status": "partial",
            "health": {"status": "ok", "clock": null, "disk": null},
            "isolation": {"status": "busy"}, "diagnose": {"status": "changed"},
        })
    );

    lab.provider_change(|p| {
        p["signedReports"]["health"] = json!({
            "status": 401, "body": {"error": "stale_request", "clockErrorMs": -31000, "text": "private"},
        });
        p["signedReports"]["box"] = json!({"status": 401, "body": {"error": "private"}});
    });
    assert_eq!(
        health_json(lab.cli(&["health"])),
        json!({
            "v": 1, "status": "unavailable", "health": {"status": "clock_skew", "errorMs": -31000},
            "isolation": {"status": "refused"},
        })
    );

    lab.provider_change(|p| {
        p["signedReports"]["health"] = json!({"status": 500, "body": {"error": "down"}});
        p["signedReports"]["box"] = json!({"status": 500, "body": {"error": "down"}});
        p["signedReports"]["diagnose"] = json!({"status": 503, "body": {"error": "busy"}});
    });
    assert_eq!(
        health_json(lab.cli(&["health", "--diagnose"])),
        json!({
            "v": 1, "status": "busy",
            "health": {"status": "unavailable"},
            "isolation": {"status": "unavailable"},
            "diagnose": {"status": "busy"},
        })
    );
}

#[test]
fn health_skips_an_offline_paused_retired_or_mismatched_runtime() {
    let lab = signed_home();
    let state_path = lab.operator.join("state.json");
    let state = lab.settings();
    let provider = lab.provider();
    let cases = [
        ("offline", "stopped"),
        ("busy", "stopping"),
        ("paused", "worker_paused"),
        ("changed", "worker_replaced"),
        ("changed", "boat_replaced"),
        ("changed", "wrong_origin"),
        ("changed", "fenced_locally"),
        ("paused", "paused_locally"),
        ("unavailable", "pending_activation"),
        ("unavailable", "inbound_exception"),
    ];
    for (status, scenario) in cases {
        let mut p = provider.clone();
        let mut s = state.clone();
        match scenario {
            "stopped" | "stopping" => p["machines"][0]["state"] = json!(scenario),
            "worker_paused" => p["paused"] = json!(true),
            "worker_replaced" => p["boundMachine"] = json!("bx_other"),
            "boat_replaced" => p["machines"][0]["id"] = json!("bx_other"),
            "wrong_origin" => p["machines"][0]["subdomain"] = json!("other"),
            "fenced_locally" => s["machine"]["phase"] = json!("fenced"),
            "paused_locally" => s["maintenance"] = json!({"state": "requesting"}),
            "pending_activation" => s["machine"]["activation"] = json!("pending"),
            "inbound_exception" => p["machines"][0]["inboundAllow"] = json!(["192.0.2.1/32"]),
            _ => unreachable!(),
        }
        lab.set_provider(&p);
        private_json(&state_path, &s);
        assert_eq!(
            health_json(lab.cli(&["health", "--diagnose"])),
            json!({"v": 1, "status": status}),
            "{scenario}"
        );
    }
    for path in ["health", "box", "diagnose"] {
        assert_eq!(lab.count(&format!("https:/api/cloud/{path}")), 0);
    }
    let empty = Lab::uninitialized();
    assert_eq!(
        health_json(empty.cli(&["health"])),
        json!({"v": 1, "status": "unavailable"})
    );
    assert_eq!(fs::read_dir(&empty.operator).unwrap().count(), 0);
}

#[test]
fn health_discards_delayed_reports_if_the_home_is_replaced_or_paused_in_flight() {
    for (kind, status) in [
        ("health", "changed"),
        ("diagnose", "paused"),
        ("box", "unavailable"),
    ] {
        let lab = signed_home();
        lab.provider_change(|p| p["signedReports"][kind]["wait"] = json!(true));
        std::thread::scope(|scope| {
            let check = scope.spawn(|| lab.cli(&["health", "--diagnose"]));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while lab.count(&format!("signed:waiting:{kind}")) == 0 {
                assert!(std::time::Instant::now() < deadline, "report did not start");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                health_json(lab.cli(&["health"])),
                json!({"v": 1, "status": "busy"})
            );
            lab.provider_change(|p| {
                if status == "changed" {
                    p["boundMachine"] = json!("bx_other");
                } else if status == "paused" {
                    p["paused"] = json!(true);
                } else {
                    p["machines"][0]["inboundAllow"] = json!(["192.0.2.1/32"]);
                }
            });
            fs::write(lab.root.path().join("release-report"), []).unwrap();
            assert_eq!(
                health_json(check.join().unwrap()),
                json!({"v": 1, "status": status})
            );
        });
        assert_eq!(lab.count("https:/api/cloud/health"), 1);
        assert_eq!(
            lab.count("https:/api/cloud/box"),
            usize::from(kind != "health")
        );
        assert_eq!(
            lab.count("https:/api/cloud/diagnose"),
            usize::from(kind != "health")
        );
    }

    // A Home restart between health and isolation discards the mixed snapshot.
    let lab = signed_home();
    lab.provider_change(|p| p["signedReports"]["box"]["wait"] = json!(true));
    std::thread::scope(|scope| {
        let check = scope.spawn(|| lab.cli(&["health"]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while lab.count("signed:waiting:box") == 0 {
            assert!(std::time::Instant::now() < deadline, "box did not start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        lab.provider_change(|p| {
            p["signedReports"]["health"]["body"]["bootedAt"] = json!(1798751209999_u64);
        });
        fs::write(lab.root.path().join("release-report"), []).unwrap();
        assert_eq!(
            health_json(check.join().unwrap()),
            json!({"v": 1, "status": "changed"})
        );
    });
}

#[test]
fn confirm_runtime_records_same_machine_switch_replays_and_rolls_back() {
    let lab = Lab::new();
    let next = lab.pause_for_runtime_switch();
    let before = lab.settings();
    let args = lab.confirm_runtime_args(&lab.runtime, &next);
    lab.fails(&args, "live binary or manifest digest");
    lab.stage_runtime(&next);

    // The operator can lose the success reply after the atomic journal update.
    lab.ok(&args);
    let recorded = lab.settings();
    let state_path = lab.operator.join("state.json");
    let recorded_inode = fs::metadata(&state_path).unwrap().ino();
    let mut expected = before.clone();
    expected["machine"]["binaries"]["runtime_sha256"] =
        json!(format!("{:x}", Sha256::digest(fs::read(&next).unwrap())));
    expected["machine"]["runtime_switch"] = recorded["machine"]["runtime_switch"].clone();
    assert_eq!(recorded, expected);
    assert_eq!(lab.count("runtime:confirm-read"), 2);
    lab.ok(&args);
    assert_eq!(lab.count("runtime:confirm-read"), 3);
    assert_eq!(fs::metadata(&state_path).unwrap().ino(), recorded_inode);
    assert_eq!(lab.settings(), recorded);

    let pause = lab.provider();
    lab.provider_change(|p| p["pauseId"] = json!("f".repeat(32)));
    lab.fails(&args, "recorded pause");
    lab.set_provider(&pause);
    assert_eq!(lab.settings(), recorded);

    lab.fails(
        &lab.install_args("install"),
        "trusted binaries changed within an installation",
    );
    lab.ok(&[
        "install",
        "--runtime",
        next.to_str().unwrap(),
        "--vault",
        lab.vault(),
    ]);

    lab.stage_runtime(&lab.runtime);
    lab.fails(&args, "live binary or manifest digest");
    assert_eq!(lab.settings(), recorded);
    let rollback = lab.confirm_runtime_args(&next, &lab.runtime);
    lab.ok(&rollback);
    lab.ok(&rollback);
    lab.ok(&lab.install_args("install"));
    let mut rolled_back = lab.settings();
    assert!(
        rolled_back["machine"]
            .as_object_mut()
            .unwrap()
            .remove("runtime_switch")
            .is_some()
    );
    assert_eq!(rolled_back, before);
    assert_eq!(lab.count("runtime:start:bx_sample1"), 1);
    for event in [
        "boat:resume",
        "boat:stop",
        "boat:scp",
        "worker:activated",
        "network:open",
    ] {
        assert_eq!(lab.count(event), 0);
    }
    assert_eq!(lab.count("https:/_omb/pause"), 1);
}

#[test]
fn confirmed_runtime_and_custom_app_origin_survive_fenced_recovery() {
    let lab = Lab::with_app_origin();
    let next = lab.pause_for_runtime_switch();
    let initial = lab.bindings();
    lab.stage_runtime(&next);
    let confirm = lab.confirm_runtime_args(&lab.runtime, &next);
    lab.ok(&confirm);
    lab.ok(&confirm);
    lab.assert_app_config("bx_sample1", Some(APP_ORIGIN));
    assert_eq!(lab.bindings(), initial);

    lab.ok(&["fence", "--vault", lab.vault()]);
    let recover = [
        "recover",
        "--runtime",
        next.to_str().unwrap(),
        "--vault",
        lab.vault(),
    ];
    lab.ok(&recover);
    lab.ok(&recover);
    lab.assert_app_config("bx_sample2", Some(APP_ORIGIN));
    assert_eq!(lab.count("boat:new"), 2);
    assert!(lab.settings()["machine"].get("runtime_switch").is_none());
    lab.ok(&["start"]);
    lab.issue();
    let replacement = lab.bindings();
    assert_ne!(replacement["BOAT_MACHINE_ID"], initial["BOAT_MACHINE_ID"]);
    for key in ["PUBLIC_ORIGIN", "BOOKMARK_ORIGIN", "OMB_CLOUD_MACHINE_ID"] {
        assert_eq!(replacement[key], initial[key]);
    }
    lab.provider_change(|p| p["workerMachine"] = replacement["BOAT_MACHINE_ID"].clone());
    lab.ok(&["activate", "--vault", lab.vault()]);
}

#[test]
fn confirm_runtime_rejects_unconfirmed_stale_or_conflicting_evidence() {
    let lab = Lab::new();
    let next = lab.pause_for_runtime_switch();
    let before = lab.settings();
    let args = lab.confirm_runtime_args(&lab.runtime, &next);
    let baseline = lab.provider();
    lab.stage_runtime(&next);
    let state_path = lab.operator.join("state.json");
    let state_bytes = fs::read(&state_path).unwrap();

    lab.fails(&args[..7], "--confirm-switch");
    lab.fails(
        &[&args[..], &["--unexpected"]].concat(),
        "unexpected argument",
    );
    lab.fails(
        &lab.confirm_runtime_args(&lab.runtime, &lab.runtime),
        "runtime binaries must differ",
    );
    let wrong_previous = lab.programs.join("wrong-previous");
    fs::write(&wrong_previous, b"#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&wrong_previous, fs::Permissions::from_mode(0o700)).unwrap();
    lab.fails(
        &lab.confirm_runtime_args(&wrong_previous, &next),
        "previous runtime does not match",
    );
    let mut wrong_vault = args;
    wrong_vault[6] = args[4];
    lab.fails(&wrong_vault, "Vault does not match");
    assert_eq!(lab.count("runtime:confirm-read"), 0);

    for (field, bad, error) in [
        ("reportCurrentPauseId", json!(false), "current pause ID"),
        ("paused", json!(false), "recorded pause"),
        ("pauseId", json!("f".repeat(32)), "recorded pause"),
        ("statusBoatMachineId", json!("bx_sample2"), "recorded pause"),
        ("statusGeneration", json!(2), "backup generation"),
        (
            "head",
            json!({"generation":0, "sha256":"0".repeat(64), "bytes":1}),
            "invalid backup receipt",
        ),
        (
            "head",
            json!({"generation":1, "sha256":"1".repeat(64), "bytes":1}),
            "verified pin",
        ),
        ("duplicate", json!(true), "multiple sandboxes"),
    ] {
        let mut provider = baseline.clone();
        provider[field] = bad;
        lab.set_provider(&provider);
        lab.fails(&args, error);
        assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
    }
    for (field, bad, error) in [
        ("state", json!("stopped"), "currently running"),
        ("id", json!("bx_sample2"), "changed the bound sandbox ID"),
        ("access", json!("member"), "unexpected sandbox or owner"),
        ("inboundAllow", json!(["192.0.2.18"]), "inbound isolation"),
    ] {
        let mut provider = baseline.clone();
        provider["machines"][0][field] = bad;
        lab.set_provider(&provider);
        lab.fails(&args, error);
        assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
    }
    lab.set_provider(&baseline);
    for (field, bad, error) in [
        (
            "transfer",
            json!("192.0.2.18"),
            "pending machine operations",
        ),
        ("resume_pending", json!(true), "pending machine operations"),
        ("activation", json!("pending"), "pending machine operations"),
        (
            "renewal",
            json!({"id":"AAAAAAAAAAA", "key":null, "phase":"pending"}),
            "pending machine operations",
        ),
        ("phase", json!("fencing"), "ready Home"),
    ] {
        let mut changed = before.clone();
        changed["machine"][field] = bad;
        if field == "renewal" {
            changed["version"] = json!(2);
        }
        private_json(&state_path, &changed);
        lab.fails(&args, error);
        assert_eq!(lab.settings(), changed);
    }
    private_json(&state_path, &before);
    let archive = lab.operator.join("archives/1.ombv");
    fs::write(archive, "changed encrypted artifact").unwrap();
    lab.fails(&args, "payload does not match");
    assert_eq!(lab.settings(), before);
    assert_eq!(lab.count("runtime:confirm-read"), 0);
}

#[test]
fn confirm_runtime_retries_after_interrupted_or_delayed_readback() {
    let lab = Lab::new();
    let next = lab.pause_for_runtime_switch();
    let before = lab.settings();
    let good = lab.provider();
    let args = lab.confirm_runtime_args(&lab.runtime, &next);
    lab.stage_runtime(&next);
    let live_vault = lab.live_installation().join("bin/omb-vault");
    fs::write(&live_vault, "changed remote Vault").unwrap();
    lab.fails(&args, "live binary or manifest digest");
    fs::copy(&lab.vault, &live_vault).unwrap();

    let manifest = lab.live_installation().join("binaries.sha256");
    let expected_manifest = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("{expected_manifest}\n")).unwrap();
    lab.fails(&args, "live binary or manifest digest");
    fs::write(&manifest, expected_manifest).unwrap();

    for (receipt, error) in [
        (json!({"status":1}), "Boat runtime command failed"),
        (json!({"omit":["signal"]}), "invalid Boat exec receipt"),
        (
            json!({"fields":{"stdoutTruncated":true}}),
            "truncated output",
        ),
        (
            json!({"fields":{"stderrTruncated":true}}),
            "truncated output",
        ),
        (
            json!({"fields":{"stdout":"fixture diagnostic"}}),
            "live binary or manifest digest",
        ),
        (
            json!({"fields":{"stderr":"fixture diagnostic"}}),
            "live binary or manifest digest",
        ),
    ] {
        lab.provider_change(|p| p["execReceipts"] = json!({"sha256sum": receipt}));
        let output = lab.fails(&args, error);
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture diagnostic"));
        assert_eq!(lab.settings(), before);
    }

    lab.set_provider(&good);
    lab.provider_change(|p| p["replacePauseDuringRuntimeRead"] = json!(true));
    lab.fails(&args, "recorded pause");
    assert_eq!(lab.settings(), before);
    lab.set_provider(&good);
    lab.ok(&args);
}

#[test]
fn app_origin_requires_one_exact_https_dns_origin() {
    let lab = Lab::uninitialized();
    for origin in [
        "",
        "http://home.example.com",
        "https://Home.example.com",
        "https://home.example.com/",
        "https://home.example.com/app",
        "https://home.example.com:443",
        "https://home.example.com?key=value",
        "https://home.example.com#app",
        "https://home.example.com.",
        "https://home.example.com\n",
        "https://home.example.com,https://other.example.com",
        "https://user@home.example.com",
        "https://*.example.com",
        "https://127.0.0.1",
        "https://[::1]",
        "https://home",
        "https://home.internal",
        "https://home.invalid",
        "https://home.test",
        "https://home.boat.dev",
        "https://home.workers.dev",
        "https://home..example.com",
        "https://-home.example.com",
        "https://home-.example.com",
        "https://home_alias.example.com",
        "https://%68ome.example.com",
        CONTROL_ORIGIN,
    ] {
        lab.init(Some(json!(origin)), Some("invalid appOrigin"));
    }
    let label = "a".repeat(63);
    lab.init(
        Some(json!(format!("https://{label}a.example.com"))),
        Some("invalid appOrigin"),
    );
    lab.init(
        Some(json!(format!(
            "https://{label}.{label}.{label}.{}",
            "b".repeat(62)
        ))),
        Some("invalid appOrigin"),
    );
    for value in [Value::Null, json!([APP_ORIGIN])] {
        lab.init(Some(value), Some("invalid private JSON record"));
    }
    assert!(!lab.operator.join("state.json").exists());
    assert_eq!(lab.count("boat:new"), 0);
    lab.init(
        Some(json!(format!(
            "https://{label}.{label}.{label}.{}",
            "b".repeat(61)
        ))),
        None,
    );
}

#[test]
fn journaled_app_origin_cannot_be_added_removed_or_replaced_by_init() {
    let legacy = Lab::new();
    let original = legacy.settings();
    assert!(original["settings"].get("appOrigin").is_none());
    legacy.init(None, None);
    legacy.init(Some(json!(APP_ORIGIN)), Some("already belongs"));
    assert_eq!(legacy.settings(), original);
    legacy.start_fixture();
    legacy.assert_app_config("bx_sample1", None);
    let bindings = legacy.bindings();
    assert_eq!(bindings["PUBLIC_ORIGIN"], CONTROL_ORIGIN);
    assert!(bindings.get("BOOKMARK_ORIGIN").is_none());

    let opted_in = Lab::with_app_origin();
    let original = opted_in.settings();
    opted_in.init(Some(json!(APP_ORIGIN)), None);
    opted_in.init(None, Some("already belongs"));
    opted_in.init(
        Some(json!("https://other.example.com")),
        Some("already belongs"),
    );
    assert_eq!(opted_in.settings(), original);
}

#[test]
fn renewal_reconciles_an_external_same_machine_rollback() {
    let lab = Lab::new();
    lab.start_fixture();
    let pin = lab.snapshot(1, None, "before-maintenance");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["pause"]);
    let paused = lab.settings();
    let reconcile = ["pause", "--reconcile"];
    let prepare = ["renew-key", "prepare"];
    let mut receipt = json!({
        "pauseId": paused["maintenance"]["pauseId"],
        "boatMachineId": paused["machine"]["id"],
        "generation": pin["generation"],
        "sha256": pin["sha256"],
    });
    lab.fails(&prepare, "complete Home maintenance");
    lab.fails(&reconcile, "same-machine rollback");
    lab.provider_change(|p| {
        p["paused"] = json!(false);
        p["boundMachine"] = p["workerMachine"].clone();
    });
    lab.fails(&reconcile, "same-machine rollback");
    for (field, invalid) in [
        ("pauseId", json!("0".repeat(32))),
        ("boatMachineId", json!("bx_other")),
        ("generation", json!(2)),
        ("sha256", json!("invalid")),
    ] {
        let valid = std::mem::replace(&mut receipt[field], invalid);
        lab.provider_change(|p| p["statusReceipt"] = receipt.clone());
        lab.fails(&reconcile, "same-machine rollback");
        receipt[field] = valid;
    }
    assert_eq!(lab.settings()["maintenance"], paused["maintenance"]);
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("statusReceipt");
        p["acceptedActivation"] = receipt;
    });
    lab.snapshot(2, Some(&pin), "after-rollback");
    let pause_revision = lab.provider()["pauseRevision"].clone();
    lab.ok(&reconcile);
    lab.ok(&reconcile);
    assert_eq!(lab.provider()["pauseRevision"], pause_revision);
    assert_eq!(lab.count("worker:activated"), 0);
    lab.prepare_renewal();

    lab.ok(&["pause"]);
    lab.fails(&reconcile, "same-machine rollback");
    lab.fails(&prepare, "complete Home maintenance");
}

#[test]
fn renewal_commit_republishes_lost_bindings_from_the_confirmed_journal() {
    let lab = Lab::with_app_origin();
    lab.start_fixture();
    let request = lab.prepare_renewal();
    let (path, key) = lab.issue_candidate(&request);
    lab.ok(&["renew-key", "stage", "--key-file", path.to_str().unwrap()]);
    let bindings_path = lab.operator.join(request["bindingsFile"].as_str().unwrap());
    let saved = read_json(&bindings_path);
    assert_eq!(saved["PUBLIC_ORIGIN"], CONTROL_ORIGIN);
    assert_eq!(saved["BOOKMARK_ORIGIN"], APP_ORIGIN);
    let candidate = key["apiKey"]["id"].as_str().unwrap();
    let commit = ["renew-key", "commit", "--deployed-key-id", candidate];

    fs::remove_file(&bindings_path).unwrap();
    lab.fails(&commit, "open private file");
    assert_eq!(lab.count("key:revoke"), 0);
    lab.ok(&["renew-key", "stage", "--key-file", path.to_str().unwrap()]);
    let mut stale = saved.clone();
    stale.as_object_mut().unwrap().remove("BOOKMARK_ORIGIN");
    private_json(&bindings_path, &stale);
    lab.fails(&commit, "candidate binding file does not match");
    assert_eq!(lab.count("key:revoke"), 0);
    lab.ok(&["renew-key", "stage", "--key-file", path.to_str().unwrap()]);
    lab.provider_change(|p| p["denyKeyRevoke"] = json!(true));
    lab.fails(&commit, "through the Boat owner");
    assert_eq!(lab.settings()["machine"]["renewal"]["phase"], "committed");

    fs::remove_file(&path).unwrap();
    fs::remove_file(&bindings_path).unwrap();
    lab.provider_change(|p| {
        p["denyKeyRevoke"] = json!(false);
        p["keys"][0]["revoked"] = json!(true);
        p["paused"] = json!(true);
    });
    lab.fails(&commit, "same active sandbox");
    assert!(!bindings_path.exists());
    lab.provider_change(|p| p["paused"] = json!(false));
    private_json(&bindings_path, &json!({"BOAT_MACHINE_ID": "bx_other"}));
    lab.fails(&commit, "candidate binding file does not match");
    fs::remove_file(&bindings_path).unwrap();
    lab.ok(&commit);
    lab.ok(&commit);
    assert_eq!(lab.count("key:revoke"), 1);
    assert_eq!(lab.count("key:create"), 2);
    assert_eq!(read_json(&bindings_path), saved);
    assert_eq!(
        fs::metadata(&bindings_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        lab.settings()["machine"]["worker_key"]["key"]["id"],
        candidate
    );
}

#[test]
fn expired_worker_key_renews_on_the_same_home_and_fences_the_promoted_key() {
    let lab = Lab::new();
    lab.start_fixture();
    let old = lab.bindings();
    let old_journal = lab.settings();
    let vm_calls = [
        "boat:new",
        "boat:resume",
        "boat:stop",
        "runtime:start:bx_sample1",
    ];
    let before_renewal = vm_calls.map(|call| lab.count(call));
    assert_eq!(old_journal["version"], 1);
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["keys"][0]["metadata"]["expired"] = json!(true);
    });
    let request = lab.prepare_renewal();
    assert_eq!(request, lab.prepare_renewal());
    assert_eq!(request["sandboxId"], old["BOAT_MACHINE_ID"]);
    assert_eq!(lab.settings()["version"], 2);
    let (path, key) = lab.issue_candidate(&request);
    let stage = ["renew-key", "stage", "--key-file", path.to_str().unwrap()];
    let bindings_path = lab.operator.join(request["bindingsFile"].as_str().unwrap());
    let tx_id = key["apiKey"]["id"].as_str().unwrap();
    let commit = ["renew-key", "commit", "--deployed-key-id", tx_id];

    // Interrupt publication after recording the staged key, then replay unchanged.
    fs::create_dir(&bindings_path).unwrap();
    let failure = lab.cli(&stage);
    assert!(!failure.status.success());
    assert_eq!(lab.settings()["machine"]["renewal"]["key"]["id"], tx_id);
    fs::remove_dir(&bindings_path).unwrap();
    lab.ok(&stage);
    lab.ok(&stage);
    assert_eq!(
        fs::metadata(&bindings_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let new = read_json(&bindings_path);
    let mut expected = old.clone();
    expected["BOAT_API_KEY"] = key["secret"].clone();
    assert_eq!(new, expected);
    assert_eq!(lab.bindings(), old);
    lab.fails(
        &["renew-key", "commit", "--deployed-key-id", "other"],
        "exact staged key ID",
    );
    let mut altered = new.clone();
    altered["BOAT_MACHINE_ID"] = json!("bx_other");
    private_json(&bindings_path, &altered);
    lab.fails(&commit, "candidate binding file does not match");
    lab.ok(&stage);
    lab.provider_change(|p| p["statusBoatMachineId"] = json!("bx_other"));
    lab.fails(&commit, "same active sandbox");
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("statusBoatMachineId");
        p["paused"] = json!(true);
    });
    lab.fails(&commit, "same active sandbox");
    assert_eq!(lab.count("key:revoke"), 0);

    lab.provider_change(|p| {
        p["paused"] = json!(false);
        p["denyKeyRevoke"] = json!(true);
    });
    lab.fails(&commit, "through the Boat owner");
    assert_eq!(lab.settings()["machine"]["renewal"]["phase"], "committed");
    assert_eq!(
        lab.settings()["machine"]["worker_key"],
        old_journal["machine"]["worker_key"]
    );
    lab.fails(
        &["renew-key", "abort", "--current-deployment-confirmed"],
        "deployment was confirmed",
    );
    lab.provider_change(|p| {
        p["denyKeyRevoke"] = json!(false);
        p["lostKeyRevokeReply"] = json!(true);
    });
    lab.ok(&commit);
    lab.ok(&commit);
    assert_eq!(lab.count("key:revoke"), 2);
    let state = lab.settings();
    assert_eq!(state["machine"]["worker_key"]["key"]["id"], tx_id);
    assert_eq!(state["home"], old_journal["home"]);
    assert_eq!(state["machine"]["id"], old_journal["machine"]["id"]);
    assert_eq!(vm_calls.map(|call| lab.count(call)), before_renewal);

    let next = lab.prepare_renewal();
    assert_ne!(next["name"], request["name"]);
    let (path, key) = lab.issue_candidate(&next);
    let next_id = key["apiKey"]["id"].as_str().unwrap();
    lab.ok(&["renew-key", "stage", "--key-file", path.to_str().unwrap()]);
    lab.ok(&["renew-key", "commit", "--deployed-key-id", next_id]);
    assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    assert!(lab.provider()["keys"][2]["revoked"].is_null());

    lab.snapshot(1, None, "after-renewal");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    assert_eq!(lab.provider()["keys"][2]["revoked"], true);
    let retirement = read_json(&lab.operator.join("key-retirement.json"));
    assert_eq!(retirement["keyId"], next_id);
    assert_eq!(retirement["name"], next["name"]);
    lab.ok(&lab.install_args("recover"));
}

#[test]
fn renewal_rejects_mismatched_scope_and_expiry_and_retries_abort() {
    let lab = Lab::new();
    lab.start_fixture();
    let request = lab.prepare_renewal();
    let (path, key) = lab.issue_candidate(&request);
    let stage = ["renew-key", "stage", "--key-file", path.to_str().unwrap()];
    let commit = [
        "renew-key",
        "commit",
        "--deployed-key-id",
        key["apiKey"]["id"].as_str().unwrap(),
    ];

    let mut altered = key.clone();
    altered["apiKey"]["scope"]["sandboxes"] = json!(["bx_other"]);
    private_json(&path, &altered);
    lab.fails(&stage, "requested single-machine scope");
    private_json(&path, &key);
    lab.provider_change(|p| {
        p["keys"][1]["metadata"]["scope"]["actions"][0] = json!("account.admin")
    });
    lab.fails(&stage, "requested single-machine scope");
    for (expires, error) in [
        (Value::Null, "finite expiry"),
        (json!("2099-12-31T23:59:59Z"), "at most 30 days"),
        (json!("2020-01-01T00:00:00Z"), "at most 30 days"),
    ] {
        lab.provider_change(|p| {
            p["keys"][1]["metadata"] = key["apiKey"].clone();
            p["keys"][1]["metadata"]["expiresAt"] = expires.clone();
            p["keys"][1]["metadata"]["scope"]["expiresAt"] = expires;
        });
        lab.fails(&stage, error);
    }
    lab.provider_change(|p| p["keys"][1]["metadata"] = key["apiKey"].clone());
    lab.ok(&stage);
    lab.provider_change(|p| p["keys"][1]["metadata"]["expired"] = json!(true));
    lab.fails(&commit, "does not match the live Boat key record");
    lab.fails(&["renew-key", "abort"], "restore the previous bindings");
    assert_eq!(lab.count("key:revoke"), 0);

    lab.provider_change(|p| p["denyKeyRevoke"] = json!(true));
    lab.fails(
        &["renew-key", "abort", "--current-deployment-confirmed"],
        "through the Boat owner",
    );
    lab.fails(&commit, "finish aborting");
    lab.provider_change(|p| p["denyKeyRevoke"] = json!(false));
    lab.ok(&["renew-key", "abort"]);
    lab.ok(&["renew-key", "abort"]);
    assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    assert!(lab.provider()["keys"][0]["revoked"].is_null());
    assert_ne!(request["name"], lab.prepare_renewal()["name"]);
}

#[test]
fn renewal_requires_the_exact_personal_key_in_the_catalog_free_inventory() {
    let lab = Lab::new();
    lab.start_fixture();
    let initial = lab.settings();
    let record = lab.provider()["keys"][0]["metadata"].clone();
    let prepare = ["renew-key", "prepare"];
    let request = lab.operator.join("renewal-request.json");
    let visibility = "personal owner key visibility";

    lab.provider_change(|p| p["restrictedKeyInventory"] = json!(true));
    lab.fails(&prepare, visibility);
    lab.provider_change(|p| p["restrictedKeyInventory"] = json!(false));

    let mut unrelated = record.clone();
    unrelated["id"] = json!("00000000-0000-4000-8000-000000000099");
    unrelated["name"] = json!("unrelated");
    unrelated["scope"]["sandboxes"] = json!(["bx_other"]);
    lab.provider_change(|p| p["keys"] = json!([{"metadata": unrelated}]));
    lab.fails(&prepare, visibility);
    lab.provider_change(|p| p["keys"] = json!([{"metadata": record}, {"metadata": record}]));
    lab.fails(&prepare, "multiple keys match");
    lab.provider_change(|p| p["keys"] = json!([{"metadata": record}]));

    for (scenario, error) in [
        ("empty-with-catalog", visibility),
        ("team", "contradicts the personal owner context"),
        ("incomplete-page", "incomplete page"),
    ] {
        lab.provider_change(|p| p["keyInventoryScenario"] = json!(scenario));
        lab.fails(&prepare, error);
    }
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("keyInventoryScenario");
    });

    for (field, invalid, error) in [
        ("id", unrelated["id"].clone(), "different Worker key ID"),
        (
            "name",
            unrelated["name"].clone(),
            "requested single-machine scope",
        ),
        (
            "scope",
            unrelated["scope"].clone(),
            "requested single-machine scope",
        ),
        (
            "sandboxId",
            json!("bx_other"),
            "requested single-machine scope",
        ),
        (
            "teamId",
            json!("team_fixture"),
            "contradicts the personal owner context",
        ),
        (
            "keyLastFour",
            json!("aabb"),
            "does not match the live Boat key record",
        ),
    ] {
        let mut bad = record.clone();
        bad[field] = invalid;
        lab.provider_change(|p| p["keys"][0]["metadata"] = bad);
        lab.fails(&prepare, error);
    }

    assert_eq!(lab.settings(), initial);
    assert!(!request.exists());
    assert_eq!(lab.count("key:revoke"), 0);
    lab.provider_change(|p| p["keys"] = json!([{"metadata": record}, {"metadata": unrelated}]));
    lab.prepare_renewal();
    assert!(request.exists());
}

#[test]
fn owner_key_inventory_fixture_emits_only_public_metadata() {
    let lab = Lab::new();
    lab.start_fixture();
    let public = lab.provider()["keys"][0]["metadata"].clone();
    let marker = "synthetic private fixture field";
    let mut extra = public.clone();
    extra["secret"] = json!(marker);
    extra["scope"]["secret"] = json!(marker);
    extra["resources"]["secret"] = json!(marker);
    let expected = json!({"apiKeys": [public]});
    let list = ["api-key", "list", "--json"];

    lab.provider_change(|p| p["keys"][0]["metadata"] = extra);
    let output = lab.owner_boat(&list);
    assert!(output.status.success());
    assert!(serde_json::from_slice::<Value>(&output.stdout).unwrap() == expected);

    lab.provider_change(|p| p["keyInventoryScenario"] = json!({"apiKeys": [public]}));
    let output = lab.owner_boat(&list);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());

    let id = public["id"].as_str().unwrap();
    let output = lab.owner_boat(&["api-key", "revoke", id, "--json"]);
    assert!(output.status.success());
    assert!(serde_json::from_slice::<Value>(&output.stdout).unwrap() == json!({"ok": true}));
}

#[test]
fn staged_abort_requires_owner_visibility_and_rejection_of_the_candidate_secret() {
    let lab = Lab::new();
    lab.start_fixture();
    let request = lab.prepare_renewal();
    let (path, key) = lab.issue_candidate(&request);
    lab.ok(&["renew-key", "stage", "--key-file", path.to_str().unwrap()]);

    lab.provider_change(|p| p["restrictedKeyInventory"] = json!(true));
    lab.fails(
        &["renew-key", "abort", "--current-deployment-confirmed"],
        "personal owner key visibility",
    );
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(
        lab.settings()["machine"]["renewal"]["key"]["id"],
        key["apiKey"]["id"]
    );

    let abort = ["renew-key", "abort"];
    lab.provider_change(|p| {
        p["restrictedKeyInventory"] = json!(false);
        p["keys"][1]["hiddenFromInventory"] = json!(true);
    });
    lab.fails(&abort, "did not reject authentication");
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(lab.settings()["machine"]["renewal"]["phase"], "aborting");

    lab.provider_change(|p| {
        p["keys"][1]["hiddenFromInventory"] = json!(false);
        p["keys"][0]["revoked"] = json!(true);
        p["lostKeyRevokeReply"] = json!(true);
    });
    lab.ok(&abort);
    lab.ok(&abort);
    assert_eq!(lab.count("key:revoke"), 1);
    assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    assert!(lab.settings()["machine"]["renewal"].is_null());
}

#[test]
fn fencing_reconciles_an_unimported_candidate_after_the_owner_loses_the_create_reply() {
    let lab = Lab::new();
    lab.start_fixture();
    let request = lab.prepare_renewal();
    lab.provider_change(|p| p["lostKeyCreateReply"] = json!(true));
    let output = lab.owner_create_key(&request);
    assert!(!output.status.success() && output.stdout.is_empty());
    assert_eq!(lab.prepare_renewal(), request);
    assert_eq!(lab.provider()["keys"].as_array().unwrap().len(), 2);

    let path = lab.operator.join("state.json");
    let original = lab.settings();
    let mut altered = original.clone();
    altered["machine"]["renewal"]["id"] = json!("../invalid");
    private_json(&path, &altered);
    lab.fails(&["status"], "invalid private JSON record");
    private_json(&path, &original);

    lab.snapshot(1, None, "before-fence");
    lab.ok(&["export", "--vault", lab.vault()]);
    let fence = ["fence", "--vault", lab.vault()];
    lab.provider_change(|p| p["restrictedKeyInventory"] = json!(true));
    lab.fails(&fence, "personal owner key visibility");
    assert_eq!(lab.count("key:revoke"), 0);
    lab.provider_change(|p| {
        p["restrictedKeyInventory"] = json!(false);
        p["denyKeyRevoke"] = json!(true);
    });
    lab.fails(&fence, "through the Boat owner");
    assert_eq!(
        read_json(&lab.operator.join("key-retirement.json"))["name"],
        request["name"]
    );
    assert_eq!(lab.count("boat:stop"), 0);
    let candidate = lab.provider()["keys"][1]["metadata"].clone();
    lab.provider_change(|p| {
        p["keys"][1]["metadata"]["id"] = json!("00000000-0000-4000-8000-000000000099");
        p["denyKeyRevoke"] = json!(false);
    });
    lab.fails(&fence, "different Worker key ID");
    assert_eq!(lab.count("key:revoke"), 1);
    lab.provider_change(|p| {
        p["keys"][1]["metadata"] = candidate;
        p["lostKeyRevokeReply"] = json!(true);
    });
    lab.fails(&fence, "candidate retirement was not confirmed");
    assert_eq!(lab.count("boat:stop"), 0);
    assert!(lab.provider()["keys"][0]["revoked"].is_null());
    assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    lab.provider_change(|p| p["lostKeyRevokeReply"] = json!(false));
    lab.ok(&fence);
    assert_eq!(lab.provider()["keys"][0]["revoked"], true);
    assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    lab.provider_change(|p| p["keys"][1]["revoked"] = json!(false));
    lab.fails(&lab.install_args("recover"), "old Worker key reappeared");
    lab.provider_change(|p| p["keys"][1]["revoked"] = json!(true));
    lab.ok(&lab.install_args("recover"));
}

#[test]
fn omitted_unstaged_candidate_requires_an_exact_acknowledgment_after_denial() {
    for action in ["fence", "abort"] {
        let lab = Lab::new();
        lab.start_fixture();
        let request = lab.prepare_renewal();
        lab.provider_change(|p| p["lostKeyCreateReply"] = json!(true));
        assert!(!lab.owner_create_key(&request).status.success());
        let key_id = lab.provider()["keys"][1]["metadata"]["id"].clone();
        lab.snapshot(1, None, "before-retirement");
        lab.ok(&["export", "--vault", lab.vault()]);
        let fence = ["fence", "--vault", lab.vault()];
        let args = if action == "fence" {
            fence.as_slice()
        } else {
            ["renew-key", "abort"].as_slice()
        };
        let recover = lab.install_args("recover");

        if action == "abort" {
            // A pre-upgrade abort can have an exact retirement record without
            // a key secret or an ID stored in the renewal journal itself.
            let mut state = lab.settings();
            state["machine"]["renewal"]["phase"] = json!("aborting");
            private_json(&lab.operator.join("state.json"), &state);
            private_json(
                &lab.operator.join("key-retirement.json"),
                &json!({"keyId": key_id, "name": request["name"], "sandboxId": request["sandboxId"]}),
            );
            lab.provider_change(|p| p["keys"][1]["hiddenFromInventory"] = json!(true));
        }
        lab.provider_change(|p| p["denyRevokeAndHideId"] = key_id.clone());
        for _ in 0..2 {
            lab.fails(args, "candidate retirement was not confirmed");
            assert_eq!(lab.settings()["machine"]["renewal"]["retiring_id"], key_id);
            assert!(lab.settings()["machine"]["renewal"]["revoked_id"].is_null());
        }
        lab.fails(
            &[
                "renew-key",
                "abort",
                "--confirm-create-never-attempted",
                request["name"].as_str().unwrap(),
            ],
            "candidate creation was recorded",
        );
        assert_eq!(lab.settings()["machine"]["renewal"]["retiring_id"], key_id);
        lab.provider_change(|p| {
            p.as_object_mut().unwrap().remove("denyRevokeAndHideId");
            p["ambiguousRevokeId"] = key_id.clone();
        });
        lab.fails(args, "invalid Boat key revocation reply");
        assert!(lab.provider()["keys"][1]["revoked"].is_null());
        assert!(lab.provider()["keys"][0]["revoked"].is_null());
        assert_eq!(lab.count("boat:stop"), 0);
        lab.fails(&recover, "fence the old writer");
        assert_eq!(lab.count("boat:new"), 1);

        lab.provider_change(|p| {
            p.as_object_mut().unwrap().remove("ambiguousRevokeId");
            p["failKeyInventoryAfterRevokeId"] = key_id.clone();
        });
        lab.fails(args, "list scoped keys failed");
        assert_eq!(lab.settings()["machine"]["renewal"]["revoked_id"], key_id);
        assert_eq!(lab.count("key:revoke"), 4);
        lab.provider_change(|p| p["failKeyInventory"] = json!(false));
        lab.ok(args);
        lab.ok(args);
        assert!(lab.settings()["machine"]["renewal"].is_null());
        assert_eq!(lab.provider()["keys"][1]["revoked"], true);
        if action == "fence" {
            assert_eq!(lab.count("key:revoke"), 5);
            assert_eq!(lab.count("boat:stop"), 1);
            lab.ok(&recover);
            lab.ok(&recover);
            assert_eq!(lab.count("boat:new"), 2);
        } else {
            assert_eq!(lab.count("key:revoke"), 4);
            assert_eq!(lab.count("boat:stop"), 0);
        }
    }
}

#[test]
fn omitted_candidate_without_a_known_id_blocks_abort_and_fence() {
    for action in ["abort", "fence"] {
        let lab = Lab::new();
        lab.start_fixture();
        let request = lab.prepare_renewal();
        let name = request["name"].as_str().unwrap();
        lab.provider_change(|p| p["lostKeyCreateReply"] = json!(true));
        assert!(!lab.owner_create_key(&request).status.success());
        lab.provider_change(|p| p["keys"][1]["hiddenFromInventory"] = json!(true));
        lab.snapshot(1, None, "before-retirement");
        lab.ok(&["export", "--vault", lab.vault()]);
        let fence = ["fence", "--vault", lab.vault()];
        let abort = ["renew-key", "abort"];
        let args = if action == "fence" {
            fence.as_slice()
        } else {
            abort.as_slice()
        };
        let recover = lab.install_args("recover");

        for _ in 0..2 {
            lab.fails(args, "candidate creation is unresolved");
            let state = lab.settings();
            assert!(state["machine"]["renewal"]["id"].is_string());
            assert!(state["machine"]["renewal"]["retiring_id"].is_null());
            assert_eq!(state["machine"]["renewal"]["phase"], "pending");
        }
        lab.fails(&recover, "fence the old writer");
        assert_eq!(lab.count("key:revoke"), 0);
        assert_eq!(lab.count("boat:stop"), 0);
        assert_eq!(lab.count("boat:new"), 1);
        assert!(lab.provider()["keys"][1]["revoked"].is_null());

        lab.provider_change(|p| p["keys"][1]["hiddenFromInventory"] = json!(false));
        lab.fails(
            &[
                "renew-key",
                "abort",
                "--confirm-create-never-attempted",
                name,
            ],
            "candidate creation was recorded",
        );
        lab.ok(args);
        assert!(lab.settings()["machine"]["renewal"].is_null());
        assert_eq!(lab.provider()["keys"][1]["revoked"], true);
    }
}

#[test]
fn never_attempted_creation_requires_exact_owner_confirmation() {
    for fencing in [false, true] {
        let lab = Lab::new();
        lab.start_fixture();
        let request = lab.prepare_renewal();
        let name = request["name"].as_str().unwrap();
        lab.snapshot(1, None, "before-retirement");
        lab.ok(&["export", "--vault", lab.vault()]);
        let fence = ["fence", "--vault", lab.vault()];
        if fencing {
            lab.fails(&fence, "candidate creation is unresolved");
        } else {
            lab.fails(&["renew-key", "abort"], "candidate creation is unresolved");
        }
        let confirm = [
            "renew-key",
            "abort",
            "--confirm-create-never-attempted",
            name,
        ];
        lab.fails(
            &[
                "renew-key",
                "abort",
                "--confirm-create-never-attempted",
                "other",
            ],
            "confirm the exact journaled candidate name",
        );
        lab.provider_change(|p| p["restrictedKeyInventory"] = json!(true));
        lab.fails(&confirm, "personal owner key visibility");
        assert!(lab.settings()["machine"]["renewal"]["id"].is_string());
        lab.provider_change(|p| p["restrictedKeyInventory"] = json!(false));
        lab.ok(&confirm);
        assert!(lab.settings()["machine"]["renewal"].is_null());
        lab.fails(&confirm, "no Worker key renewal is pending");
        assert_eq!(lab.count("key:create"), 1);
        assert_eq!(lab.count("key:revoke"), 0);
        assert_eq!(lab.count("boat:stop"), 0);
        if fencing {
            lab.ok(&fence);
            assert_eq!(lab.count("boat:stop"), 1);
        }
    }
}

#[test]
fn legacy_interrupted_fence_requires_exact_owner_readback_and_a_completed_stop() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "retained");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["pause"]);
    let mut legacy = lab.settings();
    let key = lab.provider()["keys"][0]["metadata"].clone();
    let retirement = lab.operator.join("key-retirement.json");
    let saved = json!({
        "keyId": key["id"], "name": key["name"], "sandboxId": legacy["machine"]["id"],
    });
    private_json(&retirement, &saved);
    let fence = ["fence", "--vault", lab.vault()];
    let recover = lab.install_args("recover");
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["keys"][0]["revoked"] = json!(true);
    });
    lab.fails(&fence, "personal owner key visibility");
    assert_eq!(lab.settings()["machine"]["phase"], "ready");

    legacy["machine"]["phase"] = json!("fencing");
    private_json(&lab.operator.join("state.json"), &legacy);
    lab.provider_change(|p| p["machines"][0]["stop"]["status"] = json!("pending"));
    lab.fails(&fence, "personal owner key visibility");
    assert_eq!(lab.count("key:usage"), 0);
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["restrictedKeyInventory"] = json!(true);
    });
    lab.fails(&fence, "read exact key usage failed");
    lab.provider_change(|p| p["restrictedKeyInventory"] = json!(false));

    let mut wrong = saved.clone();
    wrong["sandboxId"] = json!("bx_other");
    private_json(&retirement, &wrong);
    lab.fails(&fence, "does not match the journaled key and sandbox");
    private_json(&retirement, &saved);
    lab.provider_change(|p| p["keys"][0]["metadata"]["scope"]["sandboxes"] = json!(["bx_other"]));
    lab.fails(&fence, "requested single-machine scope");
    lab.provider_change(|p| {
        p["keys"][0]["metadata"] = key.clone();
        p["keys"][0]["hiddenFromInventory"] = json!(true);
        p["keys"][0]["revoked"] = json!(false);
    });
    lab.fails(&fence, "did not reject authentication");
    lab.provider_change(|p| p["keys"][0]["metadata"]["expired"] = json!(true));
    lab.fails(&fence, "did not reject authentication");
    lab.fails(&recover, "fence the old writer");
    assert_eq!(lab.count("boat:new"), 1);
    lab.provider_change(|p| {
        p["keys"][0]["revoked"] = json!(true);
        p["failKeyInventoryAfterUsage"] = json!(true);
    });
    lab.fails(&fence, "list scoped keys failed");
    assert!(lab.settings()["machine"]["fence_keys"].is_null());
    lab.provider_change(|p| {
        p["failKeyInventoryAfterUsage"] = json!(false);
        p["failKeyInventory"] = json!(false);
        p["machines"][0]["state"] = json!("running");
    });
    lab.fails(&fence, "personal owner key visibility");
    assert_eq!(lab.count("boat:stop"), 0);
    lab.provider_change(|p| mark_stopped(&mut p["machines"][0]));

    lab.ok(&fence);
    lab.ok(&fence);
    assert_eq!(lab.settings()["machine"]["phase"], "fenced");
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(lab.count("boat:stop"), 0);
    lab.ok(&recover);
    lab.ok(&recover);
    assert_eq!(lab.count("boat:new"), 2);
}

#[test]
fn legacy_key_retirement_allows_one_retained_stop_after_an_unaccepted_stop() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "retained");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["pause"]);
    let mut legacy = lab.settings();
    legacy["machine"]["phase"] = json!("fencing");
    let key = lab.provider()["keys"][0]["metadata"].clone();
    private_json(&lab.operator.join("state.json"), &legacy);
    private_json(
        &lab.operator.join("key-retirement.json"),
        &json!({"keyId": key["id"], "name": key["name"], "sandboxId": legacy["machine"]["id"]}),
    );
    let fence = ["fence", "--vault", lab.vault()];
    let recover = lab.install_args("recover");
    lab.provider_change(|p| {
        p["keys"][0]["hiddenFromInventory"] = json!(true);
        p["machines"][0]["stop"] = json!({"status": "pending"});
    });
    lab.fails(&fence, "personal owner key visibility");
    lab.provider_change(|p| p["machines"][0]["stop"] = Value::Null);
    lab.fails(&fence, "did not reject authentication");
    lab.provider_change(|p| {
        p["keys"][0]["revoked"] = json!(true);
        p["deleteOnStop"] = json!(true);
    });
    lab.fails(&fence, "retention");
    assert_eq!(lab.count("boat:stop"), 0);
    assert_eq!(lab.count("key:revoke"), 0);

    lab.provider_change(|p| {
        p["deleteOnStop"] = json!(false);
        p["pendingStop"] = json!(true);
        p["hideStopReadback"] = json!(true);
        p["lostStopReply"] = json!(true);
    });
    for _ in 0..2 {
        lab.fails(&fence, "completed Boat snapshot is unconfirmed");
        lab.fails(&recover, "fence the old writer");
    }
    assert_eq!(lab.count("boat:stop"), 1);
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(lab.count("boat:new"), 1);
    lab.provider_change(|p| {
        p["hideStopReadback"] = json!(false);
        p["machines"][0]["stop"]["status"] = json!("completed");
        p["machines"][0]["snapshotAvailable"] = json!(true);
    });
    lab.ok(&fence);
    lab.ok(&fence);
    lab.ok(&recover);
    lab.ok(&recover);
    assert_eq!(lab.count("boat:stop"), 1);
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(lab.count("boat:new"), 2);
}

#[test]
fn fence_stop_retry_requires_a_new_terminal_receipt_after_an_ambiguous_dispatch() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "retained");
    lab.ok(&["export", "--vault", lab.vault()]);
    let fence = ["fence", "--vault", lab.vault()];
    lab.provider_change(|p| {
        p["machines"][0]["stop"] = json!({"status": "failed", "id": "stop_aaaaaaaaaaaaaaaa"});
        p["denyStop"] = json!(true);
    });
    lab.fails(&fence, "completed Boat snapshot is unconfirmed");
    lab.provider_change(|p| p["denyStop"] = json!(false));
    lab.fails(&fence, "completed Boat snapshot is unconfirmed");
    lab.provider_change(|p| {
        p["machines"][0]["stop"] = json!({"status": "pending", "id": "stop_bbbbbbbbbbbbbbbb"});
    });
    lab.fails(&fence, "completed Boat snapshot is unconfirmed");
    assert_eq!(lab.count("boat:stop"), 1);
    assert_eq!(lab.count("key:revoke"), 1);

    lab.provider_change(|p| p["machines"][0]["stop"]["status"] = json!("failed"));
    lab.ok(&fence);
    lab.ok(&fence);
    assert_eq!(lab.count("key:revoke"), 1);
    assert_eq!(lab.count("boat:stop"), 2);
}

#[test]
fn fencing_with_an_empty_readback_requires_independent_retirement_evidence() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "before-fence");
    lab.ok(&["export", "--vault", lab.vault()]);
    let fence = ["fence", "--vault", lab.vault()];
    lab.provider_change(|p| {
        p["keys"][0]["metadata"]["expired"] = json!(true);
        p["denyKeyRevoke"] = json!(true);
        p["hideInventoryAfterDeniedRevoke"] = json!(true);
    });
    lab.fails(&fence, "did not reject authentication");
    lab.fails(&fence, "did not reject authentication");
    assert_eq!(lab.count("key:revoke"), 1);
    assert_eq!(lab.count("boat:stop"), 0);
    assert_eq!(lab.settings()["machine"]["phase"], "fencing");

    lab.provider_change(|p| {
        p["keys"][0]["metadata"]["expired"] = json!(false);
        p["restrictedKeyInventory"] = json!(false);
        p["denyKeyRevoke"] = json!(false);
        p["lostKeyRevokeReply"] = json!(true);
        p["pendingStop"] = json!(true);
    });
    lab.fails(&fence, "stop or completed Boat snapshot is unconfirmed");
    assert_eq!(lab.count("key:revoke"), 2);
    assert_eq!(lab.count("boat:stop"), 1);
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["restrictedKeyInventory"] = json!(true);
        p["keys"][0]["revoked"] = json!(false);
    });
    lab.fails(&fence, "did not reject authentication");
    lab.provider_change(|p| p["keys"][0]["revoked"] = json!(true));
    lab.ok(&fence);
    lab.ok(&fence);
    assert_eq!(lab.count("key:revoke"), 2);
    assert_eq!(lab.count("boat:stop"), 1);
}

#[test]
fn cli_limits_needs_no_api_envelope_but_rejects_explicit_failures() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    for bad in [json!(false), Value::Null, json!("true")] {
        lab.provider_change(|p| p["limits"]["ok"] = bad);
        lab.fails(&install, "Boat limits refused");
    }
    lab.provider_change(|p| {
        p["limits"].as_object_mut().unwrap().remove("ok");
        p["limits"]["nextStartDollars"] = json!(0.03);
    });
    lab.fails(&install, "cannot confirm");
    assert_eq!(lab.count("boat:new"), 0);
    lab.provider_change(|p| p["limits"]["nextStartDollars"] = json!(0));
    lab.ok(&install);
    assert_eq!(lab.count("boat:new"), 1);
}

#[test]
fn refused_limits_and_ambiguous_lookup_never_issue_create() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    lab.provider_change(|p| p["deleteOnStop"] = json!(true));
    lab.fails(&install, "did not confirm disk retention");
    lab.provider_change(|p| p["deleteOnStop"] = json!(false));
    for (path, bad) in [
        ("/nextStartDollars", json!(1)),
        ("/nextStartDollars", Value::Null),
        ("/subscriptionRemainingSeconds", json!(2099)),
        ("/planIncluded/vmHoursRemaining", json!(0.58)),
        ("/planIncluded/vmHoursRemaining", json!(11)),
        ("/planIncluded/periodEnd", json!("unknown")),
        ("/keepGoing", json!({"enabled": true, "mode": "wallet"})),
        ("/keepGoing", json!({"enabled": false, "mode": "invoice"})),
        ("/keepGoing", json!({"mode": "wallet"})),
        (
            "/starts/minute",
            json!({"limit": 5, "used": 3, "remaining": 2}),
        ),
        (
            "/starts/hour",
            json!({"limit": 50, "used": 48, "remaining": 2}),
        ),
        (
            "/starts/day",
            json!({"limit": 100, "used": 98, "remaining": 2}),
        ),
        ("/starts/day/remaining", json!(13)),
        ("/starts/day", Value::Null),
        ("/activeSandboxes", json!(5)),
        ("/machineTypes/0/available", json!(false)),
        ("/wallet/balanceDollars", json!(-1)),
    ] {
        let prior = lab.provider();
        lab.provider_change(|p| *p["limits"].pointer_mut(path).unwrap() = bad);
        lab.fails(&install, "cannot confirm");
        lab.set_provider(&prior);
    }
    for field in ["teamId", "teamRole"] {
        let prior = lab.provider();
        lab.provider_change(|p| p["limits"][field] = json!("organization"));
        lab.fails(&install, "cannot confirm");
        lab.set_provider(&prior);
    }
    lab.provider_change(|p| p["periodSeconds"] = json!(2099));
    lab.fails(&install, "cannot confirm");
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("periodSeconds");
    });
    lab.provider_change(|p| p["quoteDelaySeconds"] = json!(11));
    lab.fails(&install, "quote expired before dispatch");
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("quoteDelaySeconds");
    });
    lab.provider_change(|p| p["failList"] = json!(true));
    lab.fails(&install, "Boat label lookup failed");
    assert_eq!(lab.count("boat:new"), 0);

    lab.provider_change(|p| {
        p["failList"] = json!(false);
        p["noCreate"] = json!(true);
    });
    lab.fails(&install, "outcome is unresolved");
    lab.fails(&install, "outcome is unresolved");
    assert_eq!(lab.count("boat:new"), 1);
    assert_eq!(lab.count("boat:files"), 0);
}

#[test]
fn authoritative_fail_fast_refusals_permit_only_an_explicit_fresh_retry() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    lab.provider_change(|p| {
        p["noCreate"] = json!(true);
        p["createError"] = json!({
            "event": "error", "error": "No machine is ready", "code": "no_ready_machine", "status": 503
        });
    });
    lab.fails(
        &install,
        "Boat refused this start because no machine was ready",
    );
    assert_eq!(lab.count("boat:new"), 1);
    lab.provider_change(|p| p["noCreate"] = json!(false));
    lab.ok(&install);
    assert_eq!(lab.count("boat:new"), 2);

    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["resumeRefused"] = json!(true);
    });
    lab.fails(
        &["start"],
        "Boat refused this resume because no machine was ready",
    );
    assert_eq!(lab.count("boat:resume"), 1);
    lab.provider_change(|p| p["resumeRefused"] = json!(false));
    lab.ok(&["start"]);
    assert_eq!(lab.count("boat:resume"), 2);
}

#[test]
fn malformed_or_conflicting_refusals_do_not_clear_create_intent() {
    for reply in [
        json!({"ok":false,"error":"no_ready_machine","status":500}),
        json!({"event":"error","code":"no_ready_machine"}),
        json!({"event":"error","ok":true,"code":"no_ready_machine","status":503}),
        json!({"ok":false,"error":"no_ready_machine","event":"ready","sandboxId":"bx_sample1"}),
        json!({"ok":false,"error":"network happened after no_ready_machine text"}),
    ] {
        let lab = Lab::new();
        let install = lab.install_args("install");
        lab.provider_change(|p| {
            p["noCreate"] = json!(true);
            p["createError"] = reply;
        });
        lab.fails(&install, "outcome is unresolved");
        lab.provider_change(|p| p["noCreate"] = json!(false));
        lab.fails(&install, "no second create was issued");
        assert_eq!(lab.count("boat:new"), 1);
    }
}

#[test]
fn lost_create_receipt_reuses_only_exact_labels_and_respects_holds() {
    let lab = Lab::new();
    lab.provider_change(|p| {
        p["lostCreateReply"] = json!(true);
        p["duplicate"] = json!(true);
    });
    let install = lab.install_args("install");
    lab.fails(&install, "multiple sandboxes");
    assert_eq!(lab.count("boat:files"), 0);
    lab.provider_change(|p| p["duplicate"] = json!(false));
    lab.ok(&install);
    lab.ok(&install);
    assert_eq!(lab.count("boat:new"), 1);
    assert_eq!(lab.count("runtime:start:bx_sample1"), 0);

    let keep = lab.root.path().join(".local/state/boat-clean");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("keep"), "bx_sample1\n").unwrap();
    lab.fails(&["start"], "sandbox is held");
    assert_eq!(lab.count("runtime:start:bx_sample1"), 0);

    fs::write(keep.join("keep"), "").unwrap();
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        p["resumeUnresolved"] = json!(true);
    });
    lab.provider_change(|p| p["limits"]["nextStartDollars"] = json!(0.03));
    lab.fails(&["start"], "cannot confirm");
    assert_eq!(lab.count("boat:resume"), 0);
    lab.provider_change(|p| p["limits"]["nextStartDollars"] = json!(0));
    lab.fails(&["start"], "not ready");
    lab.fails(&["start"], "resume outcome is unresolved");
    assert_eq!(lab.count("boat:resume"), 1);
    lab.provider_change(|p| p["machines"][0]["state"] = json!("ready"));
    lab.ok(&["start"]);
    assert_eq!(lab.count("runtime:start:bx_sample1"), 1);
}

#[test]
fn boat_only_scp_exception_closes_on_failure_and_preserves_unrelated_entries() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    lab.provider_change(|p| p["denyFilePut"] = json!(true));
    lab.fails(&install, "file upload is blocked");

    let transfer = [
        install.as_slice(),
        &["--transfer-source-ipv4", "192.0.2.24"],
    ]
    .concat();
    lab.provider_change(|p| p["denyScp"] = json!(true));
    lab.fails(&transfer, "SCP failed");
    assert_eq!(lab.provider()["machines"][0]["inboundAllow"], json!([]));
    assert_eq!(lab.count("network:close"), 1);

    lab.provider_change(|p| p["denyClose"] = json!(true));
    lab.fails(&transfer, "closure of the temporary inbound exception");
    assert_eq!(
        lab.provider()["machines"][0]["inboundAllow"],
        json!(["192.0.2.24/32"])
    );
    lab.fails(&["start"], "incomplete");
    lab.provider_change(|p| {
        p["denyClose"] = json!(false);
        p["machines"][0]["inboundAllow"] = json!(["192.0.2.25/32"]);
    });
    lab.fails(&transfer, "contains unrelated entries");
    assert_eq!(lab.count("network:close"), 1);

    lab.provider_change(|p| {
        p["machines"][0]["inboundAllow"] = json!(["192.0.2.24/32"]);
        p["denyScp"] = json!(false);
    });
    lab.ok(&transfer);
    lab.ok(&["start"]);
    assert_eq!(lab.count("boat:new"), 1);
    assert_eq!(lab.count("network:close"), 3);
    assert_eq!(lab.provider()["machines"][0]["inboundAllow"], json!([]));
}

#[test]
fn private_port_needs_a_provider_cookie_and_matching_personal_sandbox() {
    let lab = Lab::new();
    let install = lab.install_args("install");
    lab.provider_change(|p| p["wrongOrigin"] = json!(true));
    lab.fails(&install, "unexpected Boat port origin");
    assert_eq!(lab.count("https:/"), 0);

    lab.provider_change(|p| {
        p["wrongOrigin"] = json!(false);
        p["cookieMissing"] = json!(true);
    });
    lab.fails(&install, "did not set a private port cookie");
    assert_eq!(lab.count("runtime:start:bx_sample1"), 0);
    lab.provider_change(|p| {
        p["cookieMissing"] = json!(false);
        p["machines"][0].as_object_mut().unwrap().remove("team");
    });
    lab.fails(&install, "unexpected sandbox or owner");
    lab.provider_change(|p| p["machines"][0]["team"] = Value::Null);
    lab.ok(&install);
    lab.provider_change(|p| p["healthFailures"] = json!(2));
    lab.ok(&["start"]);
    assert_eq!(lab.count("boat:new"), 1);
    assert_eq!(lab.count("runtime:start:bx_sample1"), 1);
    assert_eq!(lab.count("https:/api/health"), 3);
}

#[test]
fn scoped_key_import_requires_owner_readback_and_live_single_machine_access() {
    let lab = Lab::new();
    lab.ok(&lab.install_args("install"));
    lab.ok(&["start"]);
    lab.fails(&["bindings"], "require approved");
    lab.ok(&["bindings", "--approved-private-deployment"]);
    let request = read_json(&lab.operator.join("key-request.json"));
    lab.provider_change(|p| p["denyKeyCreate"] = json!(true));
    lab.fails(
        &["bindings", "--approved-private-deployment", "--issue-key"],
        "requires a Boat owner sign-in",
    );

    let mut scoped = json!({
        "apiKey": {
            "name": request["name"], "id": "12345678-9abc-4def-8123-456789abcdef", "keyPrefix": "boat_live",
            "keyLastFour": "0001", "credentialLane": "scoped-v1", "teamId": null, "sandboxId": null, "scope": {
                "restriction": "limited", "sandboxes": [request["sandboxId"]],
                "environments": [],
                "actions": request["actions"].as_str().unwrap().split(',').collect::<Vec<_>>(),
            },
        },
        "secret": "boat_live_synthetic_key_0001",
    });
    let file = lab.root.path().join("owner-key.json");
    private_json(&file, &scoped);
    let args = [
        "bindings",
        "--approved-private-deployment",
        "--key-file",
        file.to_str().unwrap(),
    ];
    lab.fails(&args, "did not list");
    lab.provider_change(|p| p["keys"] = json!([{"metadata": scoped["apiKey"]}]));
    scoped["apiKey"]["id"] = json!("12345678-9ABC-4DEF-8123-456789ABCDEF");
    private_json(&file, &scoped);
    lab.fails(&args, "single-machine scope");
    scoped["apiKey"]["id"] = lab.provider()["keys"][0]["metadata"]["id"].clone();
    scoped["apiKey"]["scope"]["environments"] = json!(["unrelated"]);
    private_json(&file, &scoped);
    lab.fails(&args, "single-machine scope");
    scoped["apiKey"] = lab.provider()["keys"][0]["metadata"].clone();
    private_json(&file, &scoped);
    lab.provider_change(|p| p["broadImportedSecret"] = json!(true));
    lab.fails(&args, "account-level key records");
    lab.provider_change(|p| p["broadImportedSecret"] = json!(false));
    let result = lab.ok(&args);
    assert!(!String::from_utf8_lossy(&result.stdout).contains("boat_live"));
    assert_eq!(lab.bindings()["BOAT_MACHINE_ID"], request["sandboxId"]);
}

#[test]
fn export_checks_ciphertext_and_never_replaces_a_newer_pin() {
    let lab = Lab::new();
    lab.start_fixture();
    let export = ["export", "--vault", lab.vault()];
    let first = lab.snapshot(1, None, "one");
    lab.ok(&export);
    let second = lab.snapshot(2, Some(&first), "two");
    fs::write(lab.root.path().join("worker-2"), "truncated").unwrap();
    lab.fails(&export, "does not match the independent pin");
    assert_eq!(read_json(&lab.operator.join("head.json")), first);

    lab.snapshot(2, Some(&first), "two");
    lab.ok(&export);
    lab.ok(&export);
    lab.provider_change(|p| p["head"] = first.clone());
    lab.fails(&export, "regressed");
    assert_eq!(read_json(&lab.operator.join("head.json")), second);
    assert_eq!(read_json(&lab.operator.join("pins/1.json")), first);
}

#[test]
fn replacement_is_fenced_restored_and_activated_against_deployed_identity() {
    let lab = Lab::with_app_origin();
    lab.provider_change(|p| p["legacyKeyIds"] = json!(true));
    lab.start_fixture();
    let first_bindings = lab.bindings();
    lab.assert_app_config("bx_sample1", Some(APP_ORIGIN));
    assert_eq!(first_bindings["PUBLIC_ORIGIN"], CONTROL_ORIGIN);
    assert_eq!(first_bindings["BOOKMARK_ORIGIN"], APP_ORIGIN);
    let first_pin = lab.snapshot(1, None, "captured-one");
    let export = ["export", "--vault", lab.vault()];
    lab.ok(&export);
    let recover = lab.install_args("recover");
    let fence = ["fence", "--vault", lab.vault()];
    lab.fails(&recover, "fence the old writer");
    lab.provider_change(|p| p["draining"] = json!(true));
    lab.fails(&fence, "HTTP 409");
    let second_pin = lab.snapshot(2, Some(&first_pin), "last-accepted-write");
    lab.provider_change(|p| p["draining"] = json!(false));
    lab.fails(&fence, "final head");
    assert_eq!(lab.count("key:revoke"), 0);
    lab.ok(&export);

    lab.provider_change(|p| p["denyKeyRevoke"] = json!(true));
    lab.fails(&fence, "through the Boat owner");
    assert_eq!(lab.count("boat:stop"), 0);
    lab.fails(&recover, "fence the old writer");
    lab.provider_change(|p| p["keys"][0]["revoked"] = json!(true));
    lab.ok(&fence);
    lab.ok(&fence);
    assert_eq!(lab.provider()["machines"][0]["state"], "stopped");
    assert_eq!(lab.count("boat:stop"), 1);
    let fenced = lab.settings();
    let conflicting = [
        recover.as_slice(),
        &["--app-origin", "https://other.example.com"],
    ]
    .concat();
    lab.fails(&conflicting, "does not match the journaled appOrigin");
    assert_eq!(lab.settings(), fenced);
    assert_eq!(lab.count("boat:new"), 1);

    lab.provider_change(|p| p["failRestore"] = json!(true));
    lab.fails(&recover, "restore did not publish");
    lab.fails(&["start"], "incomplete");
    lab.provider_change(|p| {
        p["failRestore"] = json!(false);
        p["denyFilePut"] = json!(true);
        p["failPublish"] = json!(true);
    });
    let transfer = [
        recover.as_slice(),
        &["--transfer-source-ipv4", "192.0.2.24"],
    ]
    .concat();
    lab.fails(&transfer, "publication is unresolved");
    lab.fails(&["start"], "incomplete");
    lab.provider_change(|p| {
        p["failPublish"] = json!(false);
        p["lostPublishReply"] = json!(true);
    });
    lab.ok(&transfer);
    lab.ok(&recover);
    assert_eq!(lab.count("vault:restore:bx_sample2"), 2);
    assert_eq!(lab.count("vault:publish:bx_sample2"), 1);
    assert_eq!(lab.count("boat:new"), 2);
    assert_eq!(lab.count("runtime:start:bx_sample2"), 0);
    let replacement = lab.root.path().join("bx_sample2/omb");
    lab.assert_app_config("bx_sample2", Some(APP_ORIGIN));
    assert_eq!(
        fs::read_to_string(replacement.join("data/marker")).unwrap(),
        "last-accepted-write"
    );
    assert_eq!(read_json(&lab.operator.join("head.json")), second_pin);
    for generation in 1..=2 {
        let path = replacement.join(format!("runtime-state/chain/{generation}.ombv"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::read(path).unwrap(),
            fs::read(lab.root.path().join(format!("worker-{generation}"))).unwrap(),
        );
    }

    lab.ok(&["start"]);
    lab.ok(&["bindings", "--approved-private-deployment", "--issue-key"]);
    let second_bindings = lab.bindings();
    assert_eq!(second_bindings["BOAT_PORT_AUTH"], "synthetic-cookie:gen17");
    for field in ["BOAT_MACHINE_ID", "BOAT_API_KEY", "RUNTIME_TOKEN"] {
        assert_ne!(first_bindings[field], second_bindings[field]);
    }
    for field in [
        "OMB_CLOUD_MACHINE_ID",
        "OMB_CLOUD_BOOTSTRAP_SECRET",
        "OWNER_KEY",
        "EXPORT_KEY",
        "PUBLIC_ORIGIN",
        "BOOKMARK_ORIGIN",
    ] {
        assert_eq!(first_bindings[field], second_bindings[field]);
    }
    let activate = ["activate", "--vault", lab.vault()];
    lab.fails(&activate, "HTTP 409");
    assert_eq!(lab.provider()["paused"], true);
    lab.provider_change(|p| p["workerMachine"] = second_bindings["BOAT_MACHINE_ID"].clone());
    lab.ok(&activate);
    assert_eq!(lab.provider()["paused"], false);

    let maintenance_pin = lab.snapshot(3, Some(&second_pin), "on-replacement");
    lab.ok(&export);
    lab.ok(&["pause", "--refresh"]);
    let pause = lab.settings()["maintenance"]["pauseId"].clone();
    lab.provider_change(|p| {
        p["paused"] = json!(false);
        p["acceptedActivation"] = json!({
            "pauseId": pause,
            "boatMachineId": second_bindings["BOAT_MACHINE_ID"],
            "generation": maintenance_pin["generation"],
            "sha256": maintenance_pin["sha256"],
        });
    });
    lab.ok(&["pause", "--reconcile"]);
    assert_eq!(
        lab.prepare_renewal()["sandboxId"],
        second_bindings["BOAT_MACHINE_ID"]
    );
}

#[test]
fn fenced_recovery_records_app_origin_before_install_and_reuses_it_on_retry() {
    let lab = Lab::new();
    lab.start_fixture();
    let original = lab.settings();
    let recover = lab.install_args("recover");
    let opt_in = [recover.as_slice(), &["--app-origin", APP_ORIGIN]].concat();
    lab.fails(&opt_in, "fence the old writer");
    assert_eq!(lab.settings(), original);

    let pin = lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    let fenced = lab.settings();
    let invalid = [
        recover.as_slice(),
        &["--app-origin", "https://invalid.test"],
    ]
    .concat();
    lab.fails(&invalid, "invalid appOrigin");
    lab.provider_change(|p| p["hideStopReadback"] = json!(true));
    lab.fails(&opt_in, "old writer fence is unconfirmed");
    lab.provider_change(|p| p["hideStopReadback"] = json!(false));
    let archive = lab.operator.join("archives/1.ombv");
    let ciphertext = fs::read(&archive).unwrap();
    fs::write(&archive, b"corrupted synthetic archive").unwrap();
    lab.fails(
        &opt_in,
        "encrypted head payload does not match the independent pin",
    );
    fs::write(&archive, ciphertext).unwrap();
    assert_eq!(lab.settings(), fenced);
    assert_eq!(lab.count("boat:new"), 1);

    lab.provider_change(|p| p["limits"]["canStart"] = json!(false));
    lab.fails(&opt_in, "cannot confirm a zero-dollar personal start");
    let planned = lab.settings();
    assert_ne!(
        planned["machine"]["incarnation"],
        fenced["machine"]["incarnation"]
    );
    assert_eq!(planned["machine"]["phase"], "planned");
    assert_eq!(planned["machine"]["restore"], pin);
    let mut expected = fenced["settings"].clone();
    expected["appOrigin"] = json!(APP_ORIGIN);
    assert_eq!(planned["settings"], expected);
    for field in ["home", "maintenance", "fenced"] {
        assert_eq!(planned[field], fenced[field]);
    }
    assert_eq!(lab.count("boat:new"), 1);

    let conflict = [
        recover.as_slice(),
        &["--app-origin", "https://other.example.com"],
    ]
    .concat();
    lab.fails(&conflict, "does not match the journaled appOrigin");
    assert_eq!(lab.settings(), planned);
    lab.provider_change(|p| {
        p["limits"]["canStart"] = json!(true);
        p["failRestore"] = json!(true);
    });
    lab.fails(&opt_in, "restore did not publish");
    lab.provider_change(|p| p["failRestore"] = json!(false));
    lab.ok(&recover);
    lab.ok(&opt_in);
    lab.assert_app_config("bx_sample2", Some(APP_ORIGIN));
    assert_eq!(
        lab.settings()["machine"]["incarnation"],
        planned["machine"]["incarnation"]
    );
    assert_eq!(lab.count("boat:new"), 2);
    lab.ok(&["start"]);
    lab.ok(&["bindings", "--approved-private-deployment", "--issue-key"]);
    let bindings = lab.bindings();
    assert_eq!(bindings["PUBLIC_ORIGIN"], CONTROL_ORIGIN);
    assert_eq!(bindings["BOOKMARK_ORIGIN"], APP_ORIGIN);
    lab.provider_change(|p| p["workerMachine"] = bindings["BOAT_MACHINE_ID"].clone());
    lab.ok(&["activate", "--vault", lab.vault()]);
}

#[test]
fn pending_conflicting_and_snapshotless_stops_never_authorize_replacement() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    let fence = ["fence", "--vault", lab.vault()];
    lab.provider_change(|p| p["pendingStop"] = json!(true));
    lab.fails(&fence, "completed Boat snapshot is unconfirmed");

    for (field, bad) in [
        ("snapshotAvailable", json!(false)),
        ("stop", json!({"status":"pending"})),
        ("stop", json!({"status":"failing"})),
        ("stop", json!({"status":"unknown"})),
        ("stop", json!({"status":"completed","forced":true})),
        ("stop", Value::Null),
        ("stoppedAt", Value::Null),
        ("archiveAfter", json!("2026-03-01T04:40:00Z")),
        ("dataExpiredAt", json!("2026-03-01T04:40:00Z")),
    ] {
        lab.provider_change(|p| {
            let machine = &mut p["machines"][0];
            mark_stopped(machine);
            machine["dataExpiredAt"] = Value::Null;
            machine[field] = bad;
        });
        lab.fails(&fence, "completed Boat snapshot is unconfirmed");
        lab.fails(&lab.install_args("recover"), "fence the old writer");
        assert_eq!(lab.count("boat:new"), 1);
    }

    lab.provider_change(|p| {
        let machine = &mut p["machines"][0];
        mark_stopped(machine);
        machine["dataExpiredAt"] = Value::Null;
    });
    lab.ok(&fence);
    let recover = lab.install_args("recover");
    lab.provider_change(|p| p["limits"]["canStart"] = json!(false));
    lab.fails(&recover, "cannot confirm a zero-dollar personal start");
    let planned = lab.settings();
    let late = [recover.as_slice(), &["--app-origin", APP_ORIGIN]].concat();
    lab.fails(&late, "select --app-origin before a replacement is planned");
    assert_eq!(lab.settings(), planned);
    assert_eq!(lab.count("boat:new"), 1);
    lab.provider_change(|p| p["limits"]["canStart"] = json!(true));
    lab.ok(&recover);
    lab.ok(&recover);
    lab.assert_app_config("bx_sample2", None);
    assert!(lab.settings()["settings"].get("appOrigin").is_none());
    assert_eq!(lab.count("boat:new"), 2);
    assert_eq!(lab.count("boat:stop"), 1);
}

#[test]
fn recovery_requires_a_complete_successful_exec_receipt_and_matching_vault_digest() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    let recover = lab.install_args("recover");
    let runtime = lab.root.path().join("bx_sample2/omb");
    let staged_vault = runtime.join("restore-stage/omb-vault");
    let trusted_vault = fs::read(&lab.vault).unwrap();
    let raw_digest = format!(
        "{:x}  /home/user/omb/restore-stage/omb-vault",
        Sha256::digest(&trusted_vault)
    );
    lab.provider_change(|p| p["corruptStagedVault"] = json!(true));
    lab.fails(&recover, "root-owned Vault executable does not match");
    assert_ne!(fs::read(&staged_vault).unwrap(), trusted_vault);
    lab.provider_change(|p| p["corruptStagedVault"] = json!(false));

    let invalid = "invalid Boat exec receipt";
    let failed = "Boat exec receipt did not confirm command success";
    let truncated = "Boat exec receipt shows truncated output";
    for (reply, message) in [
        (json!({"raw": "{fixture diagnostic"}), invalid),
        (json!({"raw": raw_digest}), invalid),
        (json!({"omit": ["success"]}), invalid),
        (json!({"omit": ["signal"]}), invalid),
        (
            json!({"fields": {"stdout": ["fixture diagnostic"]}}),
            invalid,
        ),
        (json!({"fields": {"exitCode": null}}), invalid),
        (json!({"fields": {"success": false}}), failed),
        (json!({"fields": {"exitCode": 7}}), failed),
        (json!({"fields": {"timedOut": true}}), failed),
        (json!({"fields": {"launcherFailed": true}}), failed),
        (json!({"fields": {"oomKilled": true}}), failed),
        (json!({"fields": {"signal": "SIGTERM"}}), failed),
        (json!({"fields": {"stdoutTruncated": true}}), truncated),
        (json!({"fields": {"stderrTruncated": true}}), truncated),
        (
            json!({"fields": {"stdout": "a".repeat(1025)}}),
            "Boat command reply exceeded its receipt limit",
        ),
        (json!({"status": 1}), "Boat runtime command failed"),
    ] {
        lab.provider_change(|p| p["execReceipts"] = json!({"sudo sha256sum": reply}));
        let output = lab.fails(&recover, message);
        assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture diagnostic"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture diagnostic"));
        assert_eq!(fs::read(&staged_vault).unwrap(), trusted_vault);
        assert!(lab.settings()["machine"]["restore_parent"].is_null());
        assert!(!runtime.join("data").exists());
    }
    assert_eq!(lab.count("vault:restore:bx_sample2"), 0);
    assert_eq!(lab.count("vault:publish:bx_sample2"), 0);
    lab.fails(&["start"], "incomplete");

    lab.provider_change(|p| {
        p["execReceipts"] = json!({
            "sudo sha256sum": {"fields": {"stderr": "a".repeat(1025)}}
        });
    });
    lab.ok(&recover);
    assert_eq!(lab.count("boat:new"), 2);
    assert_eq!(lab.count("vault:restore:bx_sample2"), 1);
    assert_eq!(lab.count("vault:publish:bx_sample2"), 1);
}

#[test]
fn runtime_start_requires_a_successful_exec_receipt_and_accepts_output() {
    let lab = Lab::new();
    lab.ok(&lab.install_args("install"));
    lab.provider_change(|p| {
        p["execReceipts"] = json!({"omb-runtime": {"fields": {"success": false}}});
    });
    let output = lab.fails(
        &["start"],
        "Boat exec receipt did not confirm command success",
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("fixture runtime startup diagnostic")
    );
    assert_eq!(lab.settings()["machine"]["phase"], "installed");
    assert_eq!(lab.count("https:/api/health"), 0);

    lab.provider_change(|p| p["execReceipts"] = json!({}));
    let output = lab.ok(&["start"]);
    assert_eq!(output.stdout, b"Private Home readiness verified.\n");
    assert!(output.stderr.is_empty());
    assert_eq!(lab.settings()["machine"]["phase"], "ready");
    assert_eq!(lab.count("https:/api/health"), 1);
}

#[test]
fn lost_restore_reply_reconciles_the_verified_stage_before_publication() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    let recover = lab.install_args("recover");
    lab.provider_change(|p| p["lostRestoreReply"] = json!(true));
    lab.fails(
        &recover,
        "could not reconcile the root-owned restore staging path",
    );
    let runtime = lab.root.path().join("bx_sample2/omb");
    assert!(!runtime.join("data").exists());
    lab.fails(&["start"], "incomplete");
    lab.provider_change(|p| {
        p["lostRestoreReply"] = json!(false);
        p["hideRestoredTree"] = json!(false);
    });

    let stage = runtime.join("restore-stage");
    let original = runtime.join("original-stage");
    fs::rename(&stage, &original).unwrap();
    fs::create_dir(&stage).unwrap();
    lab.fails(
        &recover,
        "staging directory changed since the pinned restore intent",
    );
    assert_eq!(lab.count("vault:restore:bx_sample2"), 1);
    assert_eq!(lab.count("vault:publish:bx_sample2"), 0);
    fs::rename(&stage, runtime.join("different-stage")).unwrap();
    fs::rename(&original, &stage).unwrap();

    lab.provider_change(|p| p["failPublish"] = json!(true));
    lab.fails(&recover, "restore publication is unresolved");
    let data = stage.join("data");
    let verified = stage.join("verified-data");
    fs::rename(&data, &verified).unwrap();
    fs::create_dir(&data).unwrap();
    lab.fails(
        &recover,
        "staged data identity differs from the verified restore",
    );
    assert!(!runtime.join("data").exists());
    assert_eq!(lab.count("vault:publish:bx_sample2"), 0);
    fs::rename(&data, stage.join("different-data")).unwrap();
    fs::rename(&verified, &data).unwrap();
    lab.provider_change(|p| p["failPublish"] = json!(false));

    lab.ok(&recover);
    lab.ok(&recover);
    assert_eq!(lab.count("vault:restore:bx_sample2"), 1);
    assert_eq!(lab.count("vault:publish:bx_sample2"), 1);
    assert_eq!(
        fs::read_to_string(runtime.join("data/marker")).unwrap(),
        "synthetic-write"
    );
}

#[test]
fn lost_activation_reply_reconciles_the_receipt_after_worker_progress() {
    let lab = Lab::new();
    lab.start_fixture();
    let first = lab.snapshot(1, None, "synthetic-write");
    let export = ["export", "--vault", lab.vault()];
    lab.ok(&export);
    lab.ok(&["fence", "--vault", lab.vault()]);
    lab.ok(&lab.install_args("recover"));
    lab.ok(&["start"]);
    lab.issue();

    let activate = ["activate", "--vault", lab.vault()];
    lab.provider_change(|p| p["lostActivationReply"] = json!(true));
    lab.fails(&activate, "private HTTPS request failed");
    lab.provider_change(|p| {
        p["lostActivationReply"] = json!(false);
        mark_stopped(&mut p["machines"][1]);
    });
    lab.snapshot(2, Some(&first), "worker-advanced");
    lab.ok(&export);
    assert_eq!(lab.settings()["machine"]["activation"], "pending");

    let committed = lab.provider();
    let receipt = &committed["acceptedActivation"];
    for (field, wrong) in [
        ("boatMachineId", json!("bx_other")),
        ("pauseId", json!("f0000000000000000000000000000001")),
        ("generation", json!(2)),
        ("sha256", json!("a".repeat(64))),
    ] {
        let mut mismatched = receipt.clone();
        mismatched[field] = wrong;
        lab.provider_change(|p| p["statusReceipt"] = mismatched);
        lab.fails(&activate, "status did not confirm the saved activation");
        assert_eq!(lab.settings()["machine"]["activation"], "pending");
        lab.set_provider(&committed);
    }
    for (field, wrong) in [
        ("omitStatusReceipt", json!(true)),
        ("statusReceipt", Value::Null),
        ("statusGeneration", json!(0)),
        ("omitStatusBoatMachineId", json!(true)),
        ("statusBoatMachineId", Value::Null),
        ("statusBoatMachineId", json!("bx_other")),
    ] {
        lab.provider_change(|p| p[field] = wrong);
        lab.fails(&activate, "status did not confirm the saved activation");
        assert_eq!(lab.settings()["machine"]["activation"], "pending");
        lab.set_provider(&committed);
    }

    lab.ok(&activate);
    lab.ok(&activate);
    assert_eq!(lab.settings()["machine"]["activation"], "confirmed");
    assert_eq!(lab.count("https:/_omb/activate"), 1);
    assert_eq!(lab.count("worker:activated"), 1);
}

#[test]
fn pending_activation_can_retry_while_the_original_pause_is_current() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    lab.ok(&lab.install_args("recover"));
    lab.ok(&["start"]);
    lab.issue();

    let activate = ["activate", "--vault", lab.vault()];
    lab.provider_change(|p| p["dropActivationRequest"] = json!(true));
    lab.fails(&activate, "private HTTPS request failed");
    assert_eq!(lab.provider()["paused"], true);
    assert_eq!(lab.settings()["machine"]["activation"], "pending");

    lab.provider_change(|p| p["dropActivationRequest"] = json!(false));
    lab.ok(&activate);
    assert_eq!(lab.settings()["machine"]["activation"], "confirmed");
    assert_eq!(lab.count("https:/_omb/activate"), 2);
    assert_eq!(lab.count("https:/_omb/pause"), 1);
    assert_eq!(lab.count("worker:activated"), 1);
}

#[test]
fn delayed_activation_cannot_clear_a_newer_pause() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);
    lab.ok(&lab.install_args("recover"));
    lab.ok(&["start"]);
    lab.issue();

    let activate = ["activate", "--vault", lab.vault()];
    lab.provider_change(|p| {
        p["allowMissingPauseId"] = json!(true);
        p["lostActivationReply"] = json!(true);
    });
    lab.fails(&activate, "private HTTPS request failed");
    let recorded = lab.settings();
    let mut conflicting = recorded.clone();
    conflicting["machine"]["activation_request"]["pauseId"] =
        json!("f0000000000000000000000000000001");
    private_json(&lab.operator.join("state.json"), &conflicting);
    lab.fails(&activate, "does not match the recorded pause");
    assert_eq!(lab.count("https:/_omb/activate"), 1);
    private_json(&lab.operator.join("state.json"), &recorded);

    lab.provider_change(|p| {
        p["paused"] = json!(true);
        p["pauseRevision"] = json!(2);
        p["pauseId"] = json!("00000000000000000000000000000002");
        p["statusReceipt"] = p["acceptedActivation"].clone();
        p["lostActivationReply"] = json!(false);
    });
    lab.fails(&activate, "HTTP 503");
    assert_eq!(lab.provider()["paused"], true);
    assert_eq!(lab.settings()["machine"]["activation"], "pending");
    assert_eq!(lab.count("worker:activated"), 1);
    lab.fails(&["pause"], "activation is unresolved");
    assert_eq!(lab.count("https:/_omb/pause"), 1);

    lab.ok(&["pause", "--refresh"]);
    lab.ok(&activate);
    assert_eq!(lab.provider()["paused"], false);
    assert_eq!(
        lab.provider()["acceptedActivation"]["pauseId"],
        lab.provider()["pauseId"]
    );
    assert_eq!(lab.count("worker:activated"), 2);
    lab.provider_change(|p| {
        p["paused"] = json!(true);
        p["pauseRevision"] = json!(4);
        p["pauseId"] = json!("00000000000000000000000000000004");
    });
    lab.fails(&activate, "status did not confirm the saved activation");
    assert_eq!(lab.provider()["paused"], true);
    assert_eq!(lab.count("https:/_omb/activate"), 3);
    assert_eq!(lab.count("worker:activated"), 2);
}

#[test]
fn interrupted_pause_receipt_is_reacquired_before_fencing_and_reused_on_retry() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.provider_change(|p| p["lostPauseReply"] = json!(true));
    lab.fails(&["pause"], "private HTTPS request failed");

    lab.provider_change(|p| {
        p["lostPauseReply"] = json!(false);
        p["invalidPauseId"] = json!(true);
    });
    lab.fails(&["pause"], "invalid Worker pause ID");
    lab.provider_change(|p| p["invalidPauseId"] = json!(false));
    lab.ok(&["pause"]);
    lab.ok(&["pause"]);
    let pause = lab.provider()["pauseId"].clone();
    assert_eq!(lab.count("https:/_omb/pause"), 3);

    lab.ok(&["fence", "--vault", lab.vault()]);
    lab.ok(&lab.install_args("recover"));
    lab.ok(&["start"]);
    lab.issue();
    lab.ok(&["activate", "--vault", lab.vault()]);
    lab.fails(&["pause"], "already confirmed activation");
    assert_eq!(lab.count("https:/_omb/pause"), 3);
    assert_eq!(lab.provider()["acceptedActivation"]["pauseId"], pause);
}

#[test]
fn lost_pause_reply_does_not_repause_an_active_worker() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.provider_change(|p| p["lostPauseReply"] = json!(true));
    lab.fails(&["pause"], "private HTTPS request failed");

    lab.provider_change(|p| {
        p["lostPauseReply"] = json!(false);
        p["paused"] = json!(false);
    });
    lab.fails(
        &["pause"],
        "pause outcome is unresolved while the Worker is active",
    );
    lab.fails(
        &["fence", "--vault", lab.vault()],
        "pause outcome is unresolved while the Worker is active",
    );
    assert_eq!(lab.count("https:/_omb/pause"), 1);
    assert_eq!(lab.count("key:revoke"), 0);
    assert_eq!(lab.count("boat:stop"), 0);
}

#[test]
fn old_fenced_journal_requires_a_fresh_pause_receipt() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "synthetic-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.ok(&["fence", "--vault", lab.vault()]);

    let mut legacy = lab.settings();
    legacy.as_object_mut().unwrap().remove("maintenance");
    private_json(&lab.operator.join("state.json"), &legacy);
    lab.fails(&lab.install_args("recover"), "record a Worker pause");
    assert_eq!(lab.count("boat:new"), 1);
    lab.ok(&["pause"]);
    lab.ok(&lab.install_args("recover"));
    lab.ok(&["start"]);
    lab.issue();

    let mut legacy = lab.settings();
    legacy["machine"]["activation"] = json!("pending");
    legacy["machine"]
        .as_object_mut()
        .unwrap()
        .remove("activation_request");
    private_json(&lab.operator.join("state.json"), &legacy);
    let activate = ["activate", "--vault", lab.vault()];
    lab.fails(&activate, "legacy activation");
    assert_eq!(lab.count("https:/_omb/activate"), 0);
    lab.ok(&["pause", "--refresh"]);
    lab.ok(&activate);
}

#[test]
fn missing_writer_requires_explicit_matching_permanent_loss_evidence() {
    let lab = Lab::new();
    lab.start_fixture();
    lab.snapshot(1, None, "last-accepted-write");
    lab.ok(&["export", "--vault", lab.vault()]);
    lab.provider_change(|p| {
        p["machines"][0]["state"] = json!("error");
        p["machines"][0]["missing"] = json!(true);
    });
    let args = ["fence", "--vault", lab.vault()];
    lab.fails(&args, "missing sandbox is insufficient");
    assert_eq!(lab.count("key:revoke"), 0);

    let proof_file = lab.root.path().join("loss.json");
    let mut proof = json!({
        "machineId": "bx_other", "providerReference": "synthetic-ticket",
        "writerPermanentlyUnavailable": true,
    });
    private_json(&proof_file, &proof);
    let args = [
        "fence",
        "--vault",
        lab.vault(),
        "--loss-proof",
        proof_file.to_str().unwrap(),
    ];
    lab.fails(&args, "does not establish");
    proof["machineId"] = json!("bx_sample1");
    private_json(&proof_file, &proof);
    lab.ok(&args);
    assert_eq!(lab.count("boat:stop"), 0);
    lab.ok(&lab.install_args("recover"));
    assert_eq!(
        fs::read_to_string(lab.root.path().join("bx_sample2/omb/data/marker")).unwrap(),
        "last-accepted-write"
    );
}

fn summary(output: Output, success: bool) -> Value {
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{output:?}"
    );
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    for marker in [
        "private-",
        "https:",
        "boat_live",
        "synthetic",
        "pauseId",
        "exportKey",
        "vault.key",
    ] {
        assert!(!text.contains(marker));
    }
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["v"], 1);
    assert_eq!(report["ok"], success);
    report
}

#[test]
fn check_monitors_awake_and_asleep_without_wake_or_writes() {
    let lab = signed_home();
    let before = lab.settings();
    let calls = lab.root.path().join("calls");
    fs::write(&calls, "").unwrap();
    let awake = summary(lab.cli(&["check"]), true);
    assert_eq!(awake["home"]["diskFreePercent"], 60.0);
    assert_eq!(awake["home"]["isolation"]["box"], "bwrap");
    assert_eq!(awake["worker"]["machineMatches"], true);
    assert_eq!(awake["worker"]["lastHomeWake"]["receivedAt"], 456);
    assert_eq!(awake["worker"]["resumeRequests"], 3);
    assert_eq!(awake["key"]["status"], "ok");
    for state in ["stopped", "archived"] {
        lab.provider_change(|p| {
            mark_stopped(&mut p["machines"][0]);
            p["machines"][0]["state"] = json!(state);
        });
        fs::write(&calls, "").unwrap();
        let asleep = summary(lab.cli(&["check"]), true);
        assert_eq!(asleep["home"], json!({"status":"asleep"}));
        assert!(
            fs::read_to_string(&calls)
                .unwrap()
                .lines()
                .all(|c| matches!(
                    c,
                    "boat:list"
                        | "boat:network"
                        | "boat:api-key"
                        | "key:list"
                        | "https:/_omb/status"
                ))
        );
    }
    lab.provider_change(|p| p["machines"][0]["inboundAllow"] = json!(["0.0.0.0/0"]));
    assert_eq!(
        summary(lab.cli(&["check"]), false)["errors"],
        json!(["boat_network"])
    );
    assert_eq!(lab.settings(), before);
}

#[test]
fn check_warns_on_scoped_key_expiry_and_rejects_mismatches() {
    let lab = signed_home();
    lab.provider_change(|p| {
        mark_stopped(&mut p["machines"][0]);
        let key = &mut p["keys"][0]["metadata"];
        let expires = time::OffsetDateTime::now_utc() + time::Duration::hours(35);
        let date = format!(
            "{:04}-{:02}-{:02}T{:02}:00:00Z",
            expires.year(),
            expires.month() as u8,
            expires.day(),
            expires.hour()
        );
        key["expiresAt"] = json!(date);
        key["scope"]["expiresAt"] = json!(date);
    });
    let warning = summary(lab.cli(&["check"]), false);
    assert_eq!(warning["warnings"], json!(["expiring_soon"]));
    assert_eq!(warning["key"]["daysRemaining"], 2);
    summary(lab.cli(&["check", "--warn-key-days", "1"]), true);
    lab.provider_change(|p| p["keys"][0]["metadata"]["expired"] = json!(true));
    assert_eq!(
        summary(lab.cli(&["check"]), false)["key"]["status"],
        "expired"
    );
    lab.provider_change(|p| {
        p["keys"][0]["metadata"]["scope"]["actions"] = json!([]);
        p["statusBoatMachineId"] = json!("https://private-marker");
    });
    assert_eq!(
        summary(lab.cli(&["check"]), false)["errors"],
        json!(["worker_mismatch", "key_unavailable"])
    );
}

#[test]
fn check_audits_remote_chain_in_isolation_and_never_promotes_a_pin() {
    let lab = signed_home();
    lab.provider_change(|p| mark_stopped(&mut p["machines"][0]));
    let pin = lab.snapshot(1, None, "one");
    lab.ok(&["export", "--vault", lab.vault()]);
    let audit = || lab.cli(&["check", "--verify-backup", "--vault", lab.vault()]);
    let verified = summary(audit(), true);
    assert_eq!(verified["backup"]["localPin"], "current");
    lab.snapshot(2, Some(&pin), "two");
    assert_eq!(summary(audit(), false)["backup"]["localPin"], "behind");
    fs::write(lab.root.path().join("worker-1"), "corrupt").unwrap();
    assert_eq!(summary(audit(), false)["backup"]["status"], "failed");
    assert_eq!(read_json(&lab.operator.join("head.json")), pin);
    assert!(!lab.operator.join("archives/2.ombv").exists());
    assert!(!lab.operator.join("pins/2.json").exists());
    assert_eq!(lab.count("https:/api/cloud/health"), 0);
}

const UPGRADE: &str = "ghcr.io/milind-soni/openmausbot-cloud-home:next";

fn upgrade_lab() -> Lab {
    let lab = signed_home();
    lab.snapshot(1, None, "initial");
    lab.provider_change(|p| p["reportCurrentPauseId"] = json!(true));
    let path = lab.root.path().join("bx_sample1/omb/runtime.json");
    let mut config = read_json(&path);
    config["filesMount"] = json!(true);
    private_json(&path, &config);
    fs::write(lab.root.path().join("calls"), "").unwrap();
    lab
}

impl Lab {
    fn upgrade(&self, success: bool) -> Value {
        summary(
            self.cli(&[
                "upgrade-image",
                "--image",
                UPGRADE,
                "--vault",
                self.vault(),
                "--confirm-upgrade",
            ]),
            success,
        )
    }
}

#[test]
fn upgrade_requires_stock_reference_and_confirmation_before_any_io() {
    let lab = Lab::new();
    let dry = |image| lab.cli(&["upgrade-image", "--image", image, "--vault", lab.vault()]);
    let before = fs::read(lab.root.path().join("calls")).unwrap();
    for invalid in [
        "",
        "--help",
        "x;echo",
        "x\n",
        "private-marker",
        "ghcr.io/milind-soni/openmausbot-cloud-home:tag$(whoami)",
        "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:abc",
    ] {
        assert_eq!(summary(dry(invalid), false)["stage"], "validate");
    }
    assert_eq!(summary(dry(UPGRADE), true)["dryRun"], true);
    assert_eq!(fs::read(lab.root.path().join("calls")).unwrap(), before);
}

#[test]
fn upgrade_pulls_before_pause_preserves_mounts_and_reconciles_lost_activation() {
    let lab = upgrade_lab();
    let root = lab.root.path().join("bx_sample1/omb");
    let path = root.join("runtime.json");
    let mut expected = read_json(&path);
    lab.provider_change(|p| p["lostActivationReply"] = json!(true));
    let report = lab.upgrade(true);
    assert_eq!(report["stage"], "complete");
    assert_eq!(report["paused"], false);
    assert_eq!(report["backupGeneration"], 2);
    assert_eq!(lab.settings()["maintenance"]["state"], "resumed");
    assert_eq!(read_json(&root.join("runtime.json.pre-upgrade")), expected);
    expected["image"] = json!(format!(
        "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:{}",
        "a".repeat(64)
    ));
    assert_eq!(read_json(&path), expected);
    assert_eq!(lab.settings()["machine"]["image"], expected["image"]);
    assert_eq!(read_json(&lab.operator.join("head.json"))["generation"], 1);
    let backup = fs::read_dir(lab.operator.join("pre-upgrade"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(read_json(&backup.join("2.ombv"))["marker"], "fresh");
    assert_eq!(read_json(&backup.join("receipt.json"))["generation"], 2);
    assert!(!lab.operator.join("archives/2.ombv").exists());
    let calls = fs::read_to_string(lab.root.path().join("calls")).unwrap();
    let mut lines = calls.lines();
    for event in [
        "image:pull",
        "https:/_omb/pause",
        "vault:verify",
        "https:/api/cloud/power/sleep",
        "https:/_omb/prepare",
        "https:/_omb/archive",
        "https:/_omb/thaw",
        "vault:verify",
        "image:switch",
        "runtime:start:bx_sample1",
        "https:/api/health",
        "files:checked",
        "https:/api/cloud/box",
        "worker:activated",
    ] {
        assert!(lines.any(|call| call == event), "missing {event}: {calls}");
    }
    assert_eq!(lab.count("data:checked"), 0); // Older image-info omits dataMount.
    assert_eq!(lab.upgrade(true)["stage"], "already_current");
    assert_eq!(lab.count("image:switch"), 1);
    assert_eq!(lab.count("https:/_omb/pause"), 1);
}

#[test]
fn upgrade_checks_opted_in_data_mount_after_switch_and_rollback() {
    let lab = upgrade_lab();
    let path = lab.root.path().join("bx_sample1/omb/runtime.json");
    let mut config = read_json(&path);
    config["dataMount"] = json!(true);
    private_json(&path, &config);
    lab.provider_change(|p| p["failNewData"] = json!(true));
    let report = lab.upgrade(false);
    assert_eq!(report["stage"], "verify");
    assert_eq!(report["rollback"], "verified");
    assert_eq!(lab.count("data:checked"), 2);
    assert_eq!(read_json(&path), config);
}

#[test]
fn upgrade_rolls_back_start_health_isolation_files_and_lost_switch_failures() {
    for fault in [
        "failNewStart",
        "failNewHealth",
        "failNewIsolation",
        "failNewFiles",
        "lostSwitchReply",
    ] {
        let lab = upgrade_lab();
        let config = lab.root.path().join("bx_sample1/omb/runtime.json");
        let before = fs::read(&config).unwrap();
        lab.provider_change(|p| p[fault] = json!(true));
        let report = lab.upgrade(false);
        assert_eq!(report["rollback"], "verified", "{fault}: {report}");
        assert_eq!(report["paused"], false);
        assert_eq!(fs::read(&config).unwrap(), before);
        assert_eq!(
            lab.settings()["machine"]["image"],
            omb_home::CLOUD_HOME_IMAGE
        );
        assert_eq!(lab.count("image:rollback"), 1);
        assert_eq!(lab.count("worker:activated"), 1);
    }
}

#[test]
fn upgrade_stays_paused_on_unverified_backup_or_rollback_and_refuses_a_second_switch() {
    for fault in ["badCapture", "failRollback", "dropActivationRequest"] {
        let lab = upgrade_lab();
        lab.provider_change(|p| {
            p[fault] = json!(true);
            p["failNewIsolation"] = json!(fault == "failRollback");
        });
        let result = lab.upgrade(false);
        assert_eq!(result["paused"], true, "{result}");
        assert_eq!(result["pauseMatches"], true);
        assert_eq!(
            result["rollback"],
            if fault == "failRollback" {
                "unconfirmed"
            } else {
                "not_attempted"
            }
        );
        assert_eq!(lab.count("https:/_omb/thaw"), 1);
        lab.upgrade(false);
        assert_eq!(
            lab.count("image:switch"),
            usize::from(fault != "badCapture")
        );
        assert_eq!(lab.count("https:/_omb/pause"), 1);
        assert_eq!(lab.count("worker:activated"), 0);
    }
}

#[test]
fn upgrade_refuses_an_unconfirmed_pull_or_changed_machine_before_pausing() {
    let lab = upgrade_lab();
    for fault in ["failPull", "digest", "stopDuringPull"] {
        lab.provider_change(|p| {
            p["failPull"] = json!(fault == "failPull");
            if fault == "digest" {
                p["digest"] = json!("https://private-marker");
            } else {
                p.as_object_mut().unwrap().remove("digest");
            }
            p["stopDuringPull"] = json!(fault == "stopDuringPull");
        });
        assert_eq!(lab.upgrade(false)["stage"], "pull");
    }
    assert_eq!(lab.count("https:/_omb/pause"), 0);
    assert_eq!(lab.count("image:switch"), 0);
    assert_eq!(lab.count("boat:resume"), 0);
}

#[test]
fn check_fails_closed_before_home_reads_and_when_verification_inputs_are_missing() {
    let lab = signed_home();
    lab.provider_change(|p| p["paused"] = json!(true));
    assert_eq!(
        summary(lab.cli(&["check"]), false)["warnings"],
        json!(["worker_paused"])
    );
    lab.provider_change(|p| {
        p["paused"] = json!(false);
        p["statusBoatMachineId"] = json!("bx_wrong");
    });
    let args = ["check", "--verify-backup", "--vault", lab.vault()];
    assert_eq!(
        summary(lab.cli(&args), false)["worker"]["machineMatches"],
        false
    );
    assert_eq!(lab.count("https:/api/cloud/health"), 0);
    assert_eq!(lab.count("https:/_omb/export/head"), 0);
    lab.provider_change(|p| {
        p.as_object_mut().unwrap().remove("statusBoatMachineId");
        mark_stopped(&mut p["machines"][0]);
    });
    lab.snapshot(1, None, "initial");
    assert_eq!(summary(lab.cli(&args), false)["backup"]["status"], "failed");
    assert!(!lab.operator.join("head.json").exists());
    fs::remove_file(lab.operator.join("operator.lock")).unwrap();
    summary(lab.cli(&["check"]), false);
    assert!(!lab.operator.join("operator.lock").exists());
}

#[test]
fn confirm_runtime_records_simultaneous_vault_upgrade_and_replays_cleanly() {
    let lab = Lab::new();
    let next_runtime = lab.pause_for_runtime_switch();
    let next_dir = lab.root.path().join("next-vault");
    fs::create_dir(&next_dir).unwrap();
    let next_vault = next_dir.join("vault");
    let mut vault_bytes = fs::read(&lab.vault).unwrap();
    vault_bytes.extend_from_slice(b"\n# upgraded vault\n");
    fs::write(&next_vault, &vault_bytes).unwrap();
    fs::set_permissions(&next_vault, fs::Permissions::from_mode(0o755)).unwrap();

    let live = lab.live_installation();
    fs::copy(&next_runtime, live.join("bin/omb-runtime")).unwrap();
    fs::copy(&next_vault, live.join("bin/omb-vault")).unwrap();
    fs::write(
        live.join("binaries.sha256"),
        format!(
            "{:x}  /home/user/omb/bin/omb-runtime\n{:x}  /home/user/omb/bin/omb-vault\n",
            Sha256::digest(fs::read(&next_runtime).unwrap()),
            Sha256::digest(fs::read(&next_vault).unwrap())
        ),
    )
    .unwrap();

    // Without --previous-vault, a changed Vault binary is still rejected.
    lab.fails(
        &[
            "confirm-runtime",
            "--previous",
            lab.runtime(),
            "--runtime",
            next_runtime.to_str().unwrap(),
            "--vault",
            next_vault.to_str().unwrap(),
            "--confirm-switch",
        ],
        "Vault does not match the recorded executable",
    );

    // With --previous-vault, both old and new Vault verify the pin and the upgrade is recorded.
    let args = [
        "confirm-runtime",
        "--previous",
        lab.runtime(),
        "--runtime",
        next_runtime.to_str().unwrap(),
        "--previous-vault",
        lab.vault(),
        "--vault",
        next_vault.to_str().unwrap(),
        "--confirm-switch",
    ];
    lab.ok(&args);
    // Exact replay is idempotent.
    lab.ok(&args);

    let state: Value =
        serde_json::from_slice(&fs::read(lab.operator.join("state.json")).unwrap()).unwrap();
    let recorded = &state["machine"]["binaries"];
    assert_eq!(
        recorded["runtime_sha256"],
        format!("{:x}", Sha256::digest(fs::read(&next_runtime).unwrap()))
    );
    assert_eq!(
        recorded["vault_sha256"],
        format!("{:x}", Sha256::digest(fs::read(&next_vault).unwrap()))
    );
}
