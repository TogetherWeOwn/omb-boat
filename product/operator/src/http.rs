use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};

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

pub fn credential(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2048
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
}

pub struct Request<'a> {
    pub origin: &'a str,
    pub path: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a str>,
}

impl Request<'_> {
    fn send(&self, file: &File, max_bytes: u64, timeout_seconds: u32) -> Result<u16> {
        let quoted = |value: &str| serde_json::to_string(value).expect("serialize string");
        let mut config = format!(
            "url = {}\nmax-filesize = {max_bytes}\nmax-time = {timeout_seconds}\n",
            quoted(&format!("{}{}", self.origin, self.path)),
        );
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
            .stdin(Stdio::piped())
            .stdout(Stdio::from(file.try_clone()?))
            .stderr(Stdio::piped())
            .spawn()
            .context("launch HTTPS transport")?;

        let written = child
            .stdin
            .take()
            .context("open HTTPS input")?
            .write_all(config.as_bytes());
        let reply = child
            .wait_with_output()
            .context("wait for HTTPS transport")?;
        ensure!(
            written.is_ok() && reply.status.success(),
            "private HTTPS request failed"
        );
        std::str::from_utf8(&reply.stderr)
            .ok()
            .and_then(|code| code.parse().ok())
            .context("HTTPS transport did not return a status")
    }

    pub fn response<T: DeserializeOwned>(&self) -> Result<(u16, T)> {
        let mut file = tempfile::tempfile()?;
        let status = self.send(&file, 128 * 1024, 20)?;
        ensure!(
            file.metadata()?.len() <= 128 * 1024,
            "private response too large"
        );
        file.rewind()?;
        let value =
            serde_json::from_reader(file).map_err(|_| anyhow!("invalid private HTTP response"))?;
        Ok((status, value))
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        let (status, value) = self.response()?;
        ensure!(status == 200, "private endpoint returned HTTP {status}");
        Ok(value)
    }

    pub fn download(&self, directory: &Path, max_bytes: u64) -> Result<NamedTempFile> {
        let mut tempfile = NamedTempFile::new_in(directory)?;
        let status = self.send(tempfile.as_file(), max_bytes, 300)?;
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
