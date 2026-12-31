use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::http::{Request, credential, https_origin};

const PROJECT: &str = "omb-boat";
const TTL: &str = "1800";
pub const ACTIONS: &str =
    "sandbox.read,sandbox.resume,sandbox.update,sandbox.stop,exec,account.read";

pub struct Boat {
    program: PathBuf,
    keep: PathBuf,
}

#[derive(Deserialize)]
pub struct Sandbox {
    pub id: String,
    pub state: String,
    access: String,
    #[serde(rename = "type")]
    class: String,
    snapshots: bool,
    labels: BTreeMap<String, String>,
}

impl Sandbox {
    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "running" | "idle")
    }

    pub fn stopped(&self) -> bool {
        matches!(self.state.as_str(), "stopped" | "archived")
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
        })
    }

    fn output<I, S>(&self, args: I) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(&self.program)
            .args(["--org", "personal", "--no-update"])
            .args(args)
            .env_remove("BOAT_API_URL")
            .env_remove("BOAT_API_KEY")
            .env_remove("BOAT_ORG")
            .stdin(Stdio::null())
            .output()
            .context("launch Boat CLI")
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

    pub fn limits(&self) -> Result<()> {
        let limits = self.json(&["limits"], "limits")?;
        ensure!(
            limits["canStart"] == true
                && limits["teamId"].is_null()
                && limits["nextStartDollars"].as_f64() == Some(0.0)
                && limits["keepGoing"]["enabled"] == false
                && limits["keepGoing"]["mode"]
                    .as_str()
                    .is_none_or(|mode| mode == "fail")
                && limits["wallet"]["balanceDollars"].as_f64() == Some(0.0)
                && limits["planIncluded"]["vmHoursRemaining"]
                    .as_f64()
                    .is_some_and(|hours| hours >= 0.5)
                && limits["subscriptionRemainingSeconds"]
                    .as_f64()
                    .is_some_and(|s| s >= 1800.0)
                && ["minute", "hour", "day"].iter().all(|window| {
                    limits["starts"][window]["remaining"]
                        .as_u64()
                        .is_some_and(|n| n > 0)
                })
                && limits["machineTypes"].as_array().is_some_and(|types| types
                    .iter()
                    .any(|t| t["type"] == "default" && t["available"] == true)),
            "Boat cannot confirm a personal included start and 30 minutes of included runtime with an empty wallet"
        );
        Ok(())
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
                && row["team"].is_null()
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

    pub fn create(&self, task: &str, incarnation: &str) -> Result<()> {
        self.check_holds("")?;
        self.run(
            &[
                "new",
                "--personal",
                "--name",
                "Independent Home",
                "--type",
                "default",
                "--ttl",
                TTL,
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
            ],
            "create",
        )
    }

    pub fn resume(&self, id: &str) -> Result<()> {
        self.check_holds(id)?;
        self.run(
            &[
                "resume",
                id,
                "--no-env",
                "--ttl",
                TTL,
                "--fail-fast",
                "--json",
            ],
            "resume",
        )
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        self.check_holds(id)?;
        self.run(&["stop", id, "--json"], "stop")
    }

    fn exec_output(&self, id: &str, argv: &[&str]) -> Result<Output> {
        self.check_holds(id)?;
        let args = ["exec", id, "--timeout", "300", "--"];
        let reply = self.output(args.into_iter().chain(argv.iter().copied()))?;
        ensure!(
            reply.status.success(),
            "Boat runtime command failed; remote stage remains unconfirmed"
        );
        Ok(reply)
    }

    pub fn exec(&self, id: &str, argv: &[&str]) -> Result<()> {
        self.exec_output(id, argv)?;
        Ok(())
    }

    pub fn exec_text(&self, id: &str, argv: &[&str]) -> Result<String> {
        let reply = self.exec_output(id, argv)?;
        ensure!(
            reply.stdout.len() <= 1024,
            "Boat command reply exceeded its receipt limit"
        );
        String::from_utf8(reply.stdout).map_err(|_| anyhow!("Boat command reply is not UTF-8"))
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
        let policy = value.get("network").unwrap_or(&value);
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

    pub fn host(&self, id: &str, directory: &Path) -> Result<Hosting> {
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
                && value["sandboxId"] == id,
            "Boat did not confirm a private port"
        );
        let url = value["url"]
            .as_str()
            .context("Boat did not return a private port URL")?;
        let url = Url::parse(url).map_err(|_| anyhow!("invalid Boat port URL"))?;
        let origin = url.origin().ascii_serialization();
        https_origin(&origin)?;
        ensure!(
            url.host_str()
                .is_some_and(|host| host.ends_with("-8787.on.boat.dev"))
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

    fn key_record(&self, id: &str, name: &str) -> Result<Option<Value>> {
        self.check_holds(id)?;
        let reply = self.json(&["api-key", "list"], "list scoped keys")?;
        let keys = array(&reply, "apiKeys")?;
        let mut found = keys.iter().filter(|key| key["name"] == name);
        let key = found.next().cloned();
        if let Some(key) = &key {
            matching_key(key, name, id)?;
        }
        ensure!(
            found.next().is_none(),
            "multiple keys match the Worker key name"
        );
        Ok(key)
    }

    pub fn key_id(&self, id: &str, name: &str) -> Result<Option<String>> {
        Ok(self
            .key_record(id, name)?
            .map(|key| key["id"].as_str().unwrap_or_default().to_owned()))
    }

    pub fn import_key(&self, id: &str, name: &str, reply: &Value) -> Result<Key> {
        let key_id = matching_key(&reply["apiKey"], name, id)?;
        let secret = reply["secret"]
            .as_str()
            .context("Boat did not return the Worker key")?;
        ensure!(
            secret.starts_with("boat_") && credential(secret),
            "invalid Worker key format"
        );

        let record = self
            .key_record(id, name)?
            .context("Boat did not list the scoped Worker key")?;
        let prefix = record["keyPrefix"]
            .as_str()
            .context("Boat key prefix is missing")?;
        let last_four = record["keyLastFour"]
            .as_str()
            .context("Boat key suffix is missing")?;
        ensure!(
            record["id"] == key_id
                && !prefix.is_empty()
                && last_four.len() == 4
                && secret.starts_with(prefix)
                && secret.ends_with(last_four)
                && record["expired"] != true,
            "private key does not match the live Boat key record"
        );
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
        Ok(Key {
            id: key_id.to_owned(),
            secret: secret.to_owned(),
        })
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

    pub fn verify_key_retired(&self, id: &str, key: &Key) -> Result<()> {
        let (status, reply) = self.key_probe(id, &key.secret)?;
        ensure!(
            status == 401 && reply["ok"] == false,
            "Boat did not reject authentication with the retired Worker key"
        );
        Ok(())
    }

    pub fn revoke_key(&self, id: &str, name: &str, known_id: &str) -> Result<()> {
        if let Some(key_id) = self.key_id(id, name)? {
            ensure!(
                key_id == known_id,
                "Boat returned a different Worker key ID"
            );
            let _ = self.run(
                &["api-key", "revoke", &key_id, "--json"],
                "revoke Worker key",
            );
        }
        ensure!(
            self.key_id(id, name)?.is_none(),
            "old Boat control key is still present"
        );
        Ok(())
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
            && key_id.starts_with("sak_")
            && credential(key_id)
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
