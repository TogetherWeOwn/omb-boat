use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, ensure};
use serde::de::DeserializeOwned;
use tempfile::NamedTempFile;

use crate::Ensure;

const CURL: &str = "--disable --config - --silent --proto =https \
    --noproxy * --connect-timeout 10 --write-out %{stderr}%{http_code}";

pub fn https_origin(input: &str) -> Result<()> {
    const MSG: &str = "expected an exact HTTPS origin without port/path/creds";
    let host = input.strip_prefix("https://").context(MSG)?;
    let (_, tld) = host.rsplit_once('.').context(MSG)?;
    let ch = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    let lbl = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && !l.starts_with("xn--")
            && l.bytes().all(ch)
    };
    let ok = host.len() <= 253 && tld.starts_with(|c: char| c.is_ascii_lowercase());
    (ok && host.split('.').all(lbl)).or_bail(MSG)
}

pub fn credential(v: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    (1..=2048).contains(&v.len()) && v.bytes().all(ok)
}

pub fn cookie_value(v: &str) -> bool {
    let ok = |b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e);
    (1..=4096).contains(&v.len()) && v.bytes().all(ok)
}

pub struct Request<'a>(
    pub &'a str,
    pub &'a str,
    pub &'a [(&'a str, &'a str)],
    pub Option<&'a str>,
);

impl<'a> Request<'a> {
    fn transfer(
        &self,
        out: Option<&File>,
        max: u64,
        to: u32,
        h: Option<&Path>,
    ) -> Result<(u16, Vec<u8>)> {
        let q = |v: &str| serde_json::to_string(v).expect("serialize string");
        let url = q(&format!("{}{}", self.0, self.1));
        let mut cfg = format!("url = {url}\nmax-filesize = {max}\nmax-time = {to}\n");
        if let Some(p) = h {
            let p = p.to_str().context("header path")?;
            cfg.push_str(&format!("dump-header = {}\n", q(p)));
        }
        for (k, v) in self.2 {
            cfg.push_str(&format!("header = {}\n", q(&format!("{k}: {v}"))));
        }
        if let Some(body) = self.3 {
            cfg.push_str("request = \"POST\"\n");
            if !body.is_empty() {
                let ct = "header = \"Content-Type: application/json\"";
                cfg.push_str(&format!("{ct}\ndata-binary = {}\n", q(body)));
            }
        }
        let stdout = match out {
            Some(f) => Stdio::from(f.try_clone()?),
            None => Stdio::piped(),
        };
        let mut cmd = Command::new("curl");
        cmd.args(CURL.split(' ')).env_remove("SSLKEYLOGFILE");
        cmd.stdin(Stdio::piped()).stdout(stdout);
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn().context("launch HTTPS")?;
        let mut stdin = child.stdin.take().context("open HTTPS input")?;
        let wrote = stdin.write_all(cfg.as_bytes());
        drop(stdin);
        let mut buf = Vec::new();
        let read = out.is_none().then(|| -> Result<()> {
            let o = child.stdout.take().context("open HTTPS output")?;
            o.take(max + 1).read_to_end(&mut buf)?;
            (buf.len() as u64 <= max).or_bail("private response too large")
        });
        let reply = child.wait_with_output().context("wait for HTTPS")?;
        (wrote.is_ok() && reply.status.success()).or_bail("private HTTPS request failed")?;
        let code = std::str::from_utf8(&reply.stderr).ok();
        let code = code.and_then(|c| c.parse().ok());
        let code = code.context("missing HTTP status")?;
        read.transpose()?;
        Ok((code, buf))
    }

    pub fn response_bytes(&self, max: u64, timeout: u32) -> Result<(u16, Vec<u8>)> {
        self.transfer(None, max, timeout, None)
    }

    pub fn json_status<T: DeserializeOwned>(&self, timeout: u32) -> Result<(u16, T)> {
        let (st, body) = self.response_bytes(128 * 1024, timeout)?;
        let val =
            serde_json::from_slice(&body).map_err(|_| anyhow!("invalid private HTTP response"))?;
        Ok((st, val))
    }

    pub fn json<T: DeserializeOwned>(&self, timeout: u32) -> Result<T> {
        let (st, val) = self.json_status(timeout)?;
        ensure!(st == 200, "private endpoint returned HTTP {st}");
        Ok(val)
    }

    pub fn port_cookie(&self, dir: &Path) -> Result<String> {
        let mut hdrs = NamedTempFile::new_in(dir)?;
        let sink = tempfile::tempfile()?;
        let (st, _) = self.transfer(Some(&sink), 128 * 1024, 20, Some(hdrs.path()))?;
        (st == 302).or_bail("Boat private port did not redirect")?;
        hdrs.as_file_mut().rewind()?;
        let mut text = String::new();
        let n = hdrs.as_file().take(32 * 1024 + 1).read_to_string(&mut text);
        n.map_err(|_| anyhow!("bad headers"))?;
        (text.len() <= 32 * 1024).or_bail("Boat port headers too large")?;
        let mut cs = text.lines().filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("set-cookie")
                .then(|| v.trim().split(';').next()?.strip_prefix("_port_auth="))
                .flatten()
        });
        let val = cs.next();
        let val = val.context("Boat did not set a private port cookie")?;
        (cookie_value(val) && cs.next().is_none()).or_bail("invalid Boat port cookie")?;
        Ok(val.to_owned())
    }

    pub fn download(&self, dir: &Path, max: u64) -> Result<NamedTempFile> {
        let mut tmp = NamedTempFile::new_in(dir)?;
        let st = self.transfer(Some(tmp.as_file()), max, 300, None)?.0;
        ensure!(st == 200, "encrypted export returned HTTP {st}");
        (tmp.as_file().metadata()?.len() <= max).or_bail("encrypted export too large")?;
        tmp.as_file_mut().rewind()?;
        (tmp.read(&mut [0])? == 1).or_bail("encrypted export is empty")?;
        tmp.as_file_mut().rewind()?;
        Ok(tmp)
    }
}
