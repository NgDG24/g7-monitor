//! Typed client for the g7-monitor HTTP API (`/api/stats`, `/api/history`,
//! `/api/processes`, `/api/settings`, `/api/action`).
//!
//! Every field name mirrors the JSON emitted by g7-monitor 0.2.0 exactly.
//! Numeric values are `Option` because the monitor emits `null` for missing
//! sensors (dead RAPL psys domain, parked HDD, absent battery...).

use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::time::Duration;

pub const DEFAULT_BASE: &str = "http://127.0.0.1:8080";

/// API base URL: `G7_MONITOR_URL` env var, else `http://127.0.0.1:8080`.
pub fn base_url() -> String {
    std::env::var("G7_MONITOR_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE.to_string())
        .trim_end_matches('/')
        .to_string()
}

#[derive(Clone)]
pub struct Client {
    base: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(base: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build();
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            token: None,
            agent,
        }
    }

    /// Attach an optional bearer-equivalent API token without logging it.
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        self
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn authorize(&self, request: ureq::Request) -> ureq::Request {
        match &self.token {
            Some(token) => request.set("X-API-Token", token),
            None => request,
        }
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let url = format!("{}{}", self.base, path);
        let resp = self.authorize(self.agent.get(&url)).call().map_err(|e| format!("GET {path}: {e}"))?;
        resp.into_json::<T>().map_err(|e| format!("GET {path}: invalid JSON ({e})"))
    }

    pub fn stats(&self) -> Result<Stats, String> {
        self.get("/api/stats")
    }

    pub fn history(&self, hours: u32) -> Result<History, String> {
        self.get(&format!("/api/history?hours={hours}"))
    }

    pub fn processes(&self) -> Result<Processes, String> {
        self.get("/api/processes")
    }

    /// Journal tail for one allowlisted unit (`/api/logs`).
    pub fn logs(&self, unit: &str, lines: u32) -> Result<Logs, String> {
        self.get(&format!("/api/logs?service={unit}&lines={}", lines.clamp(1, 200)))
    }

    /// Download URL of the daily energy CSV export.
    pub fn export_url(&self) -> String {
        format!("{}/api/export.csv", self.base)
    }

    pub fn post_json(&self, path: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
        let url = format!("{}{}", self.base, path);
        match self.authorize(self.agent.post(&url)).send_json(body) {
            Ok(resp) => resp.into_json().map_err(|e| format!("POST {path}: invalid JSON ({e})")),
            Err(ureq::Error::Status(code, resp)) => {
                let txt = resp.into_string().unwrap_or_default();
                Err(format!("POST {path} → HTTP {code}: {}", txt.trim()))
            }
            Err(e) => Err(format!("POST {path}: {e}")),
        }
    }

    /// `POST /api/action` with an optional service unit target.
    pub fn action(&self, action: &str, target: Option<&str>) -> Result<ActionReply, String> {
        let mut body = serde_json::Map::new();
        body.insert("action".into(), serde_json::Value::String(action.to_string()));
        if let Some(t) = target {
            body.insert("target".into(), serde_json::Value::String(t.to_string()));
        }
        let v = self.post_json("/api/action", serde_json::Value::Object(body))?;
        serde_json::from_value(v).map_err(|e| format!("action: unexpected reply ({e})"))
    }

    /// `POST /api/settings` — partial patch, returns the applied settings + energy.
    pub fn save_settings(&self, patch: serde_json::Value) -> Result<SettingsReply, String> {
        let v = self.post_json("/api/settings", patch)?;
        serde_json::from_value(v).map_err(|e| format!("settings: unexpected reply ({e})"))
    }
}

// ---------------------------------------------------------------- stats

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub addr: String,
    pub host: String,
    pub ts: i64,
    pub today_vn: String,
    pub uptime_sec: Option<f64>,
    pub wall_w: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub battery: Battery,
    pub cpu: Cpu,
    pub disks: Vec<Disk>,
    pub energy: Energy,
    pub gpu: Gpu,
    pub power: Power,
    pub services: Vec<Service>,
    pub meta: Meta,
    pub settings: Settings,
    pub temps: Temps,
    pub net: Net,
    pub io: Io,
    pub alerts: Vec<Alert>,
    pub alerts_summary: AlertSummary,
}

/// Network throughput sampled from `/proc/net/dev`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Net {
    pub iface: String,
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
    pub rx_total_bytes: Option<f64>,
    pub tx_total_bytes: Option<f64>,
    pub tailscale_ip: Option<String>,
    pub lan_ip: Option<String>,
    pub interfaces: Vec<NetIface>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NetIface {
    pub name: String,
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
}

/// Disk throughput sampled from `/proc/diskstats` (never wakes the HDD).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Io {
    pub ssd_device: String,
    pub ssd_read_bps: Option<f64>,
    pub ssd_write_bps: Option<f64>,
    pub hdd_device: String,
    pub hdd_read_bps: Option<f64>,
    pub hdd_write_bps: Option<f64>,
}

/// One rule hit from the server-side alert engine.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Alert {
    pub id: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
}

impl Alert {
    pub fn is_critical(&self) -> bool {
        self.severity == "critical"
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AlertSummary {
    pub warning: i64,
    pub critical: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Battery {
    pub present: bool,
    pub capacity: Option<f64>,
    pub health_pct: Option<f64>,
    pub wear_pct: Option<f64>,
    pub voltage_v: Option<f64>,
    pub full_wh: Option<f64>,
    pub status: String,
    pub cycles: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Cpu {
    pub model: String,
    pub pct: Option<f64>,
    pub ram_pct: Option<f64>,
    pub ram_used_mb: Option<f64>,
    pub ram_total_mb: Option<f64>,
    pub load1: Option<f64>,
    pub load5: Option<f64>,
    pub load15: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Disk {
    pub key: String,
    pub label: String,
    pub device: String,
    pub mount: String,
    pub pct: Option<f64>,
    pub total_gb: Option<f64>,
    pub used_gb: Option<f64>,
    pub smart: Smart,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Smart {
    pub model: String,
    pub health: String,
    pub state: String,
    pub capacity: String,
    pub temp_c: Option<f64>,
    pub power_on_hours: Option<f64>,
    pub reallocated: Option<f64>,
    pub stale: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Energy {
    pub today_kwh: f64,
    pub today_vnd: f64,
    pub month_kwh: f64,
    pub month_vnd: f64,
    pub proj30_kwh: f64,
    pub proj30_vnd: f64,
    pub proj_month_kwh: f64,
    pub proj_month_vnd: f64,
    pub avg_daily_kwh: f64,
    pub days_of_data: f64,
    pub rate_desc: String,
    pub today_scale: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Gpu {
    pub present: bool,
    pub name: String,
    pub pstate: String,
    pub temp: Option<f64>,
    pub util: Option<f64>,
    pub mem_used_mb: Option<f64>,
    pub mem_total_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Power {
    pub wall_w: Option<f64>,
    pub psys_w: Option<f64>,
    pub psys_raw: Option<f64>,
    pub psys_source: String,
    pub cpu_w: Option<f64>,
    pub dram_w: Option<f64>,
    pub platform_base_w: Option<f64>,
    pub adapter_factor: Option<f64>,
    pub rapl_ok: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Service {
    pub unit: String,
    pub label: String,
    pub state: String,
    pub active: bool,
    pub manageable: bool,
    pub protected: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub version: String,
    pub retention_days: u64,
    pub sample_interval_sec: u64,
    pub max_log_lines: u32,
    pub auth_required: bool,
    pub platform_base_w: f64,
    pub managed_services: Vec<String>,
    pub monitored_only_services: Vec<String>,
    pub protected_units: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub pricing_mode: String,
    pub fixed_rate_vnd: f64,
    pub evn_vat_pct: f64,
    pub evn_mode: String,
    pub evn_marginal_tier: i64,
    pub evn_tiers_vnd: Vec<f64>,
    pub adapter_factor: f64,
    pub platform_base_w: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Temps {
    pub ambient: Option<f64>,
    pub cpu: Option<f64>,
    pub cpu_max: Option<f64>,
    pub pch: Option<f64>,
    pub ssd_sysfs: Option<f64>,
    pub wifi: Option<f64>,
    pub fan_rpm: Option<f64>,
}

// ---------------------------------------------------------------- history

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct History {
    pub hours: i64,
    pub bucket_sec: i64,
    pub series: Vec<Sample>,
    pub daily: Vec<Daily>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Sample {
    pub ts: i64,
    pub wall_w: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub net_rx_mbps: Option<f64>,
    pub net_tx_mbps: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Daily {
    pub day: String,
    pub kwh: f64,
    pub vnd: f64,
    pub pricing_mode: String,
}

impl History {
    pub fn wall_series(&self) -> Vec<f64> {
        self.series.iter().filter_map(|s| s.wall_w).collect()
    }
    pub fn cpu_temp_series(&self) -> Vec<f64> {
        self.series.iter().filter_map(|s| s.cpu_temp).collect()
    }
    pub fn gpu_temp_series(&self) -> Vec<f64> {
        self.series.iter().filter_map(|s| s.gpu_temp).collect()
    }
    pub fn net_rx_series(&self) -> Vec<f64> {
        self.series.iter().filter_map(|s| s.net_rx_mbps).collect()
    }
    pub fn net_tx_series(&self) -> Vec<f64> {
        self.series.iter().filter_map(|s| s.net_tx_mbps).collect()
    }
}

// ---------------------------------------------------------------- processes

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Processes {
    pub count: i64,
    pub ts: i64,
    pub processes: Vec<Proc>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Proc {
    pub pid: i64,
    pub name: String,
    pub user: String,
    pub cpu_pct: Option<f64>,
    pub mem_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Logs {
    pub service: String,
    pub unit: String,
    pub lines: Vec<String>,
    pub count: i64,
    pub requested_lines: Option<i64>,
    pub exit_code: Option<i64>,
    pub ok: Option<bool>,
    pub error: Option<String>,
    pub allowed: Option<Vec<String>>,
}

// ---------------------------------------------------------------- replies

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ActionReply {
    pub ok: bool,
    pub action: String,
    pub target: Option<String>,
    pub message: Option<String>,
    pub detail: Option<String>,
    pub error: Option<String>,
    pub services: Option<Vec<Service>>,
    pub disks: Option<Vec<Disk>>,
}

impl ActionReply {
    /// One-line human summary, preferring the error when the API said no.
    pub fn summary(&self) -> String {
        if !self.ok {
            return self.error.clone().unwrap_or_else(|| "the action was rejected".to_string());
        }
        let mut s = self.message.clone().unwrap_or_else(|| "OK".to_string());
        if let Some(d) = &self.detail {
            let d = d.trim();
            if !d.is_empty() {
                s.push_str(" — ");
                s.push_str(&truncate(d.replace('\n', " | "), 90));
            }
        }
        if let Some(t) = &self.target {
            s = format!("{s} [{t}]");
        }
        s
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SettingsReply {
    pub ok: bool,
    pub applied: Option<i64>,
    pub settings: Option<Settings>,
    pub energy: Option<Energy>,
    pub error: Option<String>,
}

fn truncate(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push_str("...");
    out
}

/// Recorded g7-monitor payloads — the tests parse these, so a field rename in
/// the monitor shows up as a test failure instead of a blank TUI cell.
#[cfg(test)]
pub mod fixtures {
    /// Field-for-field copy of the live `/api/stats` payload (g7-monitor 0.1.0).
    pub const STATS_FIXTURE: &str = r#"{
      "addr":"198.51.100.10",
      "battery":{"capacity":100.0,"current_a":0.001,"cycles":0.0,"end_threshold":60.0,
        "full_wh":62.9,"health_pct":100.0,"present":true,"status":"Charging",
        "voltage_v":17.06,"wear_pct":0.0},
      "cpu":{"model":"Example Quad-Core CPU","load1":0.17,"load15":0.53,"load5":0.44,"pct":0.6,"ram_pct":14.2,
        "ram_total_mb":15676,"ram_used_mb":2226},
      "cpu_temp":43.0,
      "disks":[
        {"device":"/dev/sdb","key":"ssd","label":"System SSD",
         "mount":"/","pct":13.7,
         "smart":{"capacity":"128,035,676,160 bytes [128 GB]","health":"PASSED",
           "model":"Generic SATA SSD 128GB","power_on_hours":4964.0,
           "reallocated":0.0,"state":"ACTIVE","temp_c":25.0},
         "total_gb":116.0,"used_gb":16.0},
        {"device":"/dev/sda","key":"hdd","label":"NAS HDD",
         "mount":"/srv/nas/share","pct":36.8,
         "smart":{"health":"PASSED","model":"Generic SATA HDD 1TB","power_on_hours":19333.0,
           "reallocated":0.0,"stale":true,"state":"STANDBY","temp_c":33.0},
         "total_gb":931.0,"used_gb":342.0}],
      "energy":{"acc_start_ts":1798266565,"avg_daily_kwh":0.205,"days_of_data":1.0,
        "month":"2026-12","month_kwh":0.007347,"month_vnd":27.0,"proj30_kwh":6.155,
        "proj30_vnd":22269.0,"proj_month_kwh":6.36,"proj_month_vnd":23011.0,
        "rate_desc":"EVN tier 5 (3,350 VND/kWh) + 8% VAT","today_kwh":0.007347,
        "today_scale":27.9,"today_vnd":27.0},
      "gpu":{"mem_total_mb":4096.0,"mem_used_mb":363.0,"name":"Example Graphics Adapter",
        "present":true,"pstate":"P8","temp":38.0,"util":0.0},
      "gpu_temp":38.0,
      "host":"nas-host",
      "power":{"adapter_factor":1.15,"cpu_w":0.3,"dram_w":0.6,"platform_base_w":6.0,
        "psys_raw":0.0,"psys_source":"model","psys_w":6.8,"rapl_ok":false,"wall_w":7.9},
      "services":[{"active":true,"label":"Samba NAS","manageable":true,"protected":false,"state":"active","unit":"smbd"},
        {"active":true,"label":"Tailscale VPN","manageable":false,"protected":true,"state":"active","unit":"tailscaled"},
        {"active":true,"label":"HDD Spindown","manageable":true,"protected":false,"state":"active","unit":"hd-idle"},
        {"active":true,"label":"Cockpit","manageable":true,"protected":false,"state":"active","unit":"cockpit.socket"},
        {"active":true,"label":"Remote Desktop","manageable":true,"protected":false,"state":"active","unit":"gnome-remote-desktop.service"},
        {"active":true,"label":"SSH","manageable":false,"protected":true,"state":"active","unit":"ssh.socket"}],
      "meta":{"auth_required":false,"max_log_lines":200,"platform_base_w":6.0,
        "retention_days":7,"sample_interval_sec":30,"version":"0.2.0"},
      "settings":{"adapter_factor":1.15,"evn_marginal_tier":5,"evn_mode":"marginal",
        "evn_tiers_vnd":[1984.0,2050.0,2380.0,2998.0,3350.0,3460.0],"evn_vat_pct":8.0,
        "fixed_rate_vnd":3500.0,"platform_base_w":6.0,"pricing_mode":"evn"},
      "net":{"iface":"tailscale0","lan_ip":"192.0.2.10","rx_bytes_per_sec":1240.5,
        "rx_total_bytes":8123456789.0,"tailscale_ip":"198.51.100.10",
        "tx_bytes_per_sec":98.25,"tx_total_bytes":1234567890.0,
        "interfaces":[{"name":"tailscale0","rx_bytes_per_sec":1240.5,
          "tx_bytes_per_sec":98.25}]},
      "io":{"hdd_device":"/dev/sda","hdd_read_bps":0.0,"hdd_write_bps":0.0,
        "ssd_device":"/dev/sdb","ssd_read_bps":15360.0,"ssd_write_bps":4096.0},
      "alerts":[{"detail":"86.2% used (warning from 85%)","id":"hdd_usage",
        "severity":"warning","title":"NAS HDD filling up"},
        {"detail":"95.1 °C (limit 90 °C) - throttle or shutdown risk","id":"cpu_temp",
        "severity":"critical","title":"CPU temperature critical"}],
      "alerts_summary":{"critical":1,"total":2,"warning":1},
      "temps":{"ambient":25.0,"cpu":43.0,"cpu_max":43.0,"fan_rpm":null,"pch":41.0,
        "ssd_sysfs":null,"wifi":41.0},
      "today_vn":"2026-12-26","ts":1798269657,"uptime_sec":44603,"wall_w":7.9}"#;

    pub const HISTORY_FIXTURE: &str = r#"{"bucket_sec":600,
      "daily":[{"day":"2026-12-26","kwh":0.007,"pricing_mode":"evn","vnd":27.0}],"hours":24,
      "series":[{"cpu_pct":2.3,"cpu_temp":54.5,"gpu_temp":51.0,"net_rx_mbps":0.01,
        "net_tx_mbps":0.0008,"ts":1798266000,"wall_w":0.2},
      {"cpu_pct":1.0,"cpu_temp":45.5,"gpu_temp":42.5,"net_rx_mbps":0.0,
        "net_tx_mbps":0.0,"ts":1798267800,"wall_w":8.2}]}"#;

    pub const LOGS_FIXTURE: &str = r#"{"count":2,"exit_code":0,"lines":[
      "2026-12-26T14:20:55+07:00 host systemd[1]: Started Samba SMB Daemon.",
      "2026-12-26T14:21:02+07:00 host smbd[812]: ready to serve connections"],
      "requested_lines":2,"service":"smbd","ts":1798269661,"unit":"smbd"}"#;

    pub const PROCESSES_FIXTURE: &str = r#"{"count":15,"processes":[
      {"cpu_pct":50.0,"mem_mb":10.6,"name":"curl","pid":43058,"user":"giang-n+"},
      {"cpu_pct":5.8,"mem_mb":382.0,"name":"gnome-shell","pid":5075,"user":"giang-n+"}],
      "ts":1798269661}"#;
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn stats_field_names_match_monitor() {
        let s: Stats = serde_json::from_str(STATS_FIXTURE).expect("stats must deserialize");
        assert_eq!(s.host, "nas-host");
        assert_eq!(s.power.wall_w, Some(7.9));
        assert_eq!(s.power.adapter_factor, Some(1.15));
        assert_eq!(s.energy.proj30_kwh, 6.155);
        assert_eq!(s.energy.rate_desc, "EVN tier 5 (3,350 VND/kWh) + 8% VAT");
        assert_eq!(s.settings.evn_marginal_tier, 5);
        assert_eq!(s.settings.evn_tiers_vnd.len(), 6);
        assert_eq!(s.settings.pricing_mode, "evn");
        assert_eq!(s.disks.len(), 2);
        assert_eq!(s.disks[1].smart.state, "STANDBY");
        assert_eq!(s.disks[1].used_gb, Some(342.0));
        assert_eq!(s.gpu.pstate, "P8");
        assert_eq!(s.battery.status, "Charging");
        assert_eq!(s.services.len(), 6);
        assert!(s.temps.fan_rpm.is_none());
        assert_eq!(s.cpu.ram_used_mb, Some(2226.0));
        assert_eq!(s.settings.platform_base_w, 6.0);
        assert_eq!(s.net.iface, "tailscale0");
        assert_eq!(s.net.rx_bytes_per_sec, Some(1240.5));
        assert_eq!(s.net.tailscale_ip.as_deref(), Some("198.51.100.10"));
        assert_eq!(s.cpu.model, "Example Quad-Core CPU");
        assert!(s.services[0].manageable);
        assert!(s.services[1].protected);
        assert_eq!(s.meta.version, "0.2.0");
        assert_eq!(s.meta.max_log_lines, 200);
        assert_eq!(s.io.ssd_write_bps, Some(4096.0));
        assert_eq!(s.alerts.len(), 2);
        assert!(s.alerts[1].is_critical());
        assert_eq!(s.alerts_summary.total, 2);
        assert_eq!(s.alerts_summary.critical, 1);
    }

    #[test]
    fn logs_reply_shape() {
        let l: Logs = serde_json::from_str(LOGS_FIXTURE).expect("logs must deserialize");
        assert_eq!(l.service, "smbd");
        assert_eq!(l.count, 2);
        assert_eq!(l.lines.len(), 2);
        assert!(l.lines[0].contains("Started Samba"));
        let err: Logs = serde_json::from_str(
            r#"{"ok":false,"error":"unknown service: firewalld","allowed":["smbd"]}"#,
        )
        .unwrap();
        assert_eq!(err.ok, Some(false));
        assert_eq!(err.allowed.as_ref().map(|a| a.len()), Some(1));
    }

    #[test]
    fn history_and_processes_shapes() {
        let h: History = serde_json::from_str(HISTORY_FIXTURE).expect("history must deserialize");
        assert_eq!(h.hours, 24);
        assert_eq!(h.series[0].net_rx_mbps, Some(0.01));
        assert_eq!(h.wall_series(), vec![0.2, 8.2]);
        assert_eq!(h.cpu_temp_series(), vec![54.5, 45.5]);
        assert_eq!(h.daily[0].day, "2026-12-26");
        assert_eq!(h.net_rx_series(), vec![0.01, 0.0]);

        let p: Processes = serde_json::from_str(PROCESSES_FIXTURE).expect("processes must deserialize");
        assert_eq!(p.count, 15);
        assert_eq!(p.processes[0].pid, 43058);
        assert_eq!(p.processes[0].cpu_pct, Some(50.0));
    }

    #[test]
    fn nulls_and_unknown_fields_are_tolerated() {
        let s: Stats = serde_json::from_str(r#"{"host":"x","wall_w":null,"disks":[],"extra":1}"#)
            .expect("partial payload must deserialize");
        assert_eq!(s.host, "x");
        assert!(s.wall_w.is_none());
        assert!(s.settings.evn_tiers_vnd.is_empty());
    }

    #[test]
    fn action_reply_summary() {
        let ok: ActionReply = serde_json::from_str(
            r#"{"ok":true,"action":"hdd_spindown","target":"/dev/sda",
                "message":"HDD parked (hdparm -y)","detail":""}"#,
        )
        .unwrap();
        assert!(ok.summary().contains("HDD parked"));
        let bad: ActionReply =
            serde_json::from_str(r#"{"ok":false,"error":"ssh is protected"}"#).unwrap();
        assert_eq!(bad.summary(), "ssh is protected");
    }

    #[test]
    fn base_url_has_no_trailing_slash() {
        let c = Client::new("http://127.0.0.1:8080/");
        assert_eq!(c.base(), "http://127.0.0.1:8080");
        assert_eq!(c.export_url(), "http://127.0.0.1:8080/api/export.csv");
        let authenticated = Client::new(DEFAULT_BASE).with_token(Some("  secret  ".into()));
        assert_eq!(authenticated.token.as_deref(), Some("secret"));
        assert!(Client::new(DEFAULT_BASE).with_token(Some(" ".into())).token.is_none());
    }
}
