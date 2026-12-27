//! Persisted dashboard settings (SQLite `settings` table).
//!
//! Everything the user can tune from the Web UI / TUI lives here: the
//! electricity pricing model (with its display currency), the adapter
//! efficiency factor, the platform power baseline, the alert thresholds and the
//! push-notification webhook.
//!
//! The database schema never changes: every setting is one `key,value` row, so
//! a database written by an older release keeps working and simply gains the
//! new keys with their safe defaults.

use std::collections::HashMap;

use rusqlite::Connection;
use serde_json::{json, Value};

use crate::alerts::Thresholds;
use crate::notify::{mask_webhook_url, validate_webhook_url};
use crate::pricing::EVN_DEFAULT_TIERS_VND;

pub const DEFAULT_PLATFORM_BASE_W: f64 = 6.0;
pub const PLATFORM_BASE_W_MIN: f64 = 0.0;
pub const PLATFORM_BASE_W_MAX: f64 = 50.0;

/// Longest accepted ISO-4217 style currency code (`USD`, `VND`, `EUR`, ...).
pub const CURRENCY_CODE_MAX: usize = 8;
/// Longest accepted currency symbol (`VND`, `$`, `€`, `£`, ...).
pub const CURRENCY_SYMBOL_MAX: usize = 8;
pub const DEFAULT_CURRENCY_CODE: &str = "VND";
pub const DEFAULT_CURRENCY_SYMBOL: &str = "VND";
pub const DEFAULT_PRESET: &str = "evn_vn";
/// Electricity presets offered by the dashboard.
pub const PRESETS: [&str; 6] = ["evn_vn", "fixed_vn", "us_avg", "eu_avg", "uk_cap", "custom"];
pub const WEBHOOK_TYPES: [&str; 4] = ["discord", "telegram", "ntfy", "generic"];

pub const ALERT_CPU_TEMP_DEFAULT_C: f64 = 80.0;
pub const ALERT_GPU_TEMP_DEFAULT_C: f64 = 80.0;
pub const ALERT_DISK_DEFAULT_PCT: f64 = 85.0;
pub const ALERT_COOLDOWN_DEFAULT_MINS: u32 = 15;
pub const ALERT_TEMP_MIN_C: f64 = 40.0;
pub const ALERT_TEMP_MAX_C: f64 = 105.0;
pub const ALERT_DISK_MIN_PCT: f64 = 50.0;
pub const ALERT_DISK_MAX_PCT: f64 = 99.0;
pub const ALERT_COOLDOWN_MIN_MINS: u32 = 1;
pub const ALERT_COOLDOWN_MAX_MINS: u32 = 1440;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `evn` (6-tier Vietnamese retail tariff) or `fixed` (flat rate/kWh).
    pub pricing_mode: String,
    /// Flat rate per kWh, expressed in the configured currency (VND by default).
    pub fixed_rate_vnd: f64,
    pub evn_vat_pct: f64,
    /// `progressive` (walk all tiers) or `marginal` (single tier for all kWh).
    pub evn_mode: String,
    pub evn_marginal_tier: i64,
    /// Tier prices per kWh, in the configured currency.
    pub evn_tiers_vnd: Vec<f64>,
    /// Wall-plug vs. DC-side efficiency factor of the power adapter.
    pub adapter_factor: f64,
    /// Watts of platform overhead (PCH, VRM, fans, SSD, wifi) added when the
    /// hardware `psys` power domain cannot be read. User calibratable.
    pub platform_base_w: f64,
    /// ISO-4217 style code used in exports and by `g7-stats` (`VND`, `USD`, ...).
    pub currency_code: String,
    /// Display symbol (`VND`, `$`, `€`, `£`, ...).
    pub currency_symbol: String,
    /// Decimals shown for money (0 for VND/JPY/KRW, 2 for USD/EUR/GBP).
    pub currency_decimals: u8,
    /// Pricing preset the values above came from (`evn_vn`, `us_avg`, ...).
    pub preset: String,
    pub alert_cpu_temp_c: f64,
    pub alert_gpu_temp_c: f64,
    pub alert_disk_pct: f64,
    pub alert_cooldown_mins: u32,
    pub webhook_enabled: bool,
    /// `discord`, `telegram`, `ntfy` or `generic`.
    pub webhook_type: String,
    /// Stored raw in SQLite, never echoed back raw by the API.
    pub webhook_url: String,
    pub telegram_chat_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            pricing_mode: "evn".into(),
            fixed_rate_vnd: 3500.0,
            evn_vat_pct: 8.0,
            evn_mode: "marginal".into(),
            evn_marginal_tier: 5,
            evn_tiers_vnd: EVN_DEFAULT_TIERS_VND.to_vec(),
            adapter_factor: 1.15,
            platform_base_w: DEFAULT_PLATFORM_BASE_W,
            currency_code: DEFAULT_CURRENCY_CODE.into(),
            currency_symbol: DEFAULT_CURRENCY_SYMBOL.into(),
            currency_decimals: 0,
            preset: DEFAULT_PRESET.into(),
            alert_cpu_temp_c: ALERT_CPU_TEMP_DEFAULT_C,
            alert_gpu_temp_c: ALERT_GPU_TEMP_DEFAULT_C,
            alert_disk_pct: ALERT_DISK_DEFAULT_PCT,
            alert_cooldown_mins: ALERT_COOLDOWN_DEFAULT_MINS,
            webhook_enabled: false,
            webhook_type: "generic".into(),
            webhook_url: String::new(),
            telegram_chat_id: String::new(),
        }
    }
}

/// Coerce a user supplied platform baseline into the supported range.
pub fn clamp_platform_base_w(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(PLATFORM_BASE_W_MIN, PLATFORM_BASE_W_MAX))
}

/// A currency code is 1..=8 ASCII uppercase letters (`USD`, `VND`, `EUR`).
pub fn sanitize_currency_code(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() || v.len() > CURRENCY_CODE_MAX {
        return None;
    }
    if !v.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    Some(v.to_string())
}

/// A symbol is at most 8 characters and may not contain control characters.
pub fn sanitize_currency_symbol(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() || v.chars().count() > CURRENCY_SYMBOL_MAX {
        return None;
    }
    if v.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(v.to_string())
}

pub fn sanitize_preset(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    PRESETS.iter().find(|p| **p == v).map(|p| p.to_string())
}

pub fn sanitize_webhook_type(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    WEBHOOK_TYPES.iter().find(|t| **t == v).map(|t| t.to_string())
}

pub fn clamp_decimals(value: i64) -> Option<u8> {
    if (0..=4).contains(&value) {
        Some(value as u8)
    } else {
        None
    }
}

pub fn clamp_alert_temp(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(ALERT_TEMP_MIN_C, ALERT_TEMP_MAX_C))
}

pub fn clamp_alert_disk_pct(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(ALERT_DISK_MIN_PCT, ALERT_DISK_MAX_PCT))
}

pub fn clamp_alert_cooldown(value: i64) -> Option<u32> {
    if (ALERT_COOLDOWN_MIN_MINS as i64..=ALERT_COOLDOWN_MAX_MINS as i64).contains(&value) {
        Some(value as u32)
    } else {
        None
    }
}

impl Settings {
    pub fn tier_rate(&self, index: usize) -> f64 {
        self.evn_tiers_vnd.get(index).copied().unwrap_or(0.0)
    }

    /// Alert thresholds in the shape the rule engine expects.
    pub fn thresholds(&self) -> Thresholds {
        Thresholds {
            cpu_temp_c: self.alert_cpu_temp_c,
            gpu_temp_c: self.alert_gpu_temp_c,
            disk_pct: self.alert_disk_pct,
        }
        .sanitized()
    }

    /// True when a usable webhook URL is stored (the URL itself stays secret).
    pub fn webhook_configured(&self) -> bool {
        !self.webhook_url.is_empty() && validate_webhook_url(&self.webhook_url).is_ok()
    }

    pub fn webhook_url_masked(&self) -> String {
        if self.webhook_url.is_empty() {
            String::new()
        } else {
            mask_webhook_url(&self.webhook_url)
        }
    }

    /// Apply one of the offered presets; `custom` only relabels the settings.
    pub fn apply_preset(&mut self, name: &str) -> bool {
        match name {
            "evn_vn" => {
                self.currency_code = "VND".into();
                self.currency_symbol = "VND".into();
                self.currency_decimals = 0;
                self.pricing_mode = "evn".into();
                self.evn_tiers_vnd = EVN_DEFAULT_TIERS_VND.to_vec();
                // a flat VND rate is still required as a fallback, so undo a
                // foreign-pricing preset (which sets e.g. 0.17 USD/kWh)
                self.fixed_rate_vnd = 3500.0;
            }
            "fixed_vn" => {
                self.currency_code = "VND".into();
                self.currency_symbol = "VND".into();
                self.currency_decimals = 0;
                self.pricing_mode = "fixed".into();
                self.fixed_rate_vnd = 3500.0;
            }
            "us_avg" => self.apply_flat_currency("USD", "$", 2, 0.17),
            "eu_avg" => self.apply_flat_currency("EUR", "€", 2, 0.30),
            "uk_cap" => self.apply_flat_currency("GBP", "£", 2, 0.26),
            _ => {
                // `custom` keeps the numbers the operator already tuned
                self.preset = "custom".into();
                return true;
            }
        }
        self.preset = name.to_string();
        true
    }

    fn apply_flat_currency(&mut self, code: &str, symbol: &str, decimals: u8, rate: f64) {
        self.currency_code = code.to_string();
        self.currency_symbol = symbol.to_string();
        self.currency_decimals = decimals;
        self.pricing_mode = "fixed".into();
        self.fixed_rate_vnd = rate;
    }

    pub fn to_json(&self) -> Value {
        json!({
            "pricing_mode": self.pricing_mode,
            "fixed_rate_vnd": self.fixed_rate_vnd,
            "evn_vat_pct": self.evn_vat_pct,
            "evn_mode": self.evn_mode,
            "evn_marginal_tier": self.evn_marginal_tier,
            "evn_tiers_vnd": self.evn_tiers_vnd,
            "adapter_factor": self.adapter_factor,
            "platform_base_w": self.platform_base_w,
            "currency_code": self.currency_code,
            "currency_symbol": self.currency_symbol,
            "currency_decimals": self.currency_decimals,
            "preset": self.preset,
            "fixed_rate": self.fixed_rate_vnd,
            "tiers": self.evn_tiers_vnd,
            "alert_cpu_temp_c": self.alert_cpu_temp_c,
            "alert_gpu_temp_c": self.alert_gpu_temp_c,
            "alert_disk_pct": self.alert_disk_pct,
            "alert_cooldown_mins": self.alert_cooldown_mins,
            "webhook_enabled": self.webhook_enabled,
            "webhook_type": self.webhook_type,
            "webhook_configured": self.webhook_configured(),
            "webhook_url_masked": self.webhook_url_masked(),
            "telegram_chat_id": self.telegram_chat_id,
        })
    }

    /// Human readable pricing summary (English, shown in the Web UI and `g7-stats`).
    pub fn rate_desc(&self) -> String {
        let d = self.currency_decimals as usize;
        let amount = |v: f64| format!("{:.1$}", v, d);
        if self.pricing_mode == "fixed" {
            return format!(
                "Fixed rate {} {}/kWh",
                amount(self.fixed_rate_vnd),
                self.currency_code
            );
        }
        if self.evn_mode == "progressive" {
            format!("EVN progressive 6 tiers + {:.0}% VAT", self.evn_vat_pct)
        } else {
            let idx = (self.evn_marginal_tier.clamp(1, 6) - 1) as usize;
            format!(
                "EVN tier {} ({} {}/kWh) + {:.0}% VAT",
                self.evn_marginal_tier,
                amount(self.tier_rate(idx)),
                self.currency_code,
                self.evn_vat_pct
            )
        }
    }

    pub fn load(conn: &Connection) -> Settings {
        let mut s = Settings::default();
        let mut map: HashMap<String, String> = HashMap::new();
        if let Ok(mut st) = conn.prepare("SELECT key, value FROM settings") {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    map.insert(row.0, row.1);
                }
            }
        }
        if let Some(v) = map.get("pricing_mode") {
            if v == "fixed" || v == "evn" {
                s.pricing_mode = v.clone();
            }
        }
        if let Some(v) = map.get("fixed_rate_vnd").and_then(|v| v.parse().ok()) {
            if v > 0.0 && v < 1_000_000.0 {
                s.fixed_rate_vnd = v;
            }
        }
        // `fixed_rate` / `tiers` are the currency-aware aliases of the two keys
        // above; read them only when the legacy key is missing.
        if !map.contains_key("fixed_rate_vnd") {
            if let Some(v) = map.get("fixed_rate").and_then(|v| v.parse().ok()) {
                if v > 0.0 && v < 1_000_000.0 {
                    s.fixed_rate_vnd = v;
                }
            }
        }
        if let Some(v) = map.get("evn_vat_pct").and_then(|v| v.parse().ok()) {
            if (0.0..=100.0).contains(&v) {
                s.evn_vat_pct = v;
            }
        }
        if let Some(v) = map.get("evn_mode") {
            if v == "progressive" || v == "marginal" {
                s.evn_mode = v.clone();
            }
        }
        if let Some(v) = map.get("evn_marginal_tier").and_then(|v| v.parse::<i64>().ok()) {
            s.evn_marginal_tier = v.clamp(1, 6);
        }
        let tiers_key = if map.contains_key("evn_tiers_vnd") {
            "evn_tiers_vnd"
        } else {
            "tiers"
        };
        if let Some(v) = map
            .get(tiers_key)
            .and_then(|v| serde_json::from_str::<Vec<f64>>(v).ok())
        {
            if v.len() == 6 && v.iter().all(|x| x.is_finite() && *x > 0.0) {
                s.evn_tiers_vnd = v;
            }
        }
        if let Some(v) = map.get("adapter_factor").and_then(|v| v.parse::<f64>().ok()) {
            if v > 0.1 && v < 10.0 {
                s.adapter_factor = v;
            }
        }
        if let Some(v) = map.get("platform_base_w").and_then(|v| v.parse::<f64>().ok()) {
            if let Some(v) = clamp_platform_base_w(v) {
                s.platform_base_w = v;
            }
        }
        if let Some(v) = map.get("currency_code").and_then(|v| sanitize_currency_code(v)) {
            s.currency_code = v;
        }
        if let Some(v) = map.get("currency_symbol").and_then(|v| sanitize_currency_symbol(v)) {
            s.currency_symbol = v;
        }
        if let Some(v) = map
            .get("currency_decimals")
            .and_then(|v| v.parse::<i64>().ok())
            .and_then(clamp_decimals)
        {
            s.currency_decimals = v;
        }
        if let Some(v) = map.get("preset").and_then(|v| sanitize_preset(v)) {
            s.preset = v;
        }
        if let Some(v) = map.get("alert_cpu_temp_c").and_then(|v| v.parse::<f64>().ok()) {
            if let Some(v) = clamp_alert_temp(v) {
                s.alert_cpu_temp_c = v;
            }
        }
        if let Some(v) = map.get("alert_gpu_temp_c").and_then(|v| v.parse::<f64>().ok()) {
            if let Some(v) = clamp_alert_temp(v) {
                s.alert_gpu_temp_c = v;
            }
        }
        if let Some(v) = map.get("alert_disk_pct").and_then(|v| v.parse::<f64>().ok()) {
            if let Some(v) = clamp_alert_disk_pct(v) {
                s.alert_disk_pct = v;
            }
        }
        if let Some(v) = map.get("alert_cooldown_mins").and_then(|v| v.parse::<i64>().ok()) {
            if let Some(v) = clamp_alert_cooldown(v) {
                s.alert_cooldown_mins = v;
            }
        }
        if let Some(v) = map.get("webhook_enabled").and_then(|v| parse_bool(v)) {
            s.webhook_enabled = v;
        }
        if let Some(v) = map.get("webhook_type").and_then(|v| sanitize_webhook_type(v)) {
            s.webhook_type = v;
        }
        if let Some(v) = map.get("webhook_url") {
            if validate_webhook_url(v).is_ok() {
                s.webhook_url = v.trim().to_string();
            }
        }
        if let Some(v) = map.get("telegram_chat_id") {
            s.telegram_chat_id = sanitize_chat_id(v);
        }
        s
    }

    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("pricing_mode", self.pricing_mode.clone()),
            ("fixed_rate_vnd", format!("{}", self.fixed_rate_vnd)),
            ("fixed_rate", format!("{}", self.fixed_rate_vnd)),
            ("evn_vat_pct", format!("{}", self.evn_vat_pct)),
            ("evn_mode", self.evn_mode.clone()),
            ("evn_marginal_tier", format!("{}", self.evn_marginal_tier)),
            (
                "evn_tiers_vnd",
                serde_json::to_string(&self.evn_tiers_vnd).unwrap_or_default(),
            ),
            (
                "tiers",
                serde_json::to_string(&self.evn_tiers_vnd).unwrap_or_default(),
            ),
            ("adapter_factor", format!("{}", self.adapter_factor)),
            ("platform_base_w", format!("{}", self.platform_base_w)),
            ("currency_code", self.currency_code.clone()),
            ("currency_symbol", self.currency_symbol.clone()),
            ("currency_decimals", format!("{}", self.currency_decimals)),
            ("preset", self.preset.clone()),
            ("alert_cpu_temp_c", format!("{}", self.alert_cpu_temp_c)),
            ("alert_gpu_temp_c", format!("{}", self.alert_gpu_temp_c)),
            ("alert_disk_pct", format!("{}", self.alert_disk_pct)),
            (
                "alert_cooldown_mins",
                format!("{}", self.alert_cooldown_mins),
            ),
            (
                "webhook_enabled",
                if self.webhook_enabled { "true" } else { "false" }.to_string(),
            ),
            ("webhook_type", self.webhook_type.clone()),
            ("webhook_url", self.webhook_url.clone()),
            ("telegram_chat_id", self.telegram_chat_id.clone()),
        ]
    }

    /// Write every setting; used after a validated patch.
    pub fn save(&self, conn: &Connection) -> rusqlite::Result<()> {
        for (k, v) in self.pairs() {
            save_setting(conn, k, v)?;
        }
        Ok(())
    }

    /// Insert defaults without overwriting values the operator already tuned.
    pub fn save_defaults(&self, conn: &Connection) -> rusqlite::Result<()> {
        for (k, v) in self.pairs() {
            conn.execute(
                "INSERT OR IGNORE INTO settings(key,value) VALUES(?1,?2)",
                rusqlite::params![k, v],
            )?;
        }
        Ok(())
    }

    /// Apply a JSON patch from `POST /api/settings`.
    ///
    /// Returns the names of the fields that changed. Unknown or invalid values
    /// are ignored instead of failing the whole request.
    pub fn apply_patch(&mut self, body: &Value) -> Vec<String> {
        let mut changed: Vec<String> = Vec::new();
        let preset_given = body.get("preset").and_then(|v| v.as_str()).and_then(sanitize_preset);
        if let Some(p) = preset_given.clone() {
            if self.preset != p || p != "custom" {
                self.apply_preset(&p);
            }
            changed.push("preset".into());
        }
        if let Some(v) = body.get("pricing_mode").and_then(|v| v.as_str()) {
            if v == "fixed" || v == "evn" {
                if self.pricing_mode != v {
                    self.pricing_mode = v.to_string();
                }
                changed.push("pricing_mode".into());
            }
        }
        if let Some(v) = body.get("fixed_rate_vnd").and_then(|v| v.as_f64()) {
            if v > 0.0 && v < 1_000_000.0 {
                self.fixed_rate_vnd = v;
                changed.push("fixed_rate_vnd".into());
            }
        }
        if let Some(v) = body.get("fixed_rate").and_then(|v| v.as_f64()) {
            if v > 0.0 && v < 1_000_000.0 {
                self.fixed_rate_vnd = v;
                changed.push("fixed_rate".into());
            }
        }
        if let Some(v) = body.get("evn_vat_pct").and_then(|v| v.as_f64()) {
            if (0.0..=100.0).contains(&v) {
                self.evn_vat_pct = v;
                changed.push("evn_vat_pct".into());
            }
        }
        if let Some(v) = body.get("evn_mode").and_then(|v| v.as_str()) {
            if v == "progressive" || v == "marginal" {
                self.evn_mode = v.to_string();
                changed.push("evn_mode".into());
            }
        }
        if let Some(v) = body.get("evn_marginal_tier").and_then(|v| v.as_i64()) {
            self.evn_marginal_tier = v.clamp(1, 6);
            changed.push("evn_marginal_tier".into());
        }
        if let Some(arr) = body.get("evn_tiers_vnd").or_else(|| body.get("tiers")) {
            if let Ok(v) = serde_json::from_value::<Vec<f64>>(arr.clone()) {
                if v.len() == 6 && v.iter().all(|x| x.is_finite() && *x > 0.0 && *x < 100_000.0) {
                    self.evn_tiers_vnd = v;
                    changed.push("evn_tiers_vnd".into());
                    // a hand-edited tier table is no longer stock presets
                    if preset_given.is_none() {
                        self.preset = "custom".into();
                        changed.push("preset".into());
                    }
                }
            }
        }
        if (body.get("fixed_rate").is_some() || body.get("fixed_rate_vnd").is_some())
            && preset_given.is_none()
            && self.preset != "custom"
        {
            // a hand-edited rate is no longer a stock preset
            self.preset = "custom".into();
            changed.push("preset".into());
        }
        if let Some(v) = body.get("adapter_factor").and_then(|v| v.as_f64()) {
            if v > 0.1 && v < 10.0 {
                self.adapter_factor = v;
                changed.push("adapter_factor".into());
            }
        }
        if let Some(v) = body.get("platform_base_w").and_then(|v| v.as_f64()) {
            if let Some(v) = clamp_platform_base_w(v) {
                self.platform_base_w = v;
                changed.push("platform_base_w".into());
            }
        }
        if let Some(v) = body.get("currency_code").and_then(|v| v.as_str()) {
            if let Some(v) = sanitize_currency_code(v) {
                self.currency_code = v;
                changed.push("currency_code".into());
            }
        }
        if let Some(v) = body.get("currency_symbol").and_then(|v| v.as_str()) {
            if let Some(v) = sanitize_currency_symbol(v) {
                self.currency_symbol = v;
                changed.push("currency_symbol".into());
            }
        }
        if let Some(v) = body.get("currency_decimals").and_then(|v| v.as_i64()) {
            if let Some(v) = clamp_decimals(v) {
                self.currency_decimals = v;
                changed.push("currency_decimals".into());
            }
        }
        if let Some(v) = body.get("alert_cpu_temp_c").and_then(|v| v.as_f64()) {
            if let Some(v) = clamp_alert_temp(v) {
                self.alert_cpu_temp_c = v;
                changed.push("alert_cpu_temp_c".into());
            }
        }
        if let Some(v) = body.get("alert_gpu_temp_c").and_then(|v| v.as_f64()) {
            if let Some(v) = clamp_alert_temp(v) {
                self.alert_gpu_temp_c = v;
                changed.push("alert_gpu_temp_c".into());
            }
        }
        if let Some(v) = body.get("alert_disk_pct").and_then(|v| v.as_f64()) {
            if let Some(v) = clamp_alert_disk_pct(v) {
                self.alert_disk_pct = v;
                changed.push("alert_disk_pct".into());
            }
        }
        if let Some(v) = body.get("alert_cooldown_mins").and_then(|v| v.as_i64()) {
            if let Some(v) = clamp_alert_cooldown(v) {
                self.alert_cooldown_mins = v;
                changed.push("alert_cooldown_mins".into());
            }
        }
        if let Some(v) = body.get("webhook_enabled") {
            if let Some(v) = v.as_bool() {
                self.webhook_enabled = v;
                changed.push("webhook_enabled".into());
            }
        }
        if let Some(v) = body.get("webhook_type").and_then(|v| v.as_str()) {
            if let Some(v) = sanitize_webhook_type(v) {
                self.webhook_type = v;
                changed.push("webhook_type".into());
            }
        }
        // The masked URL the UI displays round-trips through the form: keep the
        // stored secret unless the operator really typed a new URL. An explicit
        // empty string clears it.
        if let Some(v) = body.get("webhook_url") {
            match v.as_str() {
                Some(raw) if raw.contains('•') => {}
                Some("") => {
                    if !self.webhook_url.is_empty() {
                        self.webhook_url.clear();
                        changed.push("webhook_url".into());
                    }
                }
                Some(raw) => {
                    if let Ok(url) = validate_webhook_url(raw) {
                        self.webhook_url = url;
                        changed.push("webhook_url".into());
                    }
                }
                None => {}
            }
        }
        if let Some(v) = body.get("telegram_chat_id").and_then(|v| v.as_str()) {
            let v = sanitize_chat_id(v);
            if self.telegram_chat_id != v {
                self.telegram_chat_id = v;
                changed.push("telegram_chat_id".into());
            }
        }
        changed
    }
}

/// Telegram chat ids are numeric (a leading `-` marks a group); anything else
/// is dropped so a crafted value can never reach the request body.
pub fn sanitize_chat_id(value: &str) -> String {
    let v = value.trim();
    let body = v.strip_prefix('-').unwrap_or(v);
    if body.is_empty() || body.len() > 32 || !body.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    v.to_string()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn save_setting(conn: &Connection, key: &str, value: String) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default();
        assert_eq!(s.pricing_mode, "evn");
        assert_eq!(s.evn_marginal_tier, 5);
        assert_eq!(s.evn_tiers_vnd.len(), 6);
        assert_eq!(s.platform_base_w, DEFAULT_PLATFORM_BASE_W);
        assert!(s.rate_desc().contains("EVN tier 5"));
        assert_eq!(s.currency_code, "VND");
        assert_eq!(s.currency_symbol, "VND");
        assert_eq!(s.currency_decimals, 0);
        assert_eq!(s.preset, "evn_vn");
        assert!(!s.webhook_configured());
        assert_eq!(s.webhook_url_masked(), "");
    }

    #[test]
    fn platform_base_w_persists_across_reload() {
        let conn = db::open_memory();
        db::migrate(&conn).expect("schema migration");
        let mut s = Settings::default();
        let changed = s.apply_patch(&json!({ "platform_base_w": 12.5 }));
        assert_eq!(changed, vec!["platform_base_w".to_string()]);
        s.save(&conn).unwrap();

        let reloaded = Settings::load(&conn);
        assert_eq!(reloaded.platform_base_w, 12.5);

        // and again after a second write, to prove the upsert path works
        let mut s2 = reloaded.clone();
        s2.apply_patch(&json!({ "platform_base_w": 3.25 }));
        s2.save(&conn).unwrap();
        assert_eq!(Settings::load(&conn).platform_base_w, 3.25);
    }

    #[test]
    fn platform_base_w_is_clamped_and_validated() {
        let mut s = Settings::default();
        s.apply_patch(&json!({ "platform_base_w": 999.0 }));
        assert_eq!(s.platform_base_w, PLATFORM_BASE_W_MAX);

        let mut s = Settings::default();
        s.apply_patch(&json!({ "platform_base_w": -4.0 }));
        assert_eq!(s.platform_base_w, PLATFORM_BASE_W_MIN);

        let mut s = Settings::default();
        s.apply_patch(&json!({ "platform_base_w": "nonsense" }));
        assert_eq!(s.platform_base_w, DEFAULT_PLATFORM_BASE_W, "invalid values are ignored");

        assert_eq!(clamp_platform_base_w(f64::NAN), None);
        assert_eq!(clamp_platform_base_w(50.0), Some(50.0));
    }

    #[test]
    fn defaults_do_not_overwrite_tuned_values() {
        let conn = db::open_memory();
        db::migrate(&conn).expect("schema migration");
        let mut s = Settings::default();
        s.platform_base_w = 9.0;
        s.pricing_mode = "fixed".into();
        s.save(&conn).unwrap();
        Settings::default().save_defaults(&conn).unwrap();
        let reloaded = Settings::load(&conn);
        assert_eq!(reloaded.platform_base_w, 9.0);
        assert_eq!(reloaded.pricing_mode, "fixed");
    }

    #[test]
    fn patch_rejects_out_of_range_fields() {
        let mut s = Settings::default();
        s.apply_patch(&json!({
            "pricing_mode": "market",
            "evn_marginal_tier": 42,
            "evn_vat_pct": 500.0,
            "adapter_factor": -1.0,
            "evn_tiers_vnd": [1.0, 2.0]
        }));
        assert_eq!(s.pricing_mode, "evn");
        assert_eq!(s.evn_marginal_tier, 6, "tier is clamped into 1..6");
        assert_eq!(s.evn_vat_pct, 8.0);
        assert_eq!(s.adapter_factor, 1.15);
        assert_eq!(s.evn_tiers_vnd.len(), 6, "a short tier array is ignored");
    }

    #[test]
    fn vnd_defaults_are_unchanged_by_the_currency_work() {
        let conn = db::open_memory();
        db::migrate(&conn).unwrap();
        Settings::default().save_defaults(&conn).unwrap();
        let s = Settings::load(&conn);
        assert_eq!(s.pricing_mode, "evn");
        assert_eq!(s.fixed_rate_vnd, 3500.0);
        assert_eq!(s.evn_tiers_vnd, EVN_DEFAULT_TIERS_VND.to_vec());
        assert_eq!(s.currency_code, "VND");
        assert_eq!(s.currency_decimals, 0);
    }

    #[test]
    fn currency_fields_are_validated() {
        assert_eq!(sanitize_currency_code("USD").as_deref(), Some("USD"));
        assert_eq!(sanitize_currency_code(" vnd "), None, "codes are uppercase");
        assert_eq!(sanitize_currency_code(""), None);
        assert_eq!(sanitize_currency_code("TOOLONGCODE"), None);
        assert_eq!(sanitize_currency_symbol("$").as_deref(), Some("$"));
        assert_eq!(sanitize_currency_symbol("€").as_deref(), Some("€"));
        assert_eq!(sanitize_currency_symbol("123456789"), None);
        assert_eq!(sanitize_currency_symbol("a\u{7}b"), None);
        assert_eq!(clamp_decimals(0), Some(0));
        assert_eq!(clamp_decimals(4), Some(4));
        assert_eq!(clamp_decimals(5), None);
        assert_eq!(clamp_decimals(-1), None);

        let mut s = Settings::default();
        s.apply_patch(&json!({ "currency_code": "usd", "currency_decimals": 9 }));
        assert_eq!(s.currency_code, "VND", "lowercase codes are rejected");
        assert_eq!(s.currency_decimals, 0, "out-of-range decimals are rejected");
    }

    #[test]
    fn preset_round_trip_restores_vnd_defaults() {
        let mut s = Settings::default();
        assert!(s.apply_preset("us_avg"));
        assert_eq!(s.currency_code, "USD");
        assert_eq!(s.currency_decimals, 2);

        assert!(s.apply_preset("evn_vn"));
        assert_eq!(s.currency_code, "VND");
        assert_eq!(s.currency_symbol, "VND");
        assert_eq!(s.currency_decimals, 0);
        assert_eq!(s.pricing_mode, "evn");
        assert_eq!(s.fixed_rate_vnd, 3500.0);
        assert_eq!(s.evn_tiers_vnd, EVN_DEFAULT_TIERS_VND.to_vec());
    }

    #[test]
    fn presets_switch_currency_and_rate_together() {
        let mut s = Settings::default();
        let changed = s.apply_patch(&json!({ "preset": "us_avg" }));
        assert!(changed.contains(&"preset".to_string()));
        assert_eq!(s.preset, "us_avg");
        assert_eq!(s.currency_code, "USD");
        assert_eq!(s.currency_symbol, "$");
        assert_eq!(s.currency_decimals, 2);
        assert_eq!(s.pricing_mode, "fixed");
        assert!((s.fixed_rate_vnd - 0.17).abs() < 1e-9);

        s.apply_patch(&json!({ "preset": "eu_avg" }));
        assert_eq!(s.currency_code, "EUR");
        assert_eq!(s.currency_symbol, "€");
        assert!((s.fixed_rate_vnd - 0.30).abs() < 1e-9);

        s.apply_patch(&json!({ "preset": "uk_cap" }));
        assert_eq!(s.currency_code, "GBP");
        assert!((s.fixed_rate_vnd - 0.26).abs() < 1e-9);

        s.apply_patch(&json!({ "preset": "fixed_vn" }));
        assert_eq!(s.currency_code, "VND");
        assert_eq!(s.currency_decimals, 0);
        assert_eq!(s.fixed_rate_vnd, 3500.0);

        // a hand-tuned rate drops out of the stock presets
        let mut s = Settings::default();
        s.apply_patch(&json!({ "fixed_rate_vnd": 3650.0 }));
        assert_eq!(s.preset, "custom");
        assert_eq!(s.fixed_rate_vnd, 3650.0);

        // unknown presets are ignored, `custom` never touches the numbers
        let mut s = Settings::default();
        s.apply_patch(&json!({ "preset": "martian" }));
        assert_eq!(s.preset, "evn_vn");
        s.apply_preset("custom");
        assert_eq!(s.preset, "custom");
        assert_eq!(s.fixed_rate_vnd, 3500.0);
    }

    #[test]
    fn currency_settings_survive_a_reload() {
        let conn = db::open_memory();
        db::migrate(&conn).unwrap();
        let mut s = Settings::default();
        s.apply_patch(&json!({
            "preset": "us_avg",
            "preset_extra": 1,
            "currency_symbol": "$",
            "alert_cpu_temp_c": 72.5,
            "alert_disk_pct": 90.0,
            "alert_cooldown_mins": 30,
            "webhook_enabled": true,
            "webhook_type": "ntfy",
            "webhook_url": "https://ntfy.example.com/g7home",
            "telegram_chat_id": "-100200300"
        }));
        s.save(&conn).unwrap();
        let r = Settings::load(&conn);
        assert_eq!(r.currency_code, "USD");
        assert_eq!(r.currency_symbol, "$");
        assert_eq!(r.currency_decimals, 2);
        assert_eq!(r.preset, "us_avg");
        assert!((r.fixed_rate_vnd - 0.17).abs() < 1e-9);
        assert_eq!(r.alert_cpu_temp_c, 72.5);
        assert_eq!(r.alert_disk_pct, 90.0);
        assert_eq!(r.alert_cooldown_mins, 30);
        assert!(r.webhook_enabled);
        assert_eq!(r.webhook_type, "ntfy");
        assert_eq!(r.webhook_url, "https://ntfy.example.com/g7home");
        assert_eq!(r.telegram_chat_id, "-100200300");
    }

    #[test]
    fn alert_thresholds_are_clamped() {
        let mut s = Settings::default();
        s.apply_patch(&json!({
            "alert_cpu_temp_c": 500.0,
            "alert_gpu_temp_c": 10.0,
            "alert_disk_pct": 120.0,
            "alert_cooldown_mins": 5000
        }));
        assert_eq!(s.alert_cpu_temp_c, ALERT_TEMP_MAX_C);
        assert_eq!(s.alert_gpu_temp_c, ALERT_TEMP_MIN_C);
        assert_eq!(s.alert_disk_pct, ALERT_DISK_MAX_PCT);
        assert_eq!(s.alert_cooldown_mins, ALERT_COOLDOWN_DEFAULT_MINS, "out of range is ignored");
        assert_eq!(clamp_alert_cooldown(1), Some(1));
        assert_eq!(clamp_alert_cooldown(1440), Some(1440));
        assert_eq!(clamp_alert_cooldown(0), None);
        assert_eq!(clamp_alert_temp(f64::INFINITY), None);
    }

    #[test]
    fn webhook_url_is_never_exposed_raw() {
        let mut s = Settings::default();
        s.apply_patch(&json!({
            "webhook_type": "discord",
            "webhook_url": "https://discord.com/api/webhooks/123456/abcdefSECRET"
        }));
        let json = s.to_json();
        assert_eq!(json["webhook_configured"], true);
        assert_eq!(json["webhook_url_masked"], "https://discord.com/api/webhooks/••••");
        assert!(json.get("webhook_url").is_none(), "raw URL must not be serialised");
        let text = json.to_string();
        assert!(!text.contains("abcdefSECRET"), "secret leaked: {text}");
        assert!(!text.contains("123456"));
    }

    #[test]
    fn webhook_url_patch_keeps_the_stored_secret_unless_cleared() {
        let mut s = Settings::default();
        s.apply_patch(&json!({ "webhook_url": "https://ntfy.example.com/g7home" }));
        assert_eq!(s.webhook_url, "https://ntfy.example.com/g7home");

        // the UI sends back the masked value: keep the stored URL
        s.apply_patch(&json!({ "webhook_url": s.webhook_url_masked() }));
        assert_eq!(s.webhook_url, "https://ntfy.example.com/g7home");
        // omitted / null: keep it too
        s.apply_patch(&json!({ "webhook_enabled": true }));
        s.apply_patch(&json!({ "webhook_url": null }));
        assert_eq!(s.webhook_url, "https://ntfy.example.com/g7home");
        // an empty string clears it
        s.apply_patch(&json!({ "webhook_url": "" }));
        assert!(s.webhook_url.is_empty());
        assert!(!s.webhook_configured());
        // unsafe URLs never get stored
        s.apply_patch(&json!({ "webhook_url": "file:///etc/passwd" }));
        assert!(s.webhook_url.is_empty());
        s.apply_patch(&json!({ "webhook_url": "http://169.254.169.254/latest/meta-data" }));
        assert!(s.webhook_url.is_empty());
    }

    #[test]
    fn webhook_type_and_chat_id_are_validated() {
        let mut s = Settings::default();
        s.apply_patch(&json!({ "webhook_type": "Slack" }));
        assert_eq!(s.webhook_type, "generic", "unknown transports are ignored");
        s.apply_patch(&json!({ "webhook_type": "telegram", "telegram_chat_id": "123456" }));
        assert_eq!(s.webhook_type, "telegram");
        assert_eq!(s.telegram_chat_id, "123456");
        s.apply_patch(&json!({ "telegram_chat_id": "123; rm -rf /" }));
        assert_eq!(s.telegram_chat_id, "", "non numeric chat ids are dropped");
        assert_eq!(sanitize_chat_id("-100200"), "-100200");
    }

    #[test]
    fn legacy_database_migrates_without_losing_vnd_values() {
        let conn = db::open_memory();
        db::migrate(&conn).unwrap();
        // a database written by 0.2.0: only the old keys exist
        for (k, v) in [
            ("pricing_mode", "fixed"),
            ("fixed_rate_vnd", "3200"),
            ("evn_vat_pct", "10"),
            ("evn_marginal_tier", "4"),
        ] {
            save_setting(&conn, k, v.to_string()).unwrap();
        }
        let s = Settings::load(&conn);
        assert_eq!(s.pricing_mode, "fixed");
        assert_eq!(s.fixed_rate_vnd, 3200.0);
        assert_eq!(s.evn_vat_pct, 10.0);
        assert_eq!(s.evn_marginal_tier, 4);
        // new keys land with their defaults and never touch the old values
        s.save_defaults(&conn).unwrap();
        let r = Settings::load(&conn);
        assert_eq!(r.fixed_rate_vnd, 3200.0);
        assert_eq!(r.currency_code, "VND");
        assert_eq!(r.alert_cpu_temp_c, ALERT_CPU_TEMP_DEFAULT_C);
        assert!(!r.webhook_enabled);
        assert_eq!(r.webhook_type, "generic");
    }

    #[test]
    fn rate_description_uses_the_currency() {
        let mut s = Settings::default();
        s.apply_patch(&json!({ "preset": "us_avg" }));
        assert_eq!(s.rate_desc(), "Fixed rate 0.17 USD/kWh");
        let mut s = Settings::default();
        s.pricing_mode = "fixed".into();
        s.fixed_rate_vnd = 3500.0;
        assert_eq!(s.rate_desc(), "Fixed rate 3500 VND/kWh");
    }
}
