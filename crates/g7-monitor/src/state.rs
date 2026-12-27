//! Shared application state.
//!
//! Collectors run on plain OS threads and publish into a single `live` JSON
//! document that the HTTP handlers read, so a request never blocks on hardware.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use rusqlite::Connection;
use serde_json::Value;

use crate::config::Config;
use crate::detect::Devices;
use crate::notify::Notifier;
use crate::settings::Settings;

pub struct App {
    pub cfg: Arc<Config>,
    pub devices: Devices,
    /// Single writer (collectors), many readers (request handlers).
    pub db: Mutex<Connection>,
    pub settings: RwLock<Settings>,
    /// Everything the collectors last measured, keyed by section name.
    pub live: RwLock<Value>,
    /// Energy accumulated since the last database flush (kWh).
    pub pending_kwh: Mutex<f64>,
    /// Last known HDD SMART payload, kept across restarts via `settings`.
    pub smart_cache: Mutex<HashMap<String, Value>>,
    /// Alert dispatcher state: which alerts are firing and when each was last
    /// pushed, plus the outcome of the last delivery attempt.
    pub notifier: Mutex<Notifier>,
}

impl App {
    pub fn live_set(&self, section: &str, value: Value) {
        if let Ok(mut l) = self.live.write() {
            if !l.is_object() {
                *l = serde_json::json!({});
            }
            if let Some(o) = l.as_object_mut() {
                o.insert(section.to_string(), value);
            }
        }
    }

    pub fn live_num(&self, section: &str, key: &str) -> Option<f64> {
        self.live.read().ok()?.get(section)?.get(key)?.as_f64()
    }

    pub fn live_val(&self, section: &str, key: &str) -> Option<Value> {
        self.live.read().ok()?.get(section)?.get(key).cloned()
    }

    pub fn live_str(&self, section: &str, key: &str) -> Option<String> {
        Some(self.live_val(section, key)?.as_str()?.to_string())
    }

    /// `{ "ts": .., "ok": .., "message": .. }` of the last webhook attempt.
    pub fn last_notification(&self) -> Value {
        self.notifier
            .lock()
            .map(|n| n.last_json())
            .unwrap_or(Value::Null)
    }

    pub fn settings_snapshot(&self) -> Settings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }
}
