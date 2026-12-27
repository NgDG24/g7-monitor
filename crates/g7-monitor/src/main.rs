//! g7-monitor - self-hosted home-lab telemetry server.
//!
//! One binary: axum HTTP server + sysfs/procfs collectors + SQLite history.
//! Every value comes from the local machine; nothing is sent anywhere.

// Test fixtures start from `AlertInput::default()` / `Settings::default()` and
// override the one or two fields the case is about; a full struct literal would
// spell out fields the test does not care about.
#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

mod alerts;
mod api;
mod config;
mod db;
mod detect;
mod docker;
mod ioinfo;
mod notify;
mod pricing;
mod settings;
mod state;
mod sysfs;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::{
    routing::{get, post},
    Router,
};
use serde_json::{json, Value};

use crate::config::Config;
use crate::pricing::{now_unix, round1};
use crate::settings::Settings;
use crate::state::App;
use crate::sysfs::{read_num, read_str, run};

// ------------------------------------------------------------- RAPL power

struct RaplDomain {
    dir: PathBuf,
    max: u64,
    prev: Option<u64>,
}

struct Rapl {
    psys: Option<RaplDomain>,
    pkg: Option<RaplDomain>,
    dram: Option<RaplDomain>,
}

impl Rapl {
    fn discover() -> Rapl {
        let mut r = Rapl { psys: None, pkg: None, dram: None };
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/sys/class/powercap") {
            for e in rd.flatten() {
                let p = e.path();
                if p.join("name").exists() && p.join("energy_uj").exists() {
                    dirs.push(p);
                }
            }
        }
        dirs.sort();
        for d in dirs {
            let name = read_str(d.join("name")).unwrap_or_default();
            let max = read_num::<u64>(d.join("max_energy_range_uj")).unwrap_or(u64::MAX);
            let dom = RaplDomain { dir: d.clone(), max, prev: None };
            match name.as_str() {
                "psys" => r.psys = Some(dom),
                "package-0" => r.pkg = Some(dom),
                "dram" => r.dram = Some(dom),
                _ => {}
            }
        }
        r
    }
}

fn rapl_watts(dom: &mut Option<RaplDomain>, dt: f64) -> Option<f64> {
    let d = dom.as_mut()?;
    let cur = read_num::<u64>(d.dir.join("energy_uj"))?;
    let out = match d.prev {
        Some(p) if cur >= p => (cur - p) as f64,
        Some(p) => (cur as u128 + d.max as u128 - p as u128) as f64,
        None => {
            d.prev = Some(cur);
            return None;
        }
    };
    d.prev = Some(cur);
    Some((out / 1_000_000.0 / dt).max(0.0))
}

/// Sample the power counters and publish modelled wall power.
///
/// When the firmware exposes a `psys` domain we use it; otherwise the wall power
/// is modelled as `(package + dram + platform_base_w) * adapter_factor`, where
/// `platform_base_w` is user calibratable from the dashboard.
fn power_loop(app: Arc<App>) {
    let mut rapl = Rapl::discover();
    let mut last_t = Instant::now();
    let mut miss = 0u32;
    let mut tick: u64 = 0;
    loop {
        let t = Instant::now();
        let dt = (t - last_t).as_secs_f64().max(0.001);
        last_t = t;
        if rapl.psys.is_none() || rapl.pkg.is_none() {
            miss += 1;
            if miss % 15 == 0 {
                rapl = Rapl::discover();
            }
        }
        let psys_w = rapl_watts(&mut rapl.psys, dt);
        let cpu_w = rapl_watts(&mut rapl.pkg, dt);
        let dram_w = rapl_watts(&mut rapl.dram, dt);
        tick += 1;
        if tick >= 2 {
            let settings = app.settings_snapshot();
            let factor = settings.adapter_factor;
            let base = settings.platform_base_w;
            let cpu_v = cpu_w.unwrap_or(0.0);
            let dram_v = dram_w.unwrap_or(0.0);
            // psys must exceed package power by a sane margin; if the firmware does
            // not implement the psys domain, model it from package + platform.
            let rapl_ok = psys_w.map(|p| p > cpu_v * 1.2 + 0.5).unwrap_or(false);
            let psys = if rapl_ok { psys_w.unwrap_or(0.0) } else { cpu_v + dram_v + base };
            let wall = psys * factor;
            let kwh = wall * dt / 3_600_000.0;
            if let Ok(mut p) = app.pending_kwh.lock() {
                *p += kwh;
            }
            app.live_set(
                "power",
                json!({
                    "psys_w": round1(psys),
                    "psys_raw": round1(psys_w.unwrap_or(0.0)),
                    "psys_source": if rapl_ok { "rapl" } else { "model" },
                    "cpu_w": round1(cpu_v),
                    "dram_w": round1(dram_v),
                    "wall_w": round1(wall),
                    "adapter_factor": factor,
                    "platform_base_w": base,
                    "rapl_ok": rapl_ok,
                }),
            );
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ------------------------------------------------------------------ loops

fn cpu_loop(app: Arc<App>) {
    let mut prev: Option<Vec<sysfs::CpuSample>> = None;
    loop {
        app.live_set("cpu", sysfs::collect_cpu_ram(&mut prev));
        app.live_set("uptime_sec", json!(sysfs::read_uptime()));
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn temp_loop(app: Arc<App>) {
    loop {
        app.live_set("temps", sysfs::collect_temps());
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn gpu_loop(app: Arc<App>) {
    loop {
        app.live_set("gpu", sysfs::collect_gpu());
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn battery_loop(app: Arc<App>) {
    loop {
        app.live_set("battery", sysfs::collect_battery());
        std::thread::sleep(Duration::from_secs(10));
    }
}

fn service_loop(app: Arc<App>) {
    loop {
        app.live_set("services", sysfs::collect_services(&app.cfg));
        std::thread::sleep(Duration::from_secs(15));
    }
}

fn disk_loop(app: Arc<App>) {
    loop {
        app.live_set("disks", api::disks_snapshot(&app));
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// Cached IP addresses: refreshed every minute so requests never shell out.
fn addr_loop(app: Arc<App>) {
    loop {
        let addrs = detect::detect_addrs();
        app.live_set(
            "addrs",
            json!({
                "tailscale_ip": addrs.tailscale_ip,
                "lan_ip": addrs.lan_ip,
                "default_iface": addrs.default_iface,
                "interfaces": addrs.ifaces
                    .iter()
                    .map(|(name, ip)| json!({ "name": name, "ip": ip }))
                    .collect::<Vec<_>>(),
            }),
        );
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// Network throughput from `/proc/net/dev` (2 s samples).
fn net_loop(app: Arc<App>) {
    let mut prev = ioinfo::parse_net_dev(&std::fs::read_to_string("/proc/net/dev").unwrap_or_default());
    std::thread::sleep(Duration::from_secs(2));
    let mut last = Instant::now();
    loop {
        let text = std::fs::read_to_string("/proc/net/dev").unwrap_or_default();
        let cur = ioinfo::parse_net_dev(&text);
        let dt = last.elapsed().as_secs_f64().max(0.001);
        last = Instant::now();
        let prefer = app.live_str("addrs", "default_iface");
        let rates = ioinfo::net_rates(&prev, &cur, dt, prefer.as_deref());
        prev = cur;
        let addrs = app.live_val("addrs", "").unwrap_or(Value::Null);
        app.live_set(
            "net",
            json!({
                "iface": rates.iface,
                "rx_bytes_per_sec": round1(rates.rx_bytes_per_sec),
                "tx_bytes_per_sec": round1(rates.tx_bytes_per_sec),
                "rx_total_bytes": rates.rx_total_bytes,
                "tx_total_bytes": rates.tx_total_bytes,
                "tailscale_ip": addrs.get("tailscale_ip").cloned().unwrap_or(Value::Null),
                "lan_ip": addrs.get("lan_ip").cloned().unwrap_or(Value::Null),
                "interfaces": rates
                    .per_iface
                    .iter()
                    .map(|(name, rx, tx)| json!({
                        "name": name,
                        "rx_bytes_per_sec": round1(*rx),
                        "tx_bytes_per_sec": round1(*tx),
                    }))
                    .collect::<Vec<_>>(),
            }),
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Disk throughput from `/proc/diskstats` (2 s samples, never wakes the HDD).
fn io_loop(app: Arc<App>) {
    let ssd_name = detect::kernel_name(&app.devices.ssd);
    let hdd_name = detect::kernel_name(&app.devices.hdd);
    let ssd_sector = ioinfo::sector_size(&ssd_name);
    let hdd_sector = ioinfo::sector_size(&hdd_name);
    let mut prev = ioinfo::parse_diskstat(&std::fs::read_to_string("/proc/diskstats").unwrap_or_default());
    std::thread::sleep(Duration::from_secs(2));
    let mut last = Instant::now();
    loop {
        let text = std::fs::read_to_string("/proc/diskstats").unwrap_or_default();
        let cur = ioinfo::parse_diskstat(&text);
        let dt = last.elapsed().as_secs_f64().max(0.001);
        last = Instant::now();
        let (ssd_r, ssd_w) = ioinfo::disk_rate(&prev, &cur, &ssd_name, dt, ssd_sector);
        let (hdd_r, hdd_w) = ioinfo::disk_rate(&prev, &cur, &hdd_name, dt, hdd_sector);
        prev = cur;
        app.live_set(
            "io",
            json!({
                "ssd_device": app.devices.ssd,
                "ssd_read_bps": round1(ssd_r),
                "ssd_write_bps": round1(ssd_w),
                "hdd_device": app.devices.hdd,
                "hdd_read_bps": round1(hdd_r),
                "hdd_write_bps": round1(hdd_w),
            }),
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn sample_loop(app: Arc<App>) {
    std::thread::sleep(Duration::from_secs(5));
    loop {
        let ts = now_unix();
        let cpu_pct = app.live_num("cpu", "pct").unwrap_or(0.0);
        let ram_pct = app.live_num("cpu", "ram_pct").unwrap_or(0.0);
        let cpu_temp = app.live_num("temps", "cpu");
        let gpu_temp = app.live_num("gpu", "temp");
        let psys_w = app.live_num("power", "psys_w").unwrap_or(0.0);
        let wall_w = app.live_num("power", "wall_w").unwrap_or(0.0);
        let net_rx_mbps = app.live_num("net", "rx_bytes_per_sec").map(|v| v * 8.0 / 1_000_000.0);
        let net_tx_mbps = app.live_num("net", "tx_bytes_per_sec").map(|v| v * 8.0 / 1_000_000.0);
        if let Ok(db) = app.db.lock() {
            let _ = db.execute(
                "INSERT INTO samples(ts,cpu_pct,ram_pct,cpu_temp,gpu_temp,psys_w,wall_w,net_rx_mbps,net_tx_mbps) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rusqlite::params![ts, cpu_pct, ram_pct, cpu_temp, gpu_temp, psys_w, wall_w, net_rx_mbps, net_tx_mbps],
            );
            let _ = db.execute(
                "DELETE FROM samples WHERE ts < ?1",
                rusqlite::params![ts - api::KEEP_SECS],
            );
        }
        std::thread::sleep(Duration::from_secs(api::SAMPLE_SECS as u64));
    }
}

/// Persist accumulated energy every 10 s so a restart loses at most a few watt-seconds.
fn energy_loop(app: Arc<App>) {
    std::thread::sleep(Duration::from_secs(10));
    loop {
        let ts = now_unix();
        let pending = app.pending_kwh.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or(0.0);
        if pending > 0.0 {
            if let Ok(db) = app.db.lock() {
                let _ = db.execute(
                    "INSERT INTO energy_daily(day,kwh) VALUES(?1,?2) \
                     ON CONFLICT(day) DO UPDATE SET kwh = kwh + excluded.kwh",
                    rusqlite::params![pricing::vn_date(ts), pending],
                );
            }
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

// ------------------------------------------------------------------- main

fn main() {
    let cfg = Arc::new(Config::load());
    let db_path = cfg.db_path.clone();
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = match db::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot open database {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };
    match db::migrate(&conn) {
        Ok(applied) if !applied.is_empty() => {
            eprintln!("schema migrations applied: {}", applied.join(", "));
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("schema migration failed: {e}");
            std::process::exit(1);
        }
    }

    let settings = Settings::load(&conn);
    if let Err(e) = settings.save_defaults(&conn) {
        eprintln!("cannot seed default settings: {e}");
    }
    let settings = Settings::load(&conn);

    // last known HDD SMART data, so the badge survives a restart while the disk sleeps
    let mut cache = HashMap::new();
    if let Ok(v) = conn.query_row(
        "SELECT value FROM settings WHERE key='smart_cache_hdd'",
        [],
        |r| r.get::<_, String>(0),
    ) {
        if let Ok(v) = serde_json::from_str::<Value>(&v) {
            cache.insert("hdd".to_string(), v);
        }
    }

    let devices = detect::resolve_devices(&cfg);
    eprintln!(
        "g7-monitor {} | db {} | web {} | hdd {} | ssd {}",
        env!("CARGO_PKG_VERSION"),
        db_path.display(),
        cfg.web_dir.display(),
        devices.hdd,
        devices.ssd
    );
    if let Some(parent) = Path::new(&cfg.web_dir).parent() {
        if !parent.exists() {
            eprintln!("note: {} does not exist yet - build web/ and copy dist/*", parent.display());
        }
    }

    let app = Arc::new(App {
        cfg: cfg.clone(),
        devices,
        db: std::sync::Mutex::new(conn),
        settings: RwLock::new(settings),
        live: RwLock::new(json!({})),
        pending_kwh: std::sync::Mutex::new(0.0),
        smart_cache: std::sync::Mutex::new(cache),
        notifier: std::sync::Mutex::new(notify::Notifier::default()),
    });

    // ---- collectors (background threads, all non-blocking / fail-soft)
    for spawn in [
        power_loop as fn(Arc<App>),
        cpu_loop,
        temp_loop,
        gpu_loop,
        battery_loop,
        service_loop,
        disk_loop,
        addr_loop,
        net_loop,
        io_loop,
        sample_loop,
        energy_loop,
    ] {
        let a = app.clone();
        std::thread::spawn(move || spawn(a));
    }

    // ---- http server
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let bind = cfg.bind.clone();
    // the Docker poller and the alert dispatcher need the async runtime
    {
        let a = app.clone();
        let _docker_task = rt.spawn(async move { docker::monitor_loop(a).await });
        let a = app.clone();
        let _notify_task = rt.spawn(async move { notify::monitor_loop(a).await });
    }
    rt.block_on(async move {
        let router = Router::new()
            .route("/api/stats", get(api::api_stats))
            .route("/api/history", get(api::api_history))
            .route("/api/processes", get(api::api_processes))
            .route("/api/logs", get(api::api_logs))
            .route("/api/export.csv", get(api::api_export_csv))
            .route("/api/settings", get(api::api_settings_get).post(api::api_settings))
            .route("/api/action", post(api::api_action))
            .route("/api/alerts/test", post(api::api_alerts_test))
            .fallback(api::static_files)
            .with_state(app);
        let listener = match tokio::net::TcpListener::bind(&bind).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("bind {bind} failed: {e}");
                std::process::exit(1);
            }
        };
        let local = listener.local_addr().map(|a| a.to_string()).unwrap_or(bind.clone());
        eprintln!("g7-monitor listening on http://{local}");
        if let Err(e) = axum::serve(listener, router).await {
            eprintln!("server error: {e}");
            run("systemctl", &["status", "--no-pager", "g7-monitor"]);
        }
    });
}
