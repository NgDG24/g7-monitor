//! Runtime configuration.
//!
//! Every value is optional and resolved in this order (last one wins):
//!
//! 1. built-in default
//! 2. `/etc/g7-monitor/config.toml` (or `$G7_CONFIG`)
//! 3. `G7_*` environment variable
//!
//! The server never assumes a particular machine: disks, mount points, service
//! names and the listen address are all detected or provided by the operator.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Loopback by default: the API is unauthenticated unless `G7_API_TOKEN` is set,
/// so it must be opted into LAN/Tailscale exposure explicitly.
pub const DEFAULT_BIND: &str = "127.0.0.1:8080";
pub const DEFAULT_DB_PATH: &str = "/var/lib/g7-monitor/metrics.db";
pub const DEFAULT_WEB_DIR: &str = "/usr/local/share/g7-monitor/web";
pub const DEFAULT_NAS_MOUNT: &str = "/srv/nas/share";
pub const DEFAULT_CONFIG_FILE: &str = "/etc/g7-monitor/config.toml";
pub const DEFAULT_MANAGED_SERVICES: &[&str] =
    &["smbd", "hd-idle", "cockpit.socket", "gnome-remote-desktop.service"];
pub const DEFAULT_MONITORED_ONLY_SERVICES: &[&str] = &["ssh.socket", "tailscaled"];

/// Units that may never be started, stopped or restarted through the API.
///
/// These are the components whose restart would disconnect the operator from the
/// machine (SSH, Tailscale) or kill the monitor itself. They are always protected
/// regardless of configuration, and are unioned with `monitored_only_services`.
pub const CORE_PROTECTED_UNITS: &[&str] = &[
    "ssh",
    "ssh.socket",
    "ssh.service",
    "sshd",
    "sshd.service",
    "tailscaled",
    "tailscaled.service",
    "tailscale",
    "g7-monitor",
    "g7-monitor.service",
    "systemd-logind",
    "systemd-logind.service",
    "dbus",
    "dbus.service",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// HTTP listen address, e.g. `0.0.0.0:8080`.
    pub bind: String,
    /// SQLite database with the history samples.
    pub db_path: PathBuf,
    /// Directory holding the compiled web dashboard (`index.html`, `assets/`).
    pub web_dir: PathBuf,
    /// Mount point of the network share backed by the spinning disk.
    pub nas_mount: PathBuf,
    /// Explicit block device for the spinning (NAS) disk; auto-detected when `None`.
    pub hdd_device: Option<String>,
    /// Explicit block device for the system SSD; auto-detected when `None`.
    pub ssd_device: Option<String>,
    /// Units that may be started/stopped/restarted from the dashboard.
    pub managed_services: Vec<String>,
    /// Units that are only observed; actions against them are always refused.
    pub monitored_only_services: Vec<String>,
    /// Friendly name shown in the UI; defaults to the kernel hostname.
    pub host_label: Option<String>,
    /// Shared secret required on the mutating endpoints (`POST /api/action`,
    /// `POST /api/settings`) and on `GET /api/logs`.
    ///
    /// `None` (the default) keeps the historical open LAN/Tailscale behaviour;
    /// set `G7_API_TOKEN` (or `api_token` in `config.toml`) to demand
    /// `Authorization: Bearer <token>` or `X-API-Token: <token>`.
    pub api_token: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind: DEFAULT_BIND.to_string(),
            db_path: PathBuf::from(DEFAULT_DB_PATH),
            web_dir: PathBuf::from(DEFAULT_WEB_DIR),
            nas_mount: PathBuf::from(DEFAULT_NAS_MOUNT),
            hdd_device: None,
            ssd_device: None,
            managed_services: DEFAULT_MANAGED_SERVICES.iter().map(|s| s.to_string()).collect(),
            monitored_only_services: DEFAULT_MONITORED_ONLY_SERVICES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            host_label: None,
            api_token: None,
        }
    }
}

/// Raw `key = value` sources before defaults are applied.
#[derive(Clone, Debug, Default)]
pub struct Raw {
    file: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
}

impl Raw {
    /// Read `/etc/g7-monitor/config.toml` plus the `G7_*` environment.
    pub fn load() -> Raw {
        let path = std::env::var("G7_CONFIG").unwrap_or_else(|_| DEFAULT_CONFIG_FILE.to_string());
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let env = std::env::vars()
            .filter(|(k, _)| k.starts_with("G7_"))
            .collect::<BTreeMap<_, _>>();
        Raw { file: parse_toml_lite(&text), env }
    }

    /// Build from explicit sources; used by the tests so they stay hermetic.
    #[allow(dead_code)]
    pub fn from_parts(file_text: &str, env: &[(&str, &str)]) -> Raw {
        Raw {
            file: parse_toml_lite(file_text),
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    fn pick(&self, keys: &[&str]) -> Option<&str> {
        for key in keys {
            if let Some(v) = self.env.get(*key) {
                return Some(v.as_str());
            }
        }
        for key in keys {
            if let Some(v) = self.file.get(*key) {
                return Some(v.as_str());
            }
        }
        None
    }

    fn pick_path(&self, keys: &[&str]) -> Option<PathBuf> {
        self.pick(keys).map(|v| v.trim()).filter(|v| !v.is_empty()).map(PathBuf::from)
    }

    fn pick_list(&self, keys: &[&str]) -> Option<Vec<String>> {
        self.pick(keys).map(|v| {
            v.split(',')
                .filter_map(sanitize_unit)
                .collect::<Vec<_>>()
        })
    }
}

impl Config {
    pub fn load() -> Config {
        Config::from_raw(&Raw::load())
    }

    pub fn from_raw(raw: &Raw) -> Config {
        let mut cfg = Config::default();
        if let Some(v) = raw.pick(&["G7_BIND", "bind", "server.bind"]) {
            if !v.trim().is_empty() {
                cfg.bind = v.trim().to_string();
            }
        }
        if let Some(v) = raw.pick_path(&["G7_DB_PATH", "db_path", "paths.db_path"]) {
            cfg.db_path = v;
        }
        if let Some(v) = raw.pick_path(&["G7_WEB_DIR", "web_dir", "paths.web_dir"]) {
            cfg.web_dir = v;
        }
        if let Some(v) = raw.pick_path(&["G7_NAS_MOUNT", "nas_mount", "paths.nas_mount"]) {
            cfg.nas_mount = v;
        }
        if let Some(v) = raw.pick_path(&["G7_HDD_DEVICE", "hdd_device", "disks.hdd_device"]) {
            cfg.hdd_device = Some(v.to_string_lossy().to_string());
        }
        if let Some(v) = raw.pick_path(&["G7_SSD_DEVICE", "ssd_device", "disks.ssd_device"]) {
            cfg.ssd_device = Some(v.to_string_lossy().to_string());
        }
        if let Some(list) = raw.pick_list(&[
            "G7_MANAGED_SERVICES",
            "managed_services",
            "services.managed",
        ]) {
            if !list.is_empty() {
                cfg.managed_services = list;
            }
        }
        if let Some(list) = raw.pick_list(&[
            "G7_MONITORED_ONLY_SERVICES",
            "monitored_only_services",
            "services.monitored_only",
        ]) {
            cfg.monitored_only_services = list;
        }
        if let Some(v) = raw.pick(&["G7_HOST_LABEL", "host_label", "server.host_label"]) {
            let v = v.trim();
            if !v.is_empty() {
                cfg.host_label = Some(v.to_string());
            }
        }
        if let Some(v) = raw.pick(&["G7_API_TOKEN", "api_token", "server.api_token"]) {
            let v = v.trim();
            if !v.is_empty() {
                cfg.api_token = Some(v.to_string());
            }
        }
        cfg
    }

    /// Whether the mutating endpoints require a bearer token.
    pub fn auth_required(&self) -> bool {
        self.api_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false)
    }

    /// Friendly name for the dashboard: configured label or the kernel hostname.
    pub fn host(&self) -> String {
        if let Some(l) = &self.host_label {
            return l.clone();
        }
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|s| s.trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "localhost".to_string())
    }

    /// Managed units plus the always-protected set.
    pub fn protected_units(&self) -> Vec<String> {
        let mut out: Vec<String> = CORE_PROTECTED_UNITS.iter().map(|s| s.to_string()).collect();
        for unit in &self.monitored_only_services {
            push_unit_variants(&mut out, unit);
        }
        out.sort();
        out.dedup();
        out
    }

    /// Everything `/api/logs` is allowed to read.
    pub fn loggable_units(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for unit in self
            .managed_services
            .iter()
            .chain(self.monitored_only_services.iter())
            .map(|s| s.as_str())
            .chain(std::iter::once("g7-monitor"))
        {
            if !unit.is_empty() && !out.iter().any(|u| u == unit) {
                out.push(unit.to_string());
            }
        }
        out
    }

    pub fn is_protected(&self, unit: &str) -> bool {
        let lower = unit.trim().to_ascii_lowercase();
        let protected = self.protected_units();
        if protected.iter().any(|u| *u == lower) {
            return true;
        }
        // `ssh` also protects `ssh.service`; `foo.service` also protects `foo`.
        let stripped = lower.strip_suffix(".service").unwrap_or(&lower).to_string();
        protected.iter().any(|u| {
            u.strip_suffix(".service").unwrap_or(u) == stripped.as_str()
                && (u.ends_with(".service") || stripped == *u)
        })
    }

    /// Resolve a requested unit against the managed allowlist.
    pub fn manageable_unit(&self, requested: &str) -> Option<String> {
        let lower = requested.trim().to_ascii_lowercase();
        let wanted = lower.strip_suffix(".service").unwrap_or(&lower).to_string();
        for unit in &self.managed_services {
            if *unit == lower {
                return Some(unit.clone());
            }
            let base = unit.strip_suffix(".service").unwrap_or(unit);
            if base == wanted {
                return Some(unit.clone());
            }
        }
        None
    }
}

fn push_unit_variants(out: &mut Vec<String>, unit: &str) {
    out.push(unit.to_string());
    if !unit.contains('.') {
        out.push(format!("{unit}.service"));
    } else if let Some(base) = unit.strip_suffix(".service") {
        out.push(base.to_string());
    }
}

/// Reject anything that is not a plain systemd unit name.
///
/// Keeps the value safe to pass as a single `systemctl`/`journalctl` argument.
pub fn sanitize_unit(value: &str) -> Option<String> {
    let unit = value.trim().to_ascii_lowercase();
    if unit.is_empty() || unit.len() > 128 || unit.starts_with('-') {
        return None;
    }
    if !unit
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ':'))
    {
        return None;
    }
    Some(unit)
}

/// Minimal TOML subset: comments, `[section]` headers and `key = value` pairs.
///
/// Supports strings (quoted or bare), integers, floats and booleans; arrays are
/// read as comma separated strings. Enough for a flat config file, and it keeps
/// the crate dependency-free.
pub fn parse_toml_lite(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']' || c == ' ').to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"').to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let value = clean_value(value.trim());
        let full = if section.is_empty() { key.clone() } else { format!("{section}.{key}") };
        out.insert(full, value.clone());
        out.entry(key).or_insert(value);
    }
    out
}

fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_string = !in_string,
            '#' if !in_string => return &line[..i],
            _ => {}
        }
    }
    line
}

fn clean_value(value: &str) -> String {
    let v = value.trim();
    let v = v.trim_matches('"').trim_matches('\'').trim();
    v.trim_matches(|c| c == '[' || c == ']').trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_portable() {
        let cfg = Config::from_raw(&Raw::default());
        assert_eq!(cfg.bind, DEFAULT_BIND);
        assert_eq!(cfg.db_path, PathBuf::from(DEFAULT_DB_PATH));
        assert_eq!(cfg.web_dir, PathBuf::from(DEFAULT_WEB_DIR));
        assert_eq!(cfg.nas_mount, PathBuf::from(DEFAULT_NAS_MOUNT));
        assert!(cfg.hdd_device.is_none());
        assert!(cfg.ssd_device.is_none());
        assert_eq!(cfg.managed_services, vec!["smbd", "hd-idle", "cockpit.socket", "gnome-remote-desktop.service"]);
        assert_eq!(cfg.monitored_only_services, vec!["ssh.socket", "tailscaled"]);
        assert!(cfg.api_token.is_none());
        assert!(!cfg.auth_required(), "no token configured means open LAN access");
        assert_eq!(cfg.bind, "127.0.0.1:8080", "the default bind is loopback-only");
    }

    #[test]
    fn api_token_from_env_and_file() {
        let raw = Raw::from_parts("api_token = \"from-file\"\n", &[]);
        assert_eq!(Config::from_raw(&raw).api_token.as_deref(), Some("from-file"));
        let raw = Raw::from_parts("", &[("G7_API_TOKEN", "from-env")]);
        let cfg = Config::from_raw(&raw);
        assert_eq!(cfg.api_token.as_deref(), Some("from-env"));
        assert!(cfg.auth_required());
        // env wins over the file, like every other key
        let raw = Raw::from_parts("api_token = \"from-file\"\n", &[("G7_API_TOKEN", "from-env")]);
        assert_eq!(Config::from_raw(&raw).api_token.as_deref(), Some("from-env"));
        // blank / whitespace-only values disable authentication again
        let raw = Raw::from_parts("[server]\napi_token = \"  \"\n", &[]);
        let cfg = Config::from_raw(&raw);
        assert!(cfg.api_token.is_none());
        assert!(!cfg.auth_required());
    }

    #[test]
    fn toml_file_and_env_override() {
        let raw = Raw::from_parts(
            "# comment\n[server]\nbind = \"127.0.0.1:9000\"\nhost_label = 'Lab Box'\n\n[paths]\ndb_path = /tmp/x.db\nnas_mount = /mnt/tank\n\n[disks]\nhdd_device = \"/dev/sdb\"\n",
            &[("G7_BIND", "0.0.0.0:9999"), ("G7_MANAGED_SERVICES", "smbd,Samba2 .bad;rm -rf ,HD-idle")],
        );
        let cfg = Config::from_raw(&raw);
        assert_eq!(cfg.bind, "0.0.0.0:9999", "environment wins over the file");
        assert_eq!(cfg.db_path, PathBuf::from("/tmp/x.db"));
        assert_eq!(cfg.nas_mount, PathBuf::from("/mnt/tank"));
        assert_eq!(cfg.hdd_device.as_deref(), Some("/dev/sdb"));
        assert_eq!(cfg.host_label.as_deref(), Some("Lab Box"));
        assert_eq!(cfg.managed_services, vec!["smbd", "hd-idle"], "invalid units are dropped");
    }

    #[test]
    fn unit_names_are_sanitized() {
        assert_eq!(sanitize_unit("  smbd "), Some("smbd".into()));
        assert_eq!(sanitize_unit("cockpit.socket"), Some("cockpit.socket".into()));
        assert_eq!(sanitize_unit("--now"), None);
        assert_eq!(sanitize_unit("smbd; reboot"), None);
        assert_eq!(sanitize_unit("/bin/sh"), None);
        assert_eq!(sanitize_unit(""), None);
    }

    #[test]
    fn protected_and_manageable_resolution() {
        let cfg = Config::from_raw(&Raw::default());
        assert!(cfg.is_protected("ssh"));
        assert!(cfg.is_protected("ssh.socket"));
        assert!(cfg.is_protected("tailscaled"));
        assert!(cfg.is_protected("tailscaled.service"));
        assert!(cfg.is_protected("g7-monitor"));
        assert!(cfg.is_protected("g7-monitor.service"));
        assert!(!cfg.is_protected("smbd"));
        assert_eq!(cfg.manageable_unit("SMBd"), Some("smbd".to_string()));
        assert_eq!(
            cfg.manageable_unit("gnome-remote-desktop"),
            Some("gnome-remote-desktop.service".to_string())
        );
        assert_eq!(cfg.manageable_unit("firewalld"), None);
        assert_eq!(cfg.manageable_unit("tailscaled"), None);
    }

    #[test]
    fn loggable_units_cover_monitored_and_self() {
        let cfg = Config::from_raw(&Raw::default());
        let units = cfg.loggable_units();
        for want in ["smbd", "hd-idle", "cockpit.socket", "ssh.socket", "tailscaled", "g7-monitor"] {
            assert!(units.iter().any(|u| u == want), "missing {want} in {units:?}");
        }
        assert!(!units.iter().any(|u| u == "firewalld"));
    }
}
