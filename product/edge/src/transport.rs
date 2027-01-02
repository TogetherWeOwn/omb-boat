use crate::boat::{self, Machine};
use js_sys::{Array, Uint8Array};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

pub type Result<T> = std::result::Result<T, JsValue>;

#[wasm_bindgen]
extern "C" {
    pub type Io;
    #[wasm_bindgen(method, catch)]
    pub async fn check_passkey(
        this: &Io,
        x: &str,
        y: &str,
        signature: Option<Vec<u8>>,
        message: Option<Vec<u8>>,
    ) -> Result<bool>;
    #[wasm_bindgen(method)]
    pub fn pairing_link(this: &Io, value: &str) -> Option<String>;
    #[wasm_bindgen(method)]
    pub fn storage_bytes(this: &Io) -> f64;
    #[wasm_bindgen(method, catch)]
    pub fn chunk(this: &Io, key: &str) -> Result<JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn stage(this: &Io, index: usize, bytes: &Uint8Array) -> Result<()>;
    #[wasm_bindgen(method, catch)]
    pub fn publish(this: &Io, key: &str, receipt: &str, first: usize, end: usize) -> Result<()>;
    #[wasm_bindgen(method, catch)]
    pub fn confirm_resume(this: &Io, request: &str, accepted: &str) -> Result<()>;
    #[wasm_bindgen(method, catch)]
    pub fn commit_activation(
        this: &Io,
        previous: &str,
        id: &str,
        receipt: &str,
        initial_state: &str,
    ) -> Result<()>;
    #[wasm_bindgen(method, catch)]
    pub async fn download(
        this: &Io,
        url: &str,
        options: &str,
        timeout: f64,
        expected: usize,
    ) -> Result<JsValue>;
    pub type Download;
    #[wasm_bindgen(method, catch)]
    pub async fn take(this: &Download, size: usize) -> Result<JsValue>;
    #[wasm_bindgen(method)]
    pub fn close(this: &Download);
    #[wasm_bindgen(method, catch)]
    pub async fn alarm_time(this: &Io) -> Result<JsValue>;
    #[wasm_bindgen(method)]
    pub fn nonce(this: &Io) -> String;
    #[wasm_bindgen(method)]
    pub fn abort_link_sync(this: &Io) -> bool;
    #[wasm_bindgen(method)]
    pub fn abort_browser_streams(this: &Io) -> bool;
    #[wasm_bindgen(method)]
    pub fn abort_event_streams(this: &Io) -> bool;
    #[wasm_bindgen(method)]
    pub async fn delay(this: &Io, ms: u32);
    #[wasm_bindgen(method)]
    pub fn now(this: &Io) -> f64;
    #[wasm_bindgen(method)]
    pub fn external_wake_failed(this: &Io);
    #[wasm_bindgen(method)]
    pub fn setting(this: &Io, name: &str) -> String;
    #[wasm_bindgen(method, catch)]
    pub fn read(this: &Io, key: &str) -> Result<Option<String>>;
    #[wasm_bindgen(method, catch)]
    pub fn write(this: &Io, key: &str, value: &str) -> Result<()>;
    #[wasm_bindgen(method, catch)]
    pub async fn sync(this: &Io) -> Result<JsValue>;
    #[wasm_bindgen(method, catch)]
    pub async fn arm(this: &Io, at: f64) -> Result<JsValue>;
    #[wasm_bindgen(method, catch)]
    async fn exchange(
        this: &Io,
        url: &str,
        options: &str,
        timeout: f64,
        max: u32,
    ) -> Result<JsValue>;
}

pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub cookies: Vec<String>,
}

impl Io {
    pub fn ms(&self) -> i64 {
        self.now() as i64
    }

    pub async fn call(&self, url: &str, options: Value, until: i64, max: u32) -> Result<Reply> {
        let start = self.ms();
        if start >= until {
            return Err(JsValue::NULL);
        }
        let reply = Array::from(
            &self
                .exchange(url, &options.to_string(), (until - start) as f64, max)
                .await?,
        );
        let status = reply.get(0).as_f64().ok_or(JsValue::NULL)? as u16;
        let body = Uint8Array::new(&reply.get(1)).to_vec();
        if !(start..until).contains(&self.ms()) || body.len() > max as usize {
            return Err(JsValue::NULL);
        }
        let cookies = Array::from(&reply.get(2))
            .iter()
            .filter_map(|v| v.as_string())
            .collect();
        Ok(Reply {
            status,
            body,
            cookies,
        })
    }

    pub async fn boat(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        until: i64,
    ) -> Result<Reply> {
        let target = if path == "/limits" {
            path.to_owned()
        } else {
            format!("/sandboxes/{}{path}", self.setting("BOAT_MACHINE_ID"))
        };
        let mut options = json!({"method":method,"headers":{
            "authorization":format!("Bearer {}",self.setting("BOAT_API_KEY")),
            "content-type":"application/json"}});
        if let Some(data) = body {
            options["body"] = Value::String(data.to_string());
        }
        self.call(
            &format!("https://boat.dev/api/v1{target}"),
            options,
            until.min(self.ms() + 6000),
            if method == "POST" && path == "/resume" {
                0
            } else {
                256 * 1024
            },
        )
        .await
    }

    pub async fn machine(&self, until: i64) -> Result<Machine> {
        let r = self.boat("GET", "", None, until).await?;
        if r.status != 200 {
            return Err(JsValue::NULL);
        }
        boat::inspect(
            &r.body,
            &self.setting("BOAT_MACHINE_ID"),
            &self.setting("BOAT_ORIGIN"),
        )
        .ok_or(JsValue::NULL)
    }

    pub async fn capacity(&self, resume: bool, until: i64) -> Result<()> {
        let r = self
            .boat("GET", "/limits", None, until.min(self.ms() + 3000))
            .await?;
        if r.status == 200 && boat::included(&r.body, self.ms(), resume) {
            Ok(())
        } else {
            Err(JsValue::NULL)
        }
    }
}
