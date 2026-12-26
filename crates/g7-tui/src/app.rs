//! Interactive state, focused input modes, pricing math, and API side effects.

use crate::api::{Client, Disk, Logs, Service, Settings, Stats};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::time::{Duration, Instant};

pub const TAB_TITLES: [&str; 4] = ["Overview", "Hardware", "Processes & Services", "Energy & Billing"];
pub const TOAST_SECS: u64 = 6;

pub fn tab_label(index: usize) -> String {
    format!("[{}] {}", index + 1, TAB_TITLES[index])
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Cpu,
    Mem,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "RAM",
        }
    }
}

/// An action waiting for an explicit yes/no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    Spindown,
    Reboot,
    Poweroff,
    Service { verb: &'static str, unit: String, label: String },
}

impl Pending {
    pub fn prompt(&self) -> String {
        match self {
            Pending::Spindown => "Spin down the HDD now?".to_string(),
            Pending::Reboot => "REBOOT this machine?".to_string(),
            Pending::Poweroff => "POWER OFF this machine?".to_string(),
            Pending::Service { verb, unit, label } => format!("{verb} {label} ({unit})?"),
        }
    }

    pub fn risk(&self) -> &'static str {
        match self {
            Pending::Spindown => "Disk access pauses until the next read or write wakes the drive.",
            Pending::Reboot => "All remote sessions and shared files will be disconnected.",
            Pending::Poweroff => "The machine must be switched on locally after shutting down.",
            Pending::Service { .. } => "The service may be unavailable for a few seconds.",
        }
    }
}

pub struct Toast {
    pub msg: String,
    pub bad: bool,
    pub at: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct LogView {
    pub service: String,
    pub lines: Vec<String>,
    pub scroll: usize,
}

pub struct App {
    pub client: Client,
    pub interval: u64,
    pub paused: bool,
    pub tab: usize,
    pub stats: Option<Stats>,
    pub hist: Option<crate::api::History>,
    pub procs: Option<crate::api::Processes>,
    pub error: Option<String>,
    pub last_ok: Option<Instant>,
    pub last_fetch: Option<Instant>,
    pub toast: Option<Toast>,
    pub confirm: Option<Pending>,
    pub show_help: bool,
    pub search_mode: bool,
    pub process_filter: String,
    pub logs: Option<LogView>,
    /// Simulated extra wall load in whole watts (0..=100, step 5).
    pub extra_w: i32,
    pub proc_sel: usize,
    pub sort: SortKey,
    pub svc_sel: usize,
}

impl App {
    pub fn new(client: Client, interval: u64) -> Self {
        Self {
            client,
            interval: interval.max(1),
            paused: false,
            tab: 0,
            stats: None,
            hist: None,
            procs: None,
            error: None,
            last_ok: None,
            last_fetch: None,
            toast: None,
            confirm: None,
            show_help: false,
            search_mode: false,
            process_filter: String::new(),
            logs: None,
            extra_w: 0,
            proc_sel: 0,
            sort: SortKey::Cpu,
            svc_sel: 0,
        }
    }

    // Fetching and transient messages.

    pub fn refresh_due(&self) -> bool {
        if self.paused {
            return false;
        }
        self.last_fetch.map_or(true, |t| t.elapsed() >= Duration::from_secs(self.interval))
    }

    /// Pull every read-only endpoint, retaining the last good payload on errors.
    pub fn refresh(&mut self) {
        self.last_fetch = Some(Instant::now());
        let mut errors = Vec::new();
        match self.client.stats() {
            Ok(stats) => {
                self.stats = Some(stats);
                self.last_ok = Some(Instant::now());
            }
            Err(error) => errors.push(error),
        }
        match self.client.history(24) {
            Ok(history) => self.hist = Some(history),
            Err(error) => errors.push(error),
        }
        match self.client.processes() {
            Ok(processes) => self.procs = Some(processes),
            Err(error) => errors.push(error),
        }
        self.error = if errors.is_empty() { None } else { Some(errors.join(" | ")) };
        self.clamp_selection();
    }

    pub fn toast(&mut self, msg: impl Into<String>, bad: bool) {
        self.toast = Some(Toast { msg: msg.into(), bad, at: Instant::now() });
    }

    pub fn active_toast(&self) -> Option<&Toast> {
        self.toast.as_ref().filter(|toast| toast.at.elapsed() < Duration::from_secs(TOAST_SECS))
    }

    // Derived live data.

    pub fn stats_ref(&self) -> Option<&Stats> {
        self.stats.as_ref()
    }

    pub fn disk(&self, key: &str) -> Option<&Disk> {
        self.stats.as_ref()?.disks.iter().find(|disk| disk.key == key)
    }

    /// Keep the backend order and add the monitor itself as a protected log source.
    pub fn services(&self) -> Vec<Service> {
        let mut services = self.stats.as_ref().map(|s| s.services.clone()).unwrap_or_default();
        if !services.iter().any(|service| service.unit == "g7-monitor") {
            services.push(Service {
                unit: "g7-monitor".into(),
                label: "Monitor API (logs only)".into(),
                state: "active".into(),
                active: true,
                manageable: false,
                protected: true,
            });
        }
        services
    }

    pub fn selected_service(&self) -> Option<Service> {
        self.services().into_iter().nth(self.svc_sel)
    }

    pub fn sorted_procs(&self) -> Vec<crate::api::Proc> {
        let filter = self.process_filter.trim().to_lowercase();
        let mut processes: Vec<_> = self
            .procs
            .as_ref()
            .map(|p| p.processes.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|process| {
                filter.is_empty()
                    || process.name.to_lowercase().contains(&filter)
                    || process.user.to_lowercase().contains(&filter)
            })
            .collect();
        match self.sort {
            SortKey::Cpu => processes.sort_by(|a, b| {
                b.cpu_pct.unwrap_or(0.0)
                    .partial_cmp(&a.cpu_pct.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            SortKey::Mem => processes.sort_by(|a, b| {
                b.mem_mb.unwrap_or(0.0)
                    .partial_cmp(&a.mem_mb.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
        }
        processes
    }

    pub fn alerts(&self) -> Vec<crate::api::Alert> {
        self.stats.as_ref().map(|s| s.alerts.clone()).unwrap_or_default()
    }

    pub fn alert_level(&self) -> &'static str {
        let alerts = self.alerts();
        if alerts.iter().any(|alert| alert.is_critical()) {
            "critical"
        } else if alerts.is_empty() {
            ""
        } else {
            "warning"
        }
    }

    pub fn alert_badge(&self) -> String {
        let alerts = self.alerts();
        if alerts.is_empty() {
            return "Healthy".into();
        }
        format!("! {} {}", alerts.len(), if alerts.len() == 1 { "alert" } else { "alerts" })
    }

    pub fn procs_visible(&self) -> usize {
        self.sorted_procs().len()
    }

    // Pricing calculations mirror the monitor.

    pub fn calc_vnd(settings: &Settings, kwh: f64) -> f64 {
        if kwh <= 0.0 {
            return 0.0;
        }
        if settings.pricing_mode == "fixed" {
            return kwh * settings.fixed_rate_vnd;
        }
        let vat = if (0.0..=100.0).contains(&settings.evn_vat_pct) { settings.evn_vat_pct / 100.0 } else { 0.08 };
        let raw = if settings.evn_mode == "progressive" {
            Self::evn_breakdown(settings, kwh).iter().map(|tier| tier.2).sum()
        } else {
            let index = (settings.evn_marginal_tier.clamp(1, 6) - 1) as usize;
            kwh * settings.evn_tiers_vnd.get(index).copied().unwrap_or(0.0)
        };
        raw * (1.0 + vat)
    }

    /// Progressive usage and pre-VAT cost for each of the six EVN tiers.
    pub fn evn_breakdown(settings: &Settings, kwh: f64) -> Vec<(usize, f64, f64)> {
        let upper_bounds = [50.0, 100.0, 200.0, 300.0, 400.0, f64::MAX];
        let mut remaining = kwh.max(0.0);
        let mut previous = 0.0;
        upper_bounds
            .iter()
            .enumerate()
            .map(|(index, bound)| {
                let span = if bound.is_finite() { bound - previous } else { f64::MAX };
                let used = remaining.min(span).max(0.0);
                remaining -= used;
                previous = *bound;
                let rate = settings.evn_tiers_vnd.get(index).copied().unwrap_or(0.0);
                (index + 1, used, used * rate)
            })
            .collect()
    }

    pub fn marginal_rate(settings: &Settings) -> f64 {
        Self::calc_vnd(settings, 1.0)
    }

    pub fn extra_kwh_month(&self) -> f64 {
        self.extra_w as f64 * 24.0 * 30.0 / 1000.0
    }

    pub fn extra_vnd_month(&self) -> f64 {
        let Some(stats) = &self.stats else { return 0.0 };
        let base = if stats.energy.proj_month_kwh > 0.0 {
            stats.energy.proj_month_kwh
        } else {
            stats.energy.proj30_kwh
        };
        Self::calc_vnd(&stats.settings, base + self.extra_kwh_month()) - Self::calc_vnd(&stats.settings, base)
    }

    pub fn projected_month_vnd(&self) -> f64 {
        let Some(stats) = &self.stats else { return 0.0 };
        let base = if stats.energy.proj_month_kwh > 0.0 {
            stats.energy.proj_month_kwh
        } else {
            stats.energy.proj30_kwh
        };
        Self::calc_vnd(&stats.settings, base + self.extra_kwh_month())
    }

    // Mutations.

    pub fn save_settings(&mut self, patch: serde_json::Value) {
        match self.client.save_settings(patch) {
            Ok(reply) if reply.ok => {
                if let Some(stats) = &mut self.stats {
                    if let Some(settings) = reply.settings {
                        stats.settings = settings;
                    }
                    if let Some(energy) = reply.energy {
                        stats.energy = energy;
                    }
                }
                let description = self.stats.as_ref().map(|s| s.energy.rate_desc.clone()).unwrap_or_default();
                self.toast(format!("Settings saved - {description}"), false);
            }
            Ok(reply) => self.toast(
                format!("Saving settings failed: {}", reply.error.unwrap_or_else(|| "unknown error".into())),
                true,
            ),
            Err(error) => self.toast(format!("Saving settings failed: {error}"), true),
        }
        self.last_fetch = None;
    }

    pub fn apply_pending(&mut self, pending: Pending) {
        let result = match &pending {
            Pending::Spindown => self.client.action("hdd_spindown", None),
            Pending::Reboot => self.client.action("reboot", None),
            Pending::Poweroff => self.client.action("poweroff", None),
            Pending::Service { verb, unit, .. } => self.client.action(&format!("service_{verb}"), Some(unit)),
        };
        let bad = matches!(&result, Ok(reply) if !reply.ok) || result.is_err();
        let message = match result {
            Ok(mut reply) => {
                if let Some(stats) = &mut self.stats {
                    if let Some(services) = reply.services.take() {
                        stats.services = services;
                    }
                    if let Some(disks) = reply.disks.take() {
                        stats.disks = disks;
                    }
                }
                reply.summary()
            }
            Err(error) => error,
        };
        self.toast(message, bad);
        self.last_fetch = None;
    }

    pub fn open_logs(&mut self) {
        let Some(service) = self.selected_service() else {
            self.toast("No service selected", true);
            return;
        };
        self.logs = Some(LogView { service: service.unit, lines: vec!["Loading logs...".into()], scroll: 0 });
        self.refresh_logs();
    }

    pub fn refresh_logs(&mut self) {
        let Some(view) = &mut self.logs else { return };
        match self.client.logs(&view.service, 80) {
            Ok(Logs { lines, error, .. }) => {
                view.lines = if let Some(error) = error.filter(|e| !e.is_empty()) {
                    vec![format!("Log request failed: {error}")]
                } else if lines.is_empty() {
                    vec!["No journal lines returned.".into()]
                } else {
                    lines
                };
                view.scroll = 0;
            }
            Err(error) => view.lines = vec![format!("Log request failed: {error}")],
        }
    }

    // Navigation, selection, mouse, and key handling.

    pub fn next_tab(&mut self) {
        self.tab = (self.tab + 1) % TAB_TITLES.len();
    }

    pub fn prev_tab(&mut self) {
        self.tab = (self.tab + TAB_TITLES.len() - 1) % TAB_TITLES.len();
    }

    fn clamp_selection(&mut self) {
        let service_count = self.services().len();
        self.svc_sel = if service_count == 0 { 0 } else { self.svc_sel.min(service_count - 1) };
        let process_count = self.procs_visible();
        self.proc_sel = if process_count == 0 { 0 } else { self.proc_sel.min(process_count - 1) };
    }

    fn scroll_processes(&mut self, down: bool, amount: usize) {
        if down {
            self.proc_sel = (self.proc_sel + amount).min(self.procs_visible().saturating_sub(1));
        } else {
            self.proc_sel = self.proc_sel.saturating_sub(amount);
        }
    }

    fn scroll_logs(&mut self, down: bool, amount: usize) {
        let Some(view) = &mut self.logs else { return };
        if down {
            view.scroll = (view.scroll + amount).min(view.lines.len().saturating_sub(1));
        } else {
            view.scroll = view.scroll.saturating_sub(amount);
        }
    }

    pub fn on_mouse(&mut self, mouse: MouseEvent, _width: u16, height: u16) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if mouse.row == 1 && self.confirm.is_none() => {
                let mut start = 0_u16;
                for (index, _) in TAB_TITLES.iter().enumerate() {
                    let end = start.saturating_add(tab_label(index).chars().count() as u16);
                    if mouse.column >= start && mouse.column < end {
                        self.tab = index;
                        return;
                    }
                    start = end.saturating_add(3);
                }
            }
            MouseEventKind::ScrollUp if self.logs.is_some() => self.scroll_logs(false, 3),
            MouseEventKind::ScrollDown if self.logs.is_some() => self.scroll_logs(true, 3),
            MouseEventKind::ScrollUp if self.tab == 2 => self.scroll_processes(false, 3),
            MouseEventKind::ScrollDown if self.tab == 2 => self.scroll_processes(true, 3),
            _ => {
                let _ = height;
            }
        }
    }

    /// Return true only when the entire application should quit.
    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }

        if self.show_help {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')) {
                self.show_help = false;
            }
            return false;
        }

        if self.logs.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => self.logs = None,
                KeyCode::Up => self.scroll_logs(false, 1),
                KeyCode::Down => self.scroll_logs(true, 1),
                KeyCode::PageUp => self.scroll_logs(false, 10),
                KeyCode::PageDown => self.scroll_logs(true, 10),
                KeyCode::Home => {
                    if let Some(view) = &mut self.logs {
                        view.scroll = 0;
                    }
                }
                KeyCode::End => self.scroll_logs(true, usize::MAX / 2),
                KeyCode::Char('r') => self.refresh_logs(),
                KeyCode::Char('?') => self.show_help = true,
                _ => {}
            }
            return false;
        }

        if self.search_mode {
            match key.code {
                KeyCode::Esc => {
                    self.search_mode = false;
                    self.process_filter.clear();
                    self.proc_sel = 0;
                }
                KeyCode::Enter => self.search_mode = false,
                KeyCode::Backspace => {
                    self.process_filter.pop();
                    self.proc_sel = 0;
                }
                KeyCode::Char(character) => {
                    self.process_filter.push(character);
                    self.proc_sel = 0;
                }
                _ => {}
            }
            return false;
        }

        if let Some(pending) = self.confirm.clone() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.confirm = None;
                    self.apply_pending(pending);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm = None;
                    self.toast("Cancelled", false);
                }
                _ => {}
            }
            return false;
        }

        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Esc if !self.process_filter.is_empty() => {
                self.process_filter.clear();
                self.proc_sel = 0;
            }
            KeyCode::Char('1') => self.tab = 0,
            KeyCode::Char('2') => self.tab = 1,
            KeyCode::Char('3') => self.tab = 2,
            KeyCode::Char('4') => self.tab = 3,
            KeyCode::Tab => self.next_tab(),
            KeyCode::BackTab => self.prev_tab(),
            KeyCode::Char('p') => {
                self.paused = !self.paused;
                self.toast(if self.paused { "Live updates paused" } else { "Live updates resumed" }, false);
                if !self.paused {
                    self.last_fetch = None;
                }
            }
            KeyCode::Char('r') => {
                self.last_fetch = None;
                self.refresh();
                self.toast("Data refreshed", false);
            }
            _ => match self.tab {
                0 | 1 => self.keys_hardware(key.code),
                2 => self.keys_processes(key.code),
                3 => self.keys_energy(key.code),
                _ => {}
            },
        }
        false
    }

    fn keys_hardware(&mut self, code: KeyCode) {
        if self.tab != 1 {
            return;
        }
        match code {
            KeyCode::Char('s') => self.confirm = Some(Pending::Spindown),
            KeyCode::Char('f') => match self.client.action("refresh_smart", None) {
                Ok(mut reply) => {
                    let bad = !reply.ok;
                    if let Some(disks) = reply.disks.take() {
                        if let Some(stats) = &mut self.stats {
                            stats.disks = disks;
                        }
                    }
                    self.toast(reply.summary(), bad);
                    self.last_fetch = None;
                }
                Err(error) => self.toast(error, true),
            },
            _ => {}
        }
    }

    fn request_service_action(&mut self, verb: &'static str) {
        let Some(service) = self.selected_service() else { return };
        if service.manageable && !service.protected {
            self.confirm = Some(Pending::Service { verb, unit: service.unit, label: service.label });
        } else if service.protected {
            self.toast(format!("{} is protected and cannot be changed", service.unit), true);
        } else {
            self.toast(format!("{} is monitored read-only", service.unit), true);
        }
    }

    fn keys_processes(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.scroll_processes(false, 1),
            KeyCode::Down => self.scroll_processes(true, 1),
            KeyCode::PageUp => self.scroll_processes(false, 10),
            KeyCode::PageDown => self.scroll_processes(true, 10),
            KeyCode::Char('/') => {
                self.search_mode = true;
                self.proc_sel = 0;
            }
            KeyCode::Char('c') => self.sort = SortKey::Cpu,
            KeyCode::Char('g') => self.sort = SortKey::Mem,
            KeyCode::Left | KeyCode::Char('k') => self.svc_sel = self.svc_sel.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('j') => {
                self.svc_sel = (self.svc_sel + 1).min(self.services().len().saturating_sub(1));
            }
            KeyCode::Char('l') => self.open_logs(),
            KeyCode::Enter | KeyCode::Char('x') => self.request_service_action("restart"),
            KeyCode::Char('u') => self.request_service_action("start"),
            KeyCode::Char('d') => self.request_service_action("stop"),
            KeyCode::Char('R') => self.confirm = Some(Pending::Reboot),
            KeyCode::Char('P') => self.confirm = Some(Pending::Poweroff),
            _ => {}
        }
    }

    fn keys_energy(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('m') => {
                let current = self.stats.as_ref().map(|s| s.settings.pricing_mode.clone()).unwrap_or_default();
                self.save_settings(serde_json::json!({ "pricing_mode": if current == "evn" { "fixed" } else { "evn" } }));
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.extra_w = (self.extra_w + 5).min(100);
                self.toast(format!("Simulated load: +{} W", self.extra_w), false);
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                self.extra_w = (self.extra_w - 5).max(0);
                self.toast(format!("Simulated load: +{} W", self.extra_w), false);
            }
            KeyCode::Char('t') | KeyCode::Char('T') => {
                let Some(settings) = self.stats.as_ref().map(|s| s.settings.clone()) else { return };
                let forward = code == KeyCode::Char('t');
                if settings.pricing_mode == "fixed" {
                    let rate = if forward {
                        (settings.fixed_rate_vnd + 500.0).min(100_000.0)
                    } else {
                        (settings.fixed_rate_vnd - 500.0).max(0.0)
                    };
                    self.save_settings(serde_json::json!({ "fixed_rate_vnd": rate }));
                } else {
                    let current = settings.evn_marginal_tier.clamp(1, 6);
                    let next = if forward {
                        if current == 6 { 1 } else { current + 1 }
                    } else if current == 1 {
                        6
                    } else {
                        current - 1
                    };
                    self.save_settings(serde_json::json!({ "evn_marginal_tier": next }));
                }
            }
            KeyCode::Char('b') | KeyCode::Char('B') => {
                let Some(current) = self.stats.as_ref().map(|s| s.settings.platform_base_w) else { return };
                let direction = if code == KeyCode::Char('b') { 1.0 } else { -1.0 };
                let value = platform_base_step(current, direction);
                self.save_settings(serde_json::json!({ "platform_base_w": value }));
            }
            _ => {}
        }
    }

    // One-shot plain-text report used by --once.

    pub fn once_report(&self) -> Result<String, String> {
        let stats = self.client.stats()?;
        let mut out = String::new();
        out.push_str(&format!("g7-tui {} | API {}\n", env!("CARGO_PKG_VERSION"), self.client.base()));
        out.push_str(&format!(
            "{} ({}) | up {}\n",
            if stats.host.trim().is_empty() { "unknown host" } else { stats.host.trim() },
            if stats.addr.is_empty() { "-" } else { &stats.addr },
            fmt_duration(stats.uptime_sec.unwrap_or(0.0))
        ));
        out.push_str(&format!("CPU MODEL {}\n", if stats.cpu.model.is_empty() { "unknown" } else { &stats.cpu.model }));
        out.push_str(&format!(
            "POWER  {} W wall | CPU {} W | RAM {} W | platform {} W | adapter x{}\n",
            fmt1(stats.power.wall_w),
            fmt1(stats.power.cpu_w),
            fmt1(stats.power.dram_w),
            fmt1(stats.power.platform_base_w),
            fmt2(stats.power.adapter_factor)
        ));
        out.push_str(&format!(
            "LOAD   cpu {}% | ram {}% ({}/{}) | gpu {}% | vram {}/{}\n",
            fmt1(stats.cpu.pct),
            fmt1(stats.cpu.ram_pct),
            fmt_mb(stats.cpu.ram_used_mb),
            fmt_mb(stats.cpu.ram_total_mb),
            fmt1(stats.gpu.util),
            fmt_mb(stats.gpu.mem_used_mb),
            fmt_mb(stats.gpu.mem_total_mb)
        ));
        out.push_str(&format!(
            "ENERGY today {} kWh / {} | month {} kWh / {} | 30 days {} kWh / {}\n",
            fmt3(Some(stats.energy.today_kwh)),
            vnd(stats.energy.today_vnd),
            fmt3(Some(stats.energy.month_kwh)),
            vnd(stats.energy.month_vnd),
            fmt3(Some(stats.energy.proj30_kwh)),
            vnd(stats.energy.proj30_vnd)
        ));
        out.push_str(&format!("RATE   {}\n", stats.energy.rate_desc));
        for disk in &stats.disks {
            out.push_str(&format!(
                "DISK   {} {}% | {} | {} | {} h\n",
                disk.label,
                fmt1(disk.pct),
                disk.smart.state,
                disk.smart.health,
                fmt0(disk.smart.power_on_hours)
            ));
        }
        out.push_str(&format!(
            "NET    {} | rx {} ({}) | tx {} ({})\n",
            if stats.net.iface.is_empty() { "-" } else { &stats.net.iface },
            mbps(stats.net.rx_bytes_per_sec),
            bytes_rate(stats.net.rx_bytes_per_sec),
            mbps(stats.net.tx_bytes_per_sec),
            bytes_rate(stats.net.tx_bytes_per_sec)
        ));
        out.push_str(&format!(
            "IO     SSD read {} write {} | HDD read {} write {}\n",
            bytes_rate(stats.io.ssd_read_bps),
            bytes_rate(stats.io.ssd_write_bps),
            bytes_rate(stats.io.hdd_read_bps),
            bytes_rate(stats.io.hdd_write_bps)
        ));
        if stats.alerts.is_empty() {
            out.push_str("ALERTS Healthy\n");
        } else {
            for alert in &stats.alerts {
                out.push_str(&format!("ALERT  {} | {} | {}\n", alert.severity.to_uppercase(), alert.title, alert.detail));
            }
        }
        let services: Vec<_> = stats.services.iter().map(|service| format!("{}={}", service.unit, service.state)).collect();
        out.push_str(&format!("SERVICES {}\n", services.join(" ")));
        Ok(out)
    }
}

pub fn platform_base_step(current: f64, direction: f64) -> f64 {
    ((current + direction * 0.5).clamp(0.0, 50.0) * 10.0).round() / 10.0
}

// Formatting helpers.

pub fn fmt1(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |number| format!("{number:.1}"))
}

pub fn fmt2(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |number| format!("{number:.2}"))
}

pub fn fmt0(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |number| format!("{number:.0}"))
}

pub fn fmt3(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |number| format!("{number:.3}"))
}

pub fn fmt_mb(value: Option<f64>) -> String {
    match value {
        Some(number) if number >= 1024.0 => format!("{:.1} GB", number / 1024.0),
        Some(number) => format!("{number:.0} MB"),
        None => "-".into(),
    }
}

pub fn bytes_rate(value: Option<f64>) -> String {
    match value {
        Some(number) if number >= 1024.0 * 1024.0 => format!("{:.2} MB/s", number / (1024.0 * 1024.0)),
        Some(number) if number >= 1024.0 => format!("{:.1} KB/s", number / 1024.0),
        Some(number) => format!("{number:.0} B/s"),
        None => "-".into(),
    }
}

pub fn mbps(value: Option<f64>) -> String {
    value.map_or_else(|| "- Mbps".into(), |number| format!("{:.3} Mbps", number * 8.0 / 1_000_000.0))
}

pub fn dots(value: f64) -> String {
    let negative = value < 0.0;
    let digits = (value.abs().round() as u64).to_string();
    let mut out = String::new();
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(character);
    }
    if negative { format!("-{out}") } else { out }
}

pub fn vnd(value: f64) -> String {
    format!("{} VND", dots(value))
}

pub fn fmt_duration(secs: f64) -> String {
    let seconds = secs.max(0.0) as u64;
    let days = seconds / 86400;
    let hours = (seconds % 86400) / 3600;
    let minutes = (seconds % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

pub fn spark_data(values: &[f64], scale: f64) -> (Vec<u64>, u64) {
    if values.is_empty() {
        return (vec![0], 1);
    }
    let data: Vec<u64> = values.iter().map(|value| (value.max(0.0) * scale).round() as u64).collect();
    let maximum = data.iter().copied().max().unwrap_or(0).max(1);
    (data, maximum + (maximum / 8).max(1))
}

pub fn spark_range(values: &[f64]) -> String {
    if values.is_empty() {
        return "-".into();
    }
    let minimum = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let maximum = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    format!("{minimum:.1} .. {maximum:.1}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            pricing_mode: "evn".into(),
            fixed_rate_vnd: 3500.0,
            evn_vat_pct: 8.0,
            evn_mode: "marginal".into(),
            evn_marginal_tier: 5,
            evn_tiers_vnd: vec![1984.0, 2050.0, 2380.0, 2998.0, 3350.0, 3460.0],
            adapter_factor: 1.15,
            platform_base_w: 6.0,
        }
    }

    fn app() -> App {
        App::new(Client::new("http://127.0.0.1:8080"), 5)
    }

    fn fixture_app() -> App {
        let mut app = app();
        app.stats = Some(serde_json::from_str(crate::api::fixtures::STATS_FIXTURE).unwrap());
        app.procs = Some(serde_json::from_str(crate::api::fixtures::PROCESSES_FIXTURE).unwrap());
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    #[test]
    fn pricing_modes_and_all_six_tiers() {
        let settings = settings();
        assert!((App::marginal_rate(&settings) - 3618.0).abs() < 1e-6);
        let mut progressive = settings.clone();
        progressive.evn_mode = "progressive".into();
        let expected = (50.0 * 1984.0 + 50.0 * 2050.0) * 1.08;
        assert!((App::calc_vnd(&progressive, 100.0) - expected).abs() < 1e-6);
        let breakdown = App::evn_breakdown(&progressive, 500.0);
        assert_eq!(breakdown.len(), 6);
        assert_eq!(breakdown[5].1, 100.0);
        assert_eq!(App::calc_vnd(&settings, 0.0), 0.0);
    }

    #[test]
    fn fixed_rate_has_no_vat() {
        let mut settings = settings();
        settings.pricing_mode = "fixed".into();
        assert_eq!(App::calc_vnd(&settings, 10.0), 35_000.0);
    }

    #[test]
    fn platform_base_keys_clamp_and_round_half_watts() {
        assert_eq!(platform_base_step(6.0, 1.0), 6.5);
        assert_eq!(platform_base_step(6.0, -1.0), 5.5);
        assert_eq!(platform_base_step(50.0, 1.0), 50.0);
        assert_eq!(platform_base_step(0.0, -1.0), 0.0);
    }

    #[test]
    fn extra_load_scales_and_clamps() {
        let mut app = fixture_app();
        app.tab = 3;
        for _ in 0..30 {
            app.on_key(key(KeyCode::Char('+')));
        }
        assert_eq!(app.extra_w, 100);
        assert!((app.extra_kwh_month() - 72.0).abs() < 1e-9);
        assert!(app.extra_vnd_month() > 0.0);
        for _ in 0..30 {
            app.on_key(key(KeyCode::Char('-')));
        }
        assert_eq!(app.extra_w, 0);
    }

    #[test]
    fn live_filter_locks_and_escape_clears() {
        let mut app = fixture_app();
        app.tab = 2;
        app.on_key(key(KeyCode::Char('/')));
        app.on_key(key(KeyCode::Char('c')));
        app.on_key(key(KeyCode::Char('u')));
        app.on_key(key(KeyCode::Char('r')));
        assert_eq!(app.sorted_procs().len(), 1);
        assert_eq!(app.sorted_procs()[0].name, "curl");
        app.on_key(key(KeyCode::Enter));
        assert!(!app.search_mode);
        assert_eq!(app.process_filter, "cur");
        app.on_key(key(KeyCode::Esc));
        assert!(app.process_filter.is_empty());
        assert_eq!(app.sorted_procs().len(), 2);
        app.on_key(key(KeyCode::Char('/')));
        app.on_key(key(KeyCode::Char('x')));
        app.on_key(key(KeyCode::Esc));
        assert!(app.process_filter.is_empty());
        assert!(!app.search_mode);
    }

    #[test]
    fn dynamic_service_permissions_replace_hardcoded_lists() {
        let mut app = fixture_app();
        app.tab = 2;
        let tailscale = app.services().iter().position(|service| service.unit == "tailscaled").unwrap();
        app.svc_sel = tailscale;
        app.on_key(key(KeyCode::Enter));
        assert!(app.confirm.is_none());
        assert!(app.toast.as_ref().unwrap().msg.contains("protected"));
        app.svc_sel = app.services().iter().position(|service| service.unit == "smbd").unwrap();
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.confirm, Some(Pending::Service { verb: "restart", .. })));
        assert_eq!(app.services().last().unwrap().unit, "g7-monitor");
    }

    #[test]
    fn help_and_log_popup_focus_close_without_quitting() {
        let mut app = fixture_app();
        app.on_key(key(KeyCode::Char('?')));
        assert!(app.show_help);
        assert!(!app.on_key(key(KeyCode::Char('q'))));
        assert!(!app.show_help);
        app.logs = Some(LogView { service: "smbd".into(), lines: (0..40).map(|n| n.to_string()).collect(), scroll: 0 });
        app.on_key(key(KeyCode::PageDown));
        assert_eq!(app.logs.as_ref().unwrap().scroll, 10);
        app.on_key(key(KeyCode::End));
        assert_eq!(app.logs.as_ref().unwrap().scroll, 39);
        assert!(!app.on_key(key(KeyCode::Char('q'))));
        assert!(app.logs.is_none());
    }

    #[test]
    fn mouse_tabs_and_process_wheel_work() {
        let mut app = fixture_app();
        let x = tab_label(0).len() as u16 + 3 + 1;
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }, 100, 30);
        assert_eq!(app.tab, 1);
        app.tab = 2;
        app.on_mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: 1, row: 8, modifiers: KeyModifiers::NONE }, 100, 30);
        assert_eq!(app.proc_sel, 1);
    }

    #[test]
    fn formatting_and_navigation() {
        assert_eq!(dots(1_234_567.0), "1,234,567");
        assert_eq!(fmt_duration(90_000.0), "1d 1h 0m");
        assert_eq!(bytes_rate(Some(1536.0)), "1.5 KB/s");
        assert_eq!(mbps(Some(1_000_000.0)), "8.000 Mbps");
        let (data, maximum) = spark_data(&[1.0, 2.0, 4.0], 10.0);
        assert_eq!(data, vec![10, 20, 40]);
        assert_eq!(maximum, 45);
        let mut app = app();
        app.prev_tab();
        assert_eq!(app.tab, 3);
        app.next_tab();
        assert_eq!(app.tab, 0);
    }

    #[test]
    fn confirmation_and_alert_language_is_clear() {
        assert!(Pending::Spindown.prompt().contains("HDD"));
        assert!(Pending::Reboot.prompt().contains("REBOOT"));
        let app = fixture_app();
        assert_eq!(app.alert_level(), "critical");
        assert_eq!(app.alert_badge(), "! 2 alerts");
        let quiet = crate::app::App::new(Client::new("http://127.0.0.1:8080"), 5);
        assert_eq!(quiet.alert_badge(), "Healthy");
    }
}
