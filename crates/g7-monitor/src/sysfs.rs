//! Privilege-light collectors: sysfs/procfs, `sysctl`-style helper binaries.
//!
//! Every collector fails soft: a missing file or binary yields `null`, never an
//! error, so the dashboard keeps working on a different machine.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};

use crate::config::Config;
use crate::detect::Devices;

pub fn read_str(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

pub fn read_num<T: std::str::FromStr>(p: impl AsRef<Path>) -> Option<T> {
    read_str(p)?.parse::<T>().ok()
}

pub fn run(cmd: &str, args: &[&str]) -> Option<Output> {
    Command::new(cmd).args(args).output().ok()
}

/// `stdout` and `stderr` joined with ` | `, trimmed.
pub fn combined(o: &Output) -> String {
    let mut s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
    if !err.is_empty() {
        if !s.is_empty() {
            s.push_str(" | ");
        }
        s.push_str(&err);
    }
    s
}

pub fn read_uptime() -> u64 {
    fs::read_to_string("/proc/uptime")
        .unwrap_or_default()
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as u64
}

// --------------------------------------------------------------- CPU and RAM

/// CPU model as reported by the kernel, so no front end has to hardcode one.
pub fn cpu_model() -> String {
    cpu_model_from(&fs::read_to_string("/proc/cpuinfo").unwrap_or_default())
}

/// Extract `model name` from `/proc/cpuinfo` text (pure, so it is testable).
pub fn cpu_model_from(text: &str) -> String {
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key == "model name" || key == "cpu model" || key == "hardware" || key == "processor" {
            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
            if !value.is_empty() && !value.chars().all(|c| c.is_ascii_digit()) {
                return value;
            }
        }
    }
    "Unknown CPU".to_string()
}

/// One `/proc/stat` cpu line: total jiffies and idle (idle + iowait) jiffies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuSample {
    pub total: u64,
    pub idle: u64,
}

/// Parse `/proc/stat`: the aggregate `cpu` line first, then `cpu0`, `cpu1`, ...
///
/// Pure so the per-core maths can be unit tested on any machine. A line is only
/// accepted when its fields are numeric, which keeps a truncated read harmless.
pub fn parse_proc_stat(text: &str) -> Vec<CpuSample> {
    let mut aggregate: Option<CpuSample> = None;
    let mut cores: Vec<(usize, CpuSample)> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("cpu") else {
            continue;
        };
        let (index, tail) = if rest.starts_with(|c: char| c.is_ascii_digit()) {
            let split = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            match rest[..split].parse::<usize>() {
                Ok(i) => (Some(i), &rest[split..]),
                Err(_) => continue,
            }
        } else {
            (None, rest)
        };
        let nums: Vec<u64> = tail
            .split_whitespace()
            .map(|x| x.parse::<u64>())
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_default();
        if nums.len() < 4 {
            continue;
        }
        let sample = CpuSample {
            total: nums.iter().sum(),
            idle: nums.get(3).copied().unwrap_or(0) + nums.get(4).copied().unwrap_or(0),
        };
        match index {
            None => aggregate = Some(sample),
            Some(i) => cores.push((i, sample)),
        }
    }
    cores.sort_by_key(|(i, _)| *i);
    let mut out = Vec::with_capacity(cores.len() + 1);
    out.push(aggregate.unwrap_or_default());
    out.extend(cores.into_iter().map(|(_, s)| s));
    out
}

/// Busy percentage between two jiffie snapshots (0.0 when no time passed).
fn busy_pct(prev: CpuSample, cur: CpuSample) -> f64 {
    if cur.total <= prev.total {
        return 0.0;
    }
    let dt = (cur.total - prev.total) as f64;
    let di = cur.idle.saturating_sub(prev.idle) as f64;
    let pct = (((dt - di) / dt) * 100.0).clamp(0.0, 100.0);
    // one decimal is all the UI shows, and it keeps the JSON short
    (pct * 10.0).round() / 10.0
}

/// `(aggregate_pct, per_core_pct)` between two `/proc/stat` snapshots.
pub fn cpu_usage(prev: &[CpuSample], cur: &[CpuSample]) -> (f64, Vec<f64>) {
    let cores = prev
        .iter()
        .skip(1)
        .zip(cur.iter().skip(1))
        .map(|(p, c)| busy_pct(*p, *c))
        .collect::<Vec<f64>>();
    let pct = match (prev.first(), cur.first()) {
        (Some(p), Some(c)) => busy_pct(*p, *c),
        _ => 0.0,
    };
    (pct, cores)
}

pub fn collect_cpu_ram(prev: &mut Option<Vec<CpuSample>>) -> Value {
    let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
    let cur = parse_proc_stat(&stat);
    let (pct, cores) = match prev.as_ref() {
        Some(p) => cpu_usage(p, &cur),
        None => (0.0, vec![0.0; cur.len().saturating_sub(1)]),
    };
    *prev = Some(cur);

    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for l in meminfo.lines() {
        if l.starts_with("MemTotal:") {
            total_kb = l.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if l.starts_with("MemAvailable:") {
            avail_kb = l.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
        }
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    let ram_pct = if total_kb > 0 { used_kb as f64 / total_kb as f64 * 100.0 } else { 0.0 };

    let load: Vec<f64> = fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .filter_map(|x| x.parse().ok())
        .collect();

    json!({
        "pct": crate::pricing::round1(pct),
        "cores": cores,
        "core_count": cores.len(),
        "model": cpu_model(),
        "load1": load.first().copied().unwrap_or(0.0),
        "load5": load.get(1).copied().unwrap_or(0.0),
        "load15": load.get(2).copied().unwrap_or(0.0),
        "ram_pct": crate::pricing::round1(ram_pct),
        "ram_used_mb": used_kb / 1024,
        "ram_total_mb": total_kb / 1024,
    })
}

// ------------------------------------------------------------------- thermal

pub fn collect_temps() -> Value {
    let mut cpu_pkg: Option<f64> = None;
    let mut cpu_max: Option<f64> = None;
    let mut pch: Option<f64> = None;
    let mut wifi: Option<f64> = None;
    let mut ambient: Option<f64> = None;
    let mut fan: Option<f64> = None;
    let mut ssd_sysfs: Option<f64> = None;

    if let Ok(rd) = fs::read_dir("/sys/class/hwmon") {
        for e in rd.flatten() {
            let dir = e.path();
            let name = read_str(dir.join("name")).unwrap_or_default();
            for i in 1..=8 {
                if let Some(v) = read_num::<f64>(dir.join(format!("fan{i}_input"))) {
                    if v > 0.0 {
                        fan = Some(fan.map_or(v, |f: f64| f.max(v)));
                    }
                }
            }
            match name.as_str() {
                // Intel `coretemp`, AMD `k10temp` / `zenpower`
                "coretemp" | "k10temp" | "zenpower" => {
                    for i in 1..=8 {
                        let t = read_num::<f64>(dir.join(format!("temp{i}_input")))
                            .map(|v| v / 1000.0);
                        let label = read_str(dir.join(format!("temp{i}_label"))).unwrap_or_default();
                        if let Some(t) = t {
                            if t > 0.0 && t < 130.0 {
                                if label.to_lowercase().contains("package") {
                                    cpu_pkg = Some(t);
                                }
                                cpu_max = Some(cpu_max.map_or(t, |m: f64| m.max(t)));
                            }
                        }
                    }
                }
                "pch_cannonlake" | "pch_cometlake" | "pch_skylake" => {
                    pch = read_num::<f64>(dir.join("temp1_input")).map(|v| v / 1000.0);
                }
                "iwlwifi_1" => {
                    wifi = read_num::<f64>(dir.join("temp1_input")).map(|v| v / 1000.0);
                }
                "acpitz" => {
                    ambient = read_num::<f64>(dir.join("temp1_input")).map(|v| v / 1000.0);
                }
                "nvme" => {
                    ssd_sysfs = read_num::<f64>(dir.join("temp1_input")).map(|v| v / 1000.0);
                }
                _ => {}
            }
        }
    }
    json!({
        "cpu": cpu_pkg.or(cpu_max).map(crate::pricing::round1),
        "cpu_max": cpu_max.map(crate::pricing::round1),
        "pch": pch.map(crate::pricing::round1),
        "wifi": wifi.map(crate::pricing::round1),
        "ambient": ambient.map(crate::pricing::round1),
        "fan_rpm": fan.map(|f| f.round()),
        "ssd_sysfs": ssd_sysfs.map(crate::pricing::round1),
    })
}

pub fn collect_gpu() -> Value {
    let out = run(
        "nvidia-smi",
        &[
            "--query-gpu=name,temperature.gpu,pstate,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ],
    );
    let text = match out {
        Some(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => return json!({ "present": false }),
    };
    let line = text.lines().next().unwrap_or("");
    let f: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if f.len() < 6 {
        return json!({ "present": false });
    }
    json!({
        "present": true,
        "name": f[0],
        "temp": f[1].parse::<f64>().ok().map(crate::pricing::round1),
        "pstate": f[2],
        "util": f[3].parse::<f64>().ok(),
        "mem_used_mb": f[4].parse::<f64>().ok(),
        "mem_total_mb": f[5].parse::<f64>().ok(),
    })
}

pub fn collect_battery() -> Value {
    let base = PathBuf::from("/sys/class/power_supply/BAT0");
    if !base.exists() {
        return json!({ "present": false });
    }
    let capacity = read_num::<f64>(base.join("capacity"));
    let status = read_str(base.join("status")).unwrap_or_default();
    let voltage = read_num::<f64>(base.join("voltage_now")).map(|v| v / 1_000_000.0);
    let full = read_num::<f64>(base.join("charge_full"))
        .or_else(|| read_num::<f64>(base.join("energy_full")))
        .map(|v| v / 1_000_000.0);
    let design = read_num::<f64>(base.join("charge_full_design"))
        .or_else(|| read_num::<f64>(base.join("energy_full_design")))
        .map(|v| v / 1_000_000.0);
    let cycles = read_num::<f64>(base.join("cycle_count"));
    let current = read_num::<f64>(base.join("current_now")).map(|v| v / 1_000_000.0);
    let health = match (full, design) {
        (Some(a), Some(b)) if b > 0.0 => Some(crate::pricing::round1((a / b * 100.0).min(150.0))),
        _ => None,
    };
    json!({
        "present": true,
        "capacity": capacity,
        "status": status,
        "voltage_v": voltage.map(|v| (v * 100.0).round() / 100.0),
        "health_pct": health,
        "wear_pct": health.map(|h| crate::pricing::round1((100.0 - h).max(0.0))),
        "cycles": cycles,
        "full_wh": full.map(|c| crate::pricing::round1(c * voltage.unwrap_or(11.4))),
        "current_a": current,
        "end_threshold": read_num::<f64>(base.join("charge_control_end_threshold")),
    })
}

// --------------------------------------------------------------------- disks

/// `(used_gb, total_gb)` of a mount point.
pub fn df_usage(path: &Path) -> (f64, f64) {
    if let Some(o) = run("df", &["-P", "-B1", &path.to_string_lossy()]) {
        let text = String::from_utf8_lossy(&o.stdout);
        if let Some(line) = text.lines().nth(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() >= 4 {
                let size = f[1].parse::<f64>().unwrap_or(0.0);
                let used = f[2].parse::<f64>().unwrap_or(0.0);
                let gb = 1024.0 * 1024.0 * 1024.0;
                return (used / gb, size / gb);
            }
        }
    }
    (0.0, 0.0)
}

/// Read SMART attributes with `-n standby` so a sleeping disk is left asleep.
///
/// For the spinning disk `standby_safe` must always be `true`: `smartctl -n
/// standby` returns immediately (exit bit 1) when the platters are parked.
pub fn smartctl(dev: &Path, standby_safe: bool) -> Option<Value> {
    let devs = dev.to_string_lossy().to_string();
    let mut args: Vec<&str> = Vec::new();
    if standby_safe {
        args.push("-n");
        args.push("standby");
    }
    args.push("-A");
    args.push("-H");
    args.push("-i");
    args.push(&devs);
    let out = run("/usr/sbin/smartctl", &args).or_else(|| run("smartctl", &args))?;
    let code = out.status.code().unwrap_or(-1);
    // bit 1 (value 2) == device in STANDBY / sleep mode: do not touch it
    if code & 2 == 2 {
        return Some(json!({ "state": "STANDBY" }));
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut health = "UNKNOWN".to_string();
    let mut temp_c: Option<f64> = None;
    let mut poh: Option<f64> = None;
    let mut reallocated: Option<f64> = None;
    let mut model: Option<String> = None;
    let mut capacity: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.contains("SMART overall-health self-assessment test result:") {
            let tail = l.split(':').nth(1).unwrap_or("").trim();
            health = tail.split_whitespace().next().unwrap_or("UNKNOWN").to_string();
        } else if l.starts_with("Device Model:") || l.starts_with("Model Number:") {
            model = l.split_once(':').map(|x| x.1).map(|s| s.trim().to_string());
        } else if l.starts_with("User Capacity:") {
            capacity = l.split_once(':').map(|x| x.1).map(|s| s.trim().to_string());
        } else if l.starts_with("Temperature:") {
            if temp_c.is_none() {
                temp_c = l.split_whitespace().nth(1).and_then(|x| x.parse::<f64>().ok());
            }
        } else {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() >= 10 && f[0].chars().all(|c| c.is_ascii_digit()) {
                let id: i32 = f[0].parse().unwrap_or(0);
                let raw = f[9];
                match id {
                    194 | 190 => {
                        if temp_c.is_none() {
                            if let Ok(v) = raw.parse::<f64>() {
                                if v > 0.0 && v < 120.0 {
                                    temp_c = Some(v);
                                }
                            }
                        }
                    }
                    9 => poh = raw.parse::<f64>().ok(),
                    5 => reallocated = raw.parse::<f64>().ok(),
                    _ => {}
                }
            }
        }
    }
    Some(json!({
        "state": "ACTIVE",
        "health": health,
        "temp_c": temp_c,
        "power_on_hours": poh,
        "reallocated": reallocated,
        "model": model,
        "capacity": capacity,
    }))
}

/// Both disks with capacity, usage and SMART state.
///
/// The HDD is only probed with `-n standby`; when it reports STANDBY the last
/// known SMART values are reused (from memory, then from the database), so the
/// dashboard shows real data without ever spinning the platters up.
pub fn collect_disks(
    cfg: &Config,
    devices: &Devices,
    cache: &HashMap<String, Value>,
) -> Value {
    let mut out: Vec<Value> = Vec::new();

    let ssd_dev = PathBuf::from(&devices.ssd);
    let (s_used, s_size) = df_usage(Path::new("/"));
    let mut ssd = json!({
        "key": "ssd",
        "label": "System SSD",
        "device": ssd_dev.to_string_lossy(),
        "mount": "/",
        "used_gb": s_used.round(),
        "total_gb": s_size.round(),
        "pct": if s_size > 0.0 { crate::pricing::round1(s_used / s_size * 100.0) } else { 0.0 },
        "smart": Value::Null,
    });
    if let Some(s) = smartctl(&ssd_dev, false) {
        ssd["smart"] = s;
    }
    out.push(ssd);

    let hdd_dev = PathBuf::from(&devices.hdd);
    let (h_used, h_size) = df_usage(&cfg.nas_mount);
    let last = cache.get("hdd").cloned().unwrap_or(Value::Null);
    let mut hdd_smart = Value::Null;
    if let Some(s) = smartctl(&hdd_dev, true) {
        if s.get("state").and_then(|v| v.as_str()) == Some("STANDBY") {
            hdd_smart = json!({
                "state": "STANDBY",
                "health": last.get("health").cloned().unwrap_or(json!("PASSED")),
                "temp_c": last.get("temp_c").cloned().unwrap_or(Value::Null),
                "power_on_hours": last.get("power_on_hours").cloned().unwrap_or(Value::Null),
                "reallocated": last.get("reallocated").cloned().unwrap_or(Value::Null),
                "model": last.get("model").cloned().unwrap_or(Value::Null),
                "capacity": last.get("capacity").cloned().unwrap_or(Value::Null),
                "stale": true,
            });
        } else {
            hdd_smart = s.clone();
            hdd_smart["stale"] = json!(false);
        }
    }
    out.push(json!({
        "key": "hdd",
        "label": "NAS HDD",
        "device": hdd_dev.to_string_lossy(),
        "mount": cfg.nas_mount.to_string_lossy(),
        "used_gb": h_used.round(),
        "total_gb": h_size.round(),
        "pct": if h_size > 0.0 { crate::pricing::round1(h_used / h_size * 100.0) } else { 0.0 },
        "smart": hdd_smart,
    }));

    Value::Array(out)
}

// ------------------------------------------------------------------ services

/// English display name for a unit.
pub fn service_label(unit: &str) -> String {
    let base = unit.strip_suffix(".socket").unwrap_or(unit);
    let base = base.strip_suffix(".service").unwrap_or(base);
    let known = match base {
        "smbd" | "smb" => "Samba (SMB share)",
        "hd-idle" => "HDD spindown daemon",
        "cockpit" => "Cockpit web console",
        "gnome-remote-desktop" => "GNOME Remote Desktop",
        "ssh" | "sshd" => "SSH server",
        "tailscaled" | "tailscale" => "Tailscale VPN",
        "g7-monitor" => "g7-monitor",
        "docker" => "Docker",
        "nginx" => "nginx",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    // humanize: replace -_ with spaces, capitalize words
    base.split(['-', '_', '.'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One entry per configured unit: managed units first, then monitored-only.
pub fn collect_services(cfg: &Config) -> Value {
    let mut out = Vec::new();
    for unit in cfg
        .managed_services
        .iter()
        .chain(cfg.monitored_only_services.iter())
    {
        let o = run("systemctl", &["is-active", unit]);
        let state = o
            .as_ref()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let active = o.as_ref().map(|o| o.status.success()).unwrap_or(false) && state == "active";
        out.push(json!({
            "label": service_label(unit),
            "unit": unit,
            "state": state,
            "active": active,
            // computed from the backend allowlist so clients never keep their
            // own copy of the service lists
            "manageable": cfg.manageable_unit(unit).is_some(),
            "protected": cfg.is_protected(unit),
        }));
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_labels_are_english_and_readable() {
        assert_eq!(service_label("smbd"), "Samba (SMB share)");
        assert_eq!(service_label("cockpit.socket"), "Cockpit web console");
        assert_eq!(service_label("gnome-remote-desktop.service"), "GNOME Remote Desktop");
        assert_eq!(service_label("ssh.socket"), "SSH server");
        assert_eq!(service_label("tailscaled"), "Tailscale VPN");
        assert_eq!(service_label("my-custom-daemon"), "My Custom Daemon");
        assert_eq!(service_label("g7-monitor"), "g7-monitor");
    }

    #[test]
    fn proc_stat_parses_aggregate_and_every_core() {
        let text = "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 25 0 25 450 0 0 0 0 0 0\ncpu1 75 0 75 350 0 0 0 0 0 0\ncpu2 10 0 10 980 0 0 0 0 0 0\nintr 5\nctxt 7\n";
        let s = parse_proc_stat(text);
        assert_eq!(s.len(), 4, "aggregate + 3 cores");
        assert_eq!(s[0].total, 1000);
        assert_eq!(s[0].idle, 800);
        assert_eq!((s[1].total, s[1].idle), (500, 450));
        assert_eq!((s[3].total, s[3].idle), (1000, 980));
        // iowait (field 5) counts as idle
        let with_iowait = parse_proc_stat("cpu 0 0 0 10 5 0 0 0\n");
        assert_eq!(with_iowait[0].idle, 15);
        // index 0 is always the aggregate, zeroed when /proc/stat is unreadable
        assert_eq!(parse_proc_stat(""), vec![CpuSample::default()]);
        // junk lines are skipped, never panicking
        assert_eq!(
            parse_proc_stat("cpu; bogus\ncpux 1 2 3 4\n"),
            vec![CpuSample::default()]
        );
    }

    #[test]
    fn per_core_usage_is_computed_for_each_core() {
        let prev = parse_proc_stat("cpu 100 0 100 800\ncpu0 0 0 0 100\ncpu1 0 0 0 100\n");
        // core 0 fully busy, core 1 fully idle, aggregate halfway
        let cur = parse_proc_stat("cpu 200 0 100 900\ncpu0 100 0 0 100\ncpu1 0 0 0 200\n");
        let (agg, cores) = cpu_usage(&prev, &cur);
        assert_eq!(cores.len(), 2);
        assert_eq!(cores[0], 100.0);
        assert_eq!(cores[1], 0.0);
        assert_eq!(agg, 50.0);
        // no elapsed time and mismatched snapshots never divide by zero
        assert_eq!(cpu_usage(&cur, &cur).0, 0.0);
        assert_eq!(cpu_usage(&[], &cur).1.len(), 0);
        let (_, short) = cpu_usage(&prev, &cur[..2]);
        assert_eq!(short.len(), 1);
    }

    #[test]
    fn cpu_json_exposes_one_entry_per_core() {
        let mut prev = None;
        let first = collect_cpu_ram(&mut prev);
        let cores = first.get("cores").and_then(|c| c.as_array()).expect("cores array");
        assert!(!cores.is_empty(), "at least one core on any Linux box");
        assert_eq!(
            first.get("core_count").and_then(|c| c.as_u64()),
            Some(cores.len() as u64)
        );
        let second = collect_cpu_ram(&mut prev);
        assert_eq!(
            second.get("cores").and_then(|c| c.as_array()).map(|a| a.len()),
            Some(cores.len())
        );
    }

    #[test]
    fn proc_collectors_return_json_objects() {
        // These read the real /proc of the test machine; they must never panic.
        assert!(collect_cpu_ram(&mut None).is_object());
        // dynamic host metadata: the model is read, never hardcoded
        let cpu = collect_cpu_ram(&mut None);
        assert!(cpu.get("model").and_then(|m| m.as_str()).map(|m| !m.is_empty()).unwrap_or(false));
        assert!(collect_temps().is_object());
        let battery = collect_battery();
        assert!(battery.is_object() && battery.get("present").is_some());
    }

    #[test]
    fn cpu_model_is_parsed_or_falls_back() {
        let text = "processor\t: 0\nmodel name\t: Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz\ncpu MHz\t\t: 1800.000\n";
        assert_eq!(cpu_model_from(text), "Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz");
        let arm = "processor\t: 0\nmodel name\t: ARMv8 Processor rev 1 (v8l)\n";
        assert_eq!(cpu_model_from(arm), "ARMv8 Processor rev 1 (v8l)");
        let hardware = "Hardware\t: BCM2835\n";
        assert_eq!(cpu_model_from(hardware), "BCM2835");
        assert_eq!(cpu_model_from(""), "Unknown CPU");
        // a bare numeric `processor` line is not a model name
        assert_eq!(cpu_model_from("processor : 3\n"), "Unknown CPU");
    }

    #[test]
    fn services_carry_manageable_and_protected_flags() {
        let cfg = Config::from_raw(&crate::config::Raw::default());
        let svc = collect_services(&cfg);
        let arr = svc.as_array().expect("services is an array");
        assert!(!arr.is_empty());
        for s in arr {
            assert!(s.get("manageable").and_then(|v| v.as_bool()).is_some(), "{s}");
            assert!(s.get("protected").and_then(|v| v.as_bool()).is_some(), "{s}");
        }
        let find = |unit: &str| arr.iter().find(|s| s.get("unit").and_then(|u| u.as_str()) == Some(unit)).cloned().unwrap();
        assert_eq!(find("smbd").get("manageable").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(find("smbd").get("protected").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(find("tailscaled").get("manageable").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(find("tailscaled").get("protected").and_then(|v| v.as_bool()), Some(true));
    }
}
