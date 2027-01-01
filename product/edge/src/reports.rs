//! Read through the existing background admission without starting or extending Home.
use crate::{
    boat::Machine,
    lifecycle::Controller,
    transport::{Io, Reply, Result},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use omb_home::health::{parse_box, parse_health};
use serde_json::json;
use sha2::{Digest, Sha256};
use wasm_bindgen::JsValue;

impl Io {
    // The pinned client only exposes box_report. Sign the newer fixed GET
    // using the same v1 encoding, without accepting a caller-supplied target.
    async fn isolation(&self, until: i64) -> Result<Reply> {
        let path = "/api/cloud/isolation";
        let at = self.ms() / 1000;
        let nonce = self.nonce();
        let hash = URL_SAFE_NO_PAD.encode(Sha256::digest([]));
        let secret = self.setting("OMB_CLOUD_BOOTSTRAP_SECRET");
        let mut mac =
            Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| JsValue::NULL)?;
        mac.update(format!("v1\n{at}\n{nonce}\nGET\n{path}\n{hash}").as_bytes());
        let tag = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        self.call(
            &format!("{}{path}", self.setting("BOAT_ORIGIN")),
            json!({"method":"GET","headers":{
                "accept":"application/json",
                "x-omb-cloud-timestamp":at.to_string(), "x-omb-cloud-nonce":nonce,
                "x-omb-cloud-signature":format!("v1={tag}"),
                "cookie":format!("_port_auth={}",self.setting("BOAT_PORT_AUTH")),
                "x-omb-runtime":self.setting("RUNTIME_TOKEN"),
            }}),
            until,
            65536,
        )
        .await
    }

    pub async fn live_reports(&self, controller: &Controller) -> Result<String> {
        let until = self.ms() + 4000;
        let check = || {
            if self.ms() >= until || !controller.link_available(self)? {
                return Err(JsValue::NULL);
            }
            Ok(())
        };
        // A persisted Awake can outlive a provider auto-stop.
        if !matches!(self.machine(until).await?, Machine::Ready { expires } if expires > self.ms())
        {
            return Ok(json!({"status":"asleep"}).to_string());
        }
        check()?;
        let power = self.power(until).await?;
        if power.sleeping {
            return Ok(json!({"status":"asleep"}).to_string());
        }
        check()?;
        let r = self.app(self.signed(|s, at| s.health(at))?, until).await?;
        let health = parse_health(r.status, &r.body).map_err(|_| JsValue::NULL)?;
        check()?;
        let mut r = self.isolation(until).await?;
        if matches!(r.status, 404 | 405) {
            check()?;
            r = self
                .app(self.signed(|s, at| s.box_report(at))?, until)
                .await?;
        }
        let isolation = parse_box(r.status, &r.body).map_err(|_| JsValue::NULL)?;
        check()?;
        // Never forward free-form busy reasons, failed check names or diagnostics.
        Ok(json!({
            "status":"awake", "disk":health.disk, "clock":health.clock,
            "box":isolation.kind, "checks":isolation.checks, "seccomp":isolation.hardening.seccomp,
            "power":{"idle":power.idle,"busy":power.busy.len(),"nextDueAt":power.next_due_at}
        })
        .to_string())
    }
}
