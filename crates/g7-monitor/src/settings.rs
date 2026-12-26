//! Persisted dashboard settings (SQLite `settings` table).
//!
//! Everything the user can tune from the Web UI / TUI lives here: the
//! electricity pricing model, the adapter efficiency factor and the platform
//! power baseline used when the hardware power counter is unavailable.

use std::collections::HashMap;

use rusqlite::Connection;
use serde_json::{json, Value};

use crate::pricing::EVN_DEFAULT_TIERS_VND;

pub const DEFAULT_PLATFORM_BASE_W: f64 = 6.0;
pub const PLATFORM_BASE_W_MIN: f64 = 0.0;
pub const PLATFORM_BASE_W_MAX: f64 = 50.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `evn` (6-tier Vietnamese retail tariff) or `fixed` (flat VND/kWh).
    pub pricing_mode: String,
    pub fixed_rate_vnd: f64,
    pub evn_vat_pct: f64,
    /// `progressive` (walk all tiers) or `marginal` (single tier for all kWh).
    pub evn_mode: String,
    pub evn_marginal_tier: i64,
    pub evn_tiers_vnd: Vec<f64>,
    /// Wall-plug vs. DC-side efficiency factor of the power adapter.
    pub adapter_factor: f64,
    /// Watts of platform overhead (PCH, VRM, fans, SSD, wifi) added when the
    /// hardware `psys` power domain cannot be read. User calibratable.
    pub platform_base_w: f64,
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

impl Settings {
    pub fn tier_rate(&self, index: usize) -> f64 {
        self.evn_tiers_vnd.get(index).copied().unwrap_or(0.0)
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
        })
    }

    /// Human readable pricing summary (English, shown in the Web UI and `g7-stats`).
    pub fn rate_desc(&self) -> String {
        if self.pricing_mode == "fixed" {
            return format!("Fixed rate {:.0} VND/kWh", self.fixed_rate_vnd);
        }
        if self.evn_mode == "progressive" {
            format!("EVN progressive 6 tiers + {:.0}% VAT", self.evn_vat_pct)
        } else {
            let idx = (self.evn_marginal_tier.clamp(1, 6) - 1) as usize;
            format!(
                "EVN tier {} ({:.0} VND/kWh) + {:.0}% VAT",
                self.evn_marginal_tier,
                self.tier_rate(idx),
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
        if let Some(v) = map
            .get("evn_tiers_vnd")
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
        s
    }

    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("pricing_mode", self.pricing_mode.clone()),
            ("fixed_rate_vnd", format!("{}", self.fixed_rate_vnd)),
            ("evn_vat_pct", format!("{}", self.evn_vat_pct)),
            ("evn_mode", self.evn_mode.clone()),
            ("evn_marginal_tier", format!("{}", self.evn_marginal_tier)),
            (
                "evn_tiers_vnd",
                serde_json::to_string(&self.evn_tiers_vnd).unwrap_or_default(),
            ),
            ("adapter_factor", format!("{}", self.adapter_factor)),
            ("platform_base_w", format!("{}", self.platform_base_w)),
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
        if let Some(arr) = body.get("evn_tiers_vnd") {
            if let Some(v) = serde_json::from_value::<Vec<f64>>(arr.clone()).ok() {
                if v.len() == 6 && v.iter().all(|x| x.is_finite() && *x > 0.0 && *x < 100_000.0) {
                    self.evn_tiers_vnd = v;
                    changed.push("evn_tiers_vnd".into());
                }
            }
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
        changed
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
}
