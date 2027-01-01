use crate::transport::{Download, Io, Result};
use js_sys::Uint8Array;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

const CHUNK: usize = 64 * 1024;
// This bounds one streamed generation, never a single allocation. Keep
// charging the full chunk count before transfer, including failed attempts.
const MAX: usize = 128 * 1024 * 1024;
const STORAGE_LIMIT: f64 = 800_000_000.0;
pub(crate) const DAILY_CHUNKS: usize = 16_384;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub generation: u64,
    pub sha256: String,
    pub bytes: usize,
    lease: String,
    expires_at: i64,
    #[serde(default)]
    first: Option<usize>,
}

impl Receipt {
    fn count(&self) -> usize {
        self.bytes.div_ceil(CHUNK)
    }

    fn length(&self, n: usize) -> usize {
        CHUNK.min(self.bytes - n * CHUNK)
    }

    fn verify(&self, hash: Sha256) -> Result<()> {
        if self.sha256 != format!("{:x}", hash.finalize()) {
            return Err(JsValue::NULL);
        }
        Ok(())
    }

    fn chunk(&self, io: &Io, n: usize) -> Result<Uint8Array> {
        let key = match self.first {
            Some(first) => format!("chunk/{}", first.checked_add(n).ok_or(JsValue::NULL)?),
            None => format!("archive/{}/{n}", self.lease),
        };
        checked_chunk(io.chunk(&key)?, self.length(n))
    }

    fn verify_stored(&self, io: &Io) -> Result<()> {
        if !(1..=MAX).contains(&self.bytes) {
            return Err(JsValue::NULL);
        }
        let mut hash = Sha256::new();
        for n in 0..self.count() {
            hash.update(self.chunk(io, n)?.to_vec());
        }
        self.verify(hash)
    }

    async fn transfer(&self, io: &Io, stream: &Download, first: usize, until: i64) -> Result<()> {
        let mut hash = Sha256::new();
        for n in 0..self.count() {
            let size = self.length(n);
            let piece = checked_chunk(stream.take(size).await?, size)?;
            hash.update(piece.to_vec());
            io.stage(first + n, &piece)?;
            if (n + 1).is_multiple_of(16) {
                io.sync().await?;
                if io.ms() >= until || io.storage_bytes() > STORAGE_LIMIT {
                    return Err(JsValue::NULL);
                }
            }
        }
        checked_chunk(stream.take(1).await?, 0)?;
        self.verify(hash)
    }

    async fn publish(&self, io: &Io, first: usize) -> Result<()> {
        io.sync().await?;
        if io.storage_bytes() > STORAGE_LIMIT {
            return Err(JsValue::NULL);
        }
        self.verify_stored(io)?;
        io.frozen(&self.lease).await?;
        let key = format!("pin/{}", self.generation);
        if io.read(&key)?.is_some() || io.ms() >= self.expires_at {
            return Err(JsValue::NULL);
        }
        let value = serde_json::to_string(self).map_err(|_| JsValue::NULL)?;
        io.publish(&key, &value, first, first + self.count())?;
        io.sync().await?;
        if io.read("head")?.as_deref() != Some(&value) || io.read(&key)?.as_deref() != Some(&value)
        {
            return Err(JsValue::NULL);
        }
        Ok(())
    }
}

fn checked_chunk(value: JsValue, expected: usize) -> Result<Uint8Array> {
    let bytes = value.dyn_into::<Uint8Array>()?;
    if bytes.length() as usize != expected {
        return Err(JsValue::NULL);
    }
    Ok(bytes)
}

pub fn pin(io: &Io, key: &str) -> Result<Option<Receipt>> {
    io.read(key)?
        .map(|s| serde_json::from_str(&s).map_err(|_| JsValue::NULL))
        .transpose()
}

fn fits_storage(used: f64, count: usize) -> bool {
    let reserve = count * (CHUNK + 4096) + CHUNK;
    (0.0..=STORAGE_LIMIT - reserve as f64).contains(&used)
}

impl Io {
    pub fn archive_usage(&self) -> Result<(i64, usize)> {
        let day = self.ms().div_euclid(86_400_000);
        let (last, used): (i64, usize) = self.read("archiveBudget")?.map_or(Ok((day, 0)), |v| {
            serde_json::from_str(&v).map_err(|_| JsValue::NULL)
        })?;
        Ok((last.max(day), if last < day { 0 } else { used }))
    }

    pub fn archive_budget(&self, count: usize) -> Result<Option<(i64, usize)>> {
        let (day, used) = self.archive_usage()?;
        if self.ms().div_euclid(86_400_000) < day
            || used > DAILY_CHUNKS - count
            || !fits_storage(self.storage_bytes(), count)
        {
            return Ok(None);
        }
        Ok(Some((day, used + count)))
    }

    fn options(&self, method: &str, lease: &str, body: Option<Value>) -> Value {
        let mut options = json!({"method":method,"headers":{
            "authorization":format!("Bearer {}",self.setting("RUNTIME_TOKEN")),
            "cookie":format!("_port_auth={}",self.setting("BOAT_PORT_AUTH")),
        }});
        if let Some(payload) = body {
            options["headers"]["content-type"] = json!("application/json");
            options["body"] = Value::String(payload.to_string());
        } else {
            options["headers"]["x-omb-lease"] = json!(lease);
        }
        options
    }

    async fn runtime(
        &self,
        method: &str,
        path: &str,
        lease: &str,
        body: Option<Value>,
        until: i64,
        max: usize,
    ) -> Result<Vec<u8>> {
        let options = self.options(method, lease, body);
        let r = self
            .call(
                &format!("{}/_omb/{path}", self.setting("BOAT_ORIGIN")),
                options,
                until,
                max as u32,
            )
            .await?;
        if r.status != 200 {
            return Err(JsValue::NULL);
        }
        Ok(r.body)
    }

    pub async fn backup(&self, lease: &str, expires: i64) -> Result<()> {
        let head = pin(self, "head")?;
        let generation = head
            .as_ref()
            .map_or(0, |p| p.generation)
            .checked_add(1)
            .ok_or(JsValue::NULL)?;
        let first = match &head {
            Some(Receipt {
                first: Some(start),
                bytes,
                ..
            }) => start
                .checked_add(bytes.div_ceil(CHUNK))
                .ok_or(JsValue::NULL)?,
            _ => 0,
        };
        let request = json!({"lease":lease,"generation":generation,"parentSha256":head.map(|p|p.sha256),"expiresAt":expires});
        let response = self
            .runtime(
                "POST",
                "prepare",
                lease,
                Some(request),
                expires - 35_000,
                65536,
            )
            .await?;
        let mut receipt: Receipt = serde_json::from_slice(&response).map_err(|_| JsValue::NULL)?;
        if receipt.lease != lease
            || receipt.generation != generation
            || receipt.expires_at != expires
            || !(1..=MAX).contains(&receipt.bytes)
        {
            return Err(JsValue::NULL);
        }
        let until = expires - 25_000;
        let start = self.ms();
        if start >= until || first.checked_add(receipt.count()).is_none() {
            return Err(JsValue::NULL);
        }
        receipt.first = Some(first);
        let budget = self.archive_budget(receipt.count())?.ok_or(JsValue::NULL)?;
        self.write("archiveBudget", &json!(budget).to_string())?;
        let mut options = self.options("GET", lease, None);
        options["headers"]["accept-encoding"] = json!("identity");
        let stream: Download = self
            .download(
                &format!("{}/_omb/archive", self.setting("BOAT_ORIGIN")),
                &options.to_string(),
                (until - start) as f64,
                receipt.bytes,
            )
            .await?
            .unchecked_into();
        let result = receipt.transfer(self, &stream, first, until).await;
        stream.close();
        result?;
        if !(start..until).contains(&self.ms()) {
            return Err(JsValue::NULL);
        }
        receipt.publish(self, first).await
    }

    pub async fn frozen(&self, lease: &str) -> Result<()> {
        self.runtime("HEAD", "archive", lease, None, self.ms() + 3000, 0)
            .await?;
        Ok(())
    }

    pub async fn thaw(&self, lease: &str) -> Result<()> {
        let response = self
            .runtime(
                "POST",
                "thaw",
                lease,
                Some(json!({"lease":lease})),
                self.ms() + 3000,
                4096,
            )
            .await?;
        if serde_json::from_slice::<Value>(&response).is_ok_and(|v| v["ok"] == true) {
            Ok(())
        } else {
            Err(JsValue::NULL)
        }
    }
}

#[wasm_bindgen]
pub fn export_head(io: &Io) -> Result<String> {
    let head = pin(io, "head")?.ok_or(JsValue::NULL)?;
    Ok(json!({"generation":head.generation,"sha256":head.sha256,"bytes":head.bytes}).to_string())
}

#[wasm_bindgen]
pub struct Archive {
    io: Io,
    receipt: Receipt,
    next: usize,
}

#[wasm_bindgen]
impl Archive {
    #[wasm_bindgen(getter)]
    pub fn bytes(&self) -> usize {
        self.receipt.bytes
    }

    pub fn next_chunk(&mut self) -> Result<Option<Uint8Array>> {
        if self.next == self.receipt.count() {
            return Ok(None);
        }
        let bytes = self.receipt.chunk(&self.io, self.next)?;
        self.next += 1;
        Ok(Some(bytes))
    }
}

#[wasm_bindgen]
pub fn export_archive(io: Io, target: &str) -> Result<Archive> {
    let head = pin(&io, "head")?.ok_or(JsValue::NULL)?;
    let generation = target.parse::<u64>().map_err(|_| JsValue::NULL)?;
    if generation == 0 || generation > head.generation {
        return Err(JsValue::NULL);
    }
    let receipt = pin(&io, &format!("pin/{generation}"))?.ok_or(JsValue::NULL)?;
    if receipt.generation != generation {
        return Err(JsValue::NULL);
    }
    receipt.verify_stored(&io)?;
    Ok(Archive {
        io,
        receipt,
        next: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_includes_sqlite_pages_and_metadata() {
        let chunks = MAX.div_ceil(CHUNK);
        assert_eq!(chunks, 2048);
        assert_eq!(DAILY_CHUNKS / chunks, 8);
        let boundary = STORAGE_LIMIT - (MAX + chunks * 4096 + 65536) as f64;
        assert!(fits_storage(boundary, chunks));
        assert!(!fits_storage(boundary + 1.0, chunks));
        assert!(!fits_storage(f64::NAN, chunks));
    }
}
