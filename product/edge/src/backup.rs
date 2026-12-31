use crate::transport::{Io, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

const CHUNK: usize = 64 * 1024;
const MAX: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub generation: u64,
    pub sha256: String,
    pub bytes: usize,
    lease: String,
    expires_at: i64,
}

impl Receipt {
    fn verify(&self, bytes: &[u8]) -> Result<()> {
        if self.bytes == bytes.len() && self.sha256 == format!("{:x}", Sha256::digest(bytes)) {
            Ok(())
        } else {
            Err(JsValue::NULL)
        }
    }

    fn key(&self, n: usize) -> String {
        format!("archive/{}/{n}", self.lease)
    }

    pub fn read(&self, io: &Io) -> Result<Vec<u8>> {
        if !(1..=MAX).contains(&self.bytes) {
            return Err(JsValue::NULL);
        }
        let mut data = Vec::with_capacity(self.bytes);
        for n in 0..self.bytes.div_ceil(CHUNK) {
            let piece = io.chunk(&self.key(n))?;
            if piece.length() as usize != CHUNK.min(self.bytes - data.len()) {
                return Err(JsValue::NULL);
            }
            data.extend(piece.to_vec());
        }
        self.verify(&data)?;
        Ok(data)
    }

    async fn publish(&self, io: &Io, data: &[u8]) -> Result<()> {
        self.verify(data)?;
        for (i, piece) in data.chunks(CHUNK).enumerate() {
            io.append(&self.key(i), piece)?;
        }
        io.sync().await?;
        self.read(io)?;
        io.frozen(&self.lease).await?;
        let key = format!("pin/{}", self.generation);
        if io.read(&key)?.is_some() || io.ms() >= self.expires_at {
            return Err(JsValue::NULL);
        }
        let value = serde_json::to_string(self).map_err(|_| JsValue::NULL)?;
        io.publish(&key, &value)?;
        io.sync().await?;
        if io.read("head")?.as_deref() != Some(&value) || io.read(&key)?.as_deref() != Some(&value)
        {
            return Err(JsValue::NULL);
        }
        Ok(())
    }
}

pub fn pin(io: &Io, key: &str) -> Result<Option<Receipt>> {
    io.read(key)?
        .map(|s| serde_json::from_str(&s).map_err(|_| JsValue::NULL))
        .transpose()
}

impl Io {
    async fn runtime(
        &self,
        method: &str,
        path: &str,
        lease: &str,
        body: Option<Value>,
        until: i64,
        max: usize,
    ) -> Result<Vec<u8>> {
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
        let receipt: Receipt = serde_json::from_slice(&response).map_err(|_| JsValue::NULL)?;
        if receipt.lease != lease
            || receipt.generation != generation
            || receipt.expires_at != expires
            || !(1..=MAX).contains(&receipt.bytes)
        {
            return Err(JsValue::NULL);
        }
        if self.storage_bytes() > 800_000_000.0 {
            return Err(JsValue::NULL);
        }
        let bytes = self
            .runtime(
                "GET",
                "archive",
                lease,
                None,
                expires - 25_000,
                receipt.bytes,
            )
            .await?;
        receipt.publish(self, &bytes).await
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
pub fn export_archive(io: &Io, target: &str) -> Result<Vec<u8>> {
    let head = pin(io, "head")?.ok_or(JsValue::NULL)?;
    if target == "head" {
        return Ok(
            json!({"generation":head.generation,"sha256":head.sha256,"bytes":head.bytes})
                .to_string()
                .into_bytes(),
        );
    }
    let generation = target.parse::<u64>().map_err(|_| JsValue::NULL)?;
    if generation == 0 || generation > head.generation {
        return Err(JsValue::NULL);
    }
    let receipt = pin(io, &format!("pin/{generation}"))?.ok_or(JsValue::NULL)?;
    if receipt.generation != generation {
        return Err(JsValue::NULL);
    }
    receipt.read(io)
}
