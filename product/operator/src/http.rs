use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, anyhow, ensure};
use serde::de::DeserializeOwned;
use tempfile::NamedTempFile;
use url::Url;

pub fn https_origin(input: &str) -> Result<Url> {
    let url = Url::parse(input).map_err(|_| anyhow!("invalid HTTPS origin"))?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.port().is_none()
            && url.origin().ascii_serialization() == input,
        "expected an exact HTTPS origin without a port, path or credentials"
    );
    Ok(url)
}

// Keep the hostname rules in sync with bookmark_origin in product/edge/src/http.rs.
pub fn bookmark_origin(value: &str) -> bool {
    let Some(host) = value.strip_prefix("https://") else {
        return false;
    };
    let Some((_, tld)) = host.rsplit_once('.') else {
        return false;
    };
    host.len() <= 253
        && tld.starts_with(|c: char| c.is_ascii_lowercase())
        && !matches!(
            tld,
            "alt"
                | "arpa"
                | "example"
                | "internal"
                | "invalid"
                | "local"
                | "localhost"
                | "onion"
                | "test"
        )
        && !["boat.dev", "workers.dev"].iter().any(|suffix| {
            host == *suffix
                || host
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

pub fn credential(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2048
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
}

pub fn cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && value.bytes().all(|byte| {
            matches!(
                byte, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e
            )
        })
}

pub struct Request<'a> {
    pub origin: &'a str,
    pub path: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a str>,
}

impl Request<'_> {
    fn transfer<T>(
        &self,
        output: Stdio,
        max_bytes: u64,
        timeout_seconds: u32,
        headers: Option<&Path>,
        read: impl FnOnce(&mut Child) -> Result<T>,
    ) -> Result<(u16, T)> {
        let quoted = |value: &str| serde_json::to_string(value).expect("serialize string");
        let mut config = format!(
            "url = {}\nmax-filesize = {max_bytes}\nmax-time = {timeout_seconds}\n",
            quoted(&format!("{}{}", self.origin, self.path)),
        );
        if let Some(path) = headers {
            let path = path.to_str().context("private header path is not UTF-8")?;
            config.push_str(&format!("dump-header = {}\n", quoted(path)));
        }
        for (name, value) in self.headers {
            config.push_str(&format!(
                "header = {}\n",
                quoted(&format!("{name}: {value}"))
            ));
        }
        if let Some(body) = self.body {
            config.push_str("request = \"POST\"\n");
            if !body.is_empty() {
                config.push_str("header = \"Content-Type: application/json\"\n");
                config.push_str(&format!("data-binary = {}\n", quoted(body)));
            }
        }

        let mut child = Command::new("curl")
            .args([
                "--disable",
                "--config",
                "-",
                "--silent",
                "--proto",
                "=https",
                "--noproxy",
                "*",
                "--connect-timeout",
                "10",
                "--write-out",
                "%{stderr}%{http_code}",
            ])
            .env_remove("SSLKEYLOGFILE")
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::piped())
            .spawn()
            .context("launch HTTPS transport")?;

        let written = child
            .stdin
            .take()
            .context("open HTTPS input")?
            .write_all(config.as_bytes());
        let body = read(&mut child);
        let reply = child
            .wait_with_output()
            .context("wait for HTTPS transport")?;
        ensure!(
            written.is_ok() && reply.status.success(),
            "private HTTPS request failed"
        );
        let status = std::str::from_utf8(&reply.stderr)
            .ok()
            .and_then(|code| code.parse().ok())
            .context("HTTPS transport did not return a status")?;
        Ok((status, body?))
    }

    fn send(
        &self,
        file: &File,
        max_bytes: u64,
        timeout_seconds: u32,
        headers: Option<&Path>,
    ) -> Result<u16> {
        let (status, ()) = self.transfer(
            Stdio::from(file.try_clone()?),
            max_bytes,
            timeout_seconds,
            headers,
            |_| Ok(()),
        )?;
        Ok(status)
    }

    pub fn response_bytes(&self, max_bytes: u64, timeout_seconds: u32) -> Result<(u16, Vec<u8>)> {
        self.transfer(Stdio::piped(), max_bytes, timeout_seconds, None, |child| {
            let mut body = Vec::new();
            child
                .stdout
                .take()
                .context("open HTTPS output")?
                .take(max_bytes + 1)
                .read_to_end(&mut body)?;
            ensure!(body.len() as u64 <= max_bytes, "private response too large");
            Ok(body)
        })
    }

    pub fn response<T: DeserializeOwned>(&self) -> Result<(u16, T)> {
        self.response_with_timeout(20)
    }

    fn response_with_timeout<T: DeserializeOwned>(&self, timeout_seconds: u32) -> Result<(u16, T)> {
        let (status, body) = self.response_bytes(128 * 1024, timeout_seconds)?;
        let value =
            serde_json::from_slice(&body).map_err(|_| anyhow!("invalid private HTTP response"))?;
        Ok((status, value))
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        self.json_with_timeout(20)
    }

    pub fn json_with_timeout<T: DeserializeOwned>(&self, timeout_seconds: u32) -> Result<T> {
        let (status, value) = self.response_with_timeout(timeout_seconds)?;
        ensure!(status == 200, "private endpoint returned HTTP {status}");
        Ok(value)
    }

    pub fn port_cookie(&self, directory: &Path) -> Result<String> {
        let mut headers = NamedTempFile::new_in(directory)?;
        let body = tempfile::tempfile()?;
        let status = self.send(&body, 128 * 1024, 20, Some(headers.path()))?;
        ensure!(
            status == 302,
            "Boat private port did not issue an authentication redirect"
        );
        headers.as_file_mut().rewind()?;
        let mut text = String::new();
        headers
            .as_file()
            .take(32 * 1024 + 1)
            .read_to_string(&mut text)
            .map_err(|_| anyhow!("invalid Boat private port headers"))?;
        ensure!(
            text.len() <= 32 * 1024,
            "Boat private port headers were too large"
        );
        let mut cookies = text.lines().filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            if !name.eq_ignore_ascii_case("set-cookie") {
                return None;
            }
            value.trim().split(';').next()?.strip_prefix("_port_auth=")
        });
        let value = cookies
            .next()
            .context("Boat did not set a private port cookie")?;
        ensure!(
            cookie_value(value) && cookies.next().is_none(),
            "invalid Boat private port cookie"
        );
        Ok(value.to_owned())
    }

    pub fn download(&self, directory: &Path, max_bytes: u64) -> Result<NamedTempFile> {
        let mut tempfile = NamedTempFile::new_in(directory)?;
        let status = self.send(tempfile.as_file(), max_bytes, 300, None)?;
        ensure!(status == 200, "encrypted export returned HTTP {status}");
        ensure!(
            tempfile.as_file().metadata()?.len() <= max_bytes,
            "encrypted export too large"
        );
        tempfile.as_file_mut().rewind()?;
        let mut byte = [0];
        ensure!(tempfile.read(&mut byte)? == 1, "encrypted export is empty");
        tempfile.as_file_mut().rewind()?;
        Ok(tempfile)
    }
}
