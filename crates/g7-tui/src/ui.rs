//! Responsive ratatui rendering for all tabs and focused popup modes.

use crate::api::Settings;
use crate::app::{self, App, Pending};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Bar, BarChart, BarGroup, Block, Borders, Cell, Clear, Gauge, Paragraph, Row, Sparkline, Table};
use ratatui::Frame;

const BG: Color = Color::Rgb(9, 11, 16);
const FG: Color = Color::Rgb(226, 232, 240);
const DIM: Color = Color::Rgb(118, 128, 148);
const ACC: Color = Color::Rgb(86, 219, 219);
const GOOD: Color = Color::Rgb(120, 232, 145);
const WARN: Color = Color::Rgb(250, 204, 92);
const BAD: Color = Color::Rgb(255, 112, 112);
const ACC2: Color = Color::Rgb(184, 148, 255);
const BORDER: Color = Color::Rgb(54, 62, 82);
const DARK: Color = Color::Rgb(6, 12, 16);

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG).fg(FG)), area);
    if area.width < 40 || area.height < 10 {
        frame.render_widget(
            Paragraph::new("Terminal too small - use at least 80x24")
                .style(Style::default().fg(WARN))
                .block(panel("g7-tui")),
            area,
        );
        return;
    }

    let rows = Layout::vertical([Constraint::Length(3), Constraint::Min(3), Constraint::Length(2)]).split(area);
    header(frame, app, rows[0]);
    match app.tab {
        0 => overview(frame, app, rows[1]),
        1 => hardware(frame, app, rows[1]),
        2 => processes(frame, app, rows[1]),
        3 => energy(frame, app, rows[1]),
        _ => {}
    }
    footer(frame, app, rows[2]);

    if let Some(view) = &app.logs {
        logs_popup(frame, view, area);
    }
    if app.show_help {
        help_popup(frame, area);
    }
    if let Some(pending) = &app.confirm {
        confirm_popup(frame, pending, area);
    } else if !app.show_help && app.logs.is_none() {
        if let Some(toast) = app.active_toast() {
            toast_popup(frame, &toast.msg, toast.bad, area);
        }
    }
}

// Shared chrome.

fn panel(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .title(Span::styled(format!(" {title} "), Style::default().fg(ACC).add_modifier(Modifier::BOLD)))
        .style(Style::default().bg(BG))
}

fn header(frame: &mut Frame, app: &App, area: Rect) {
    let stats = app.stats_ref();
    let host = stats.map(|s| s.host.trim()).filter(|host| !host.is_empty()).unwrap_or("g7-monitor");
    let title = Line::from(vec![
        Span::styled(format!(" {host} "), Style::default().fg(ACC).add_modifier(Modifier::BOLD)),
        Span::styled("Home Lab", Style::default().fg(DIM)),
    ]);
    let (live, live_color) = if app.paused {
        ("PAUSED", WARN)
    } else if app.error.is_some() {
        ("API ERROR", BAD)
    } else {
        ("LIVE", GOOD)
    };
    let alert_color = if app.alert_level() == "critical" {
        BAD
    } else if app.alert_level() == "warning" {
        WARN
    } else {
        GOOD
    };
    let status = Line::from(vec![
        Span::styled(app.alert_badge(), Style::default().fg(alert_color).add_modifier(Modifier::BOLD)),
        Span::styled(format!("  |  {live} {}s", app.interval), Style::default().fg(live_color)),
    ])
    .right_aligned();
    let halves = Layout::horizontal([Constraint::Percentage(48), Constraint::Percentage(52)]).split(Rect { height: 1, ..area });
    frame.render_widget(Paragraph::new(title), halves[0]);
    frame.render_widget(Paragraph::new(status), halves[1]);

    let mut tabs = Vec::new();
    for index in 0..app::TAB_TITLES.len() {
        if index > 0 {
            tabs.push(Span::styled(" | ", Style::default().fg(BORDER)));
        }
        let style = if app.tab == index {
            Style::default().bg(ACC).fg(DARK).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(DIM)
        };
        tabs.push(Span::styled(app::tab_label(index), style));
    }
    frame.render_widget(Paragraph::new(Line::from(tabs)), Rect { y: area.y + 1, height: 1, ..area });

    let mut meta = Vec::new();
    if let Some(stats) = stats {
        let ip = stats.net.lan_ip.as_deref().filter(|ip| !ip.is_empty()).unwrap_or(&stats.addr);
        meta.push(Span::styled(
            format!(
                " {} | up {} | {} | API v{} | {}s samples",
                ip,
                app::fmt_duration(stats.uptime_sec.unwrap_or(0.0)),
                host,
                if stats.meta.version.is_empty() { "unknown" } else { &stats.meta.version },
                stats.meta.sample_interval_sec
            ),
            Style::default().fg(DIM),
        ));
    } else {
        meta.push(Span::styled(" Loading live data...", Style::default().fg(DIM)));
    }
    if let Some(error) = &app.error {
        meta.push(Span::styled(format!(" | {}", clip(error, 45)), Style::default().fg(BAD)));
    }
    frame.render_widget(Paragraph::new(Line::from(meta)), Rect { y: area.y + 2, height: 1, ..area });
}

fn footer(frame: &mut Frame, app: &App, area: Rect) {
    let context = if app.search_mode {
        " Search: type name/user | Enter lock filter | Esc clear and exit"
    } else if app.logs.is_some() {
        " Logs: Up/Down/PgUp/PgDn scroll | r refresh | mouse wheel | Esc/q close"
    } else {
        match app.tab {
            0 => " Live power, network, disk I/O and 24-hour history",
            1 => " s spin down HDD (confirm) | f non-waking SMART refresh",
            2 => {
                if app.bottom_view() == app::BottomView::Docker {
                    " / filter | Up/Down processes | K SIGTERM | j/k containers | u start d stop Enter restart | l logs | v services"
                } else {
                    " / filter | Up/Down processes | K SIGTERM | c/g sort | j/k services | l logs | u/d/Enter | v docker"
                }
            }
            3 => " m mode | P preset | W test webhook | t/T tier or rate (+500 VND / +0.01 USD) | b/B base +/-0.5 W | +/- extra load",
            _ => "",
        }
    };
    let lines = vec![
        Line::from(Span::styled(
            " 1-4/Tab tabs | p pause | r refresh | ? Help | q quit",
            Style::default().fg(FG).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(context, Style::default().fg(DIM))),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::TOP).border_style(Style::default().fg(BORDER))),
        area,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2)).max(1);
    let height = height.min(area.height.saturating_sub(2)).max(1);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

fn toast_popup(frame: &mut Frame, message: &str, bad: bool, area: Rect) {
    if area.height < 8 {
        return;
    }
    let width = (message.chars().count() as u16 + 6).clamp(20, area.width.saturating_sub(4).max(20));
    let rect = Rect {
        x: area.width.saturating_sub(width + 2),
        y: area.height.saturating_sub(5),
        width: width.min(area.width),
        height: 3,
    };
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(clip(message, rect.width.saturating_sub(4) as usize))
            .style(Style::default().fg(if bad { BAD } else { GOOD }))
            .block(panel(if bad { "Error" } else { "Status" })),
        rect,
    );
}

fn confirm_popup(frame: &mut Frame, pending: &Pending, area: Rect) {
    let rect = centered(area, 66, 8);
    frame.render_widget(Clear, rect);
    let lines = vec![
        Line::from(Span::styled(clip(&pending.prompt(), rect.width.saturating_sub(4) as usize), Style::default().fg(WARN).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(clip(pending.risk(), rect.width.saturating_sub(4) as usize)),
        Line::from(""),
        Line::from(vec![
            Span::styled(" y / Enter ", Style::default().bg(GOOD).fg(DARK).add_modifier(Modifier::BOLD)),
            Span::raw(" confirm    "),
            Span::styled(" n / Esc ", Style::default().bg(BAD).fg(DARK).add_modifier(Modifier::BOLD)),
            Span::raw(" cancel   [y/N]"),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default().borders(Borders::ALL).border_style(Style::default().fg(WARN)).title(" Confirm ").style(Style::default().bg(BG)),
        ),
        rect,
    );
}

// Tab 1: Overview.

fn overview(frame: &mut Frame, app: &App, area: Rect) {
    let has_alerts = !app.alerts().is_empty();
    let card_height = if area.height >= 25 { 5 } else { 4 };
    let alert_height = if has_alerts { 2 } else { 0 };
    let mut constraints = vec![Constraint::Length(card_height)];
    if has_alerts {
        constraints.push(Constraint::Length(alert_height));
    }
    constraints.extend([Constraint::Length(4), Constraint::Min(9)]);
    let rows = Layout::vertical(constraints).split(area);
    power_cards(frame, app, rows[0]);
    let mut index = 1;
    if has_alerts {
        let alerts = app.alerts();
        let text = alerts
            .iter()
            .take(2)
            .map(|alert| format!("{}: {}", alert.severity.to_uppercase(), alert.title))
            .collect::<Vec<_>>()
            .join(" | ");
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" Alerts: {text}"),
                Style::default().fg(if app.alert_level() == "critical" { BAD } else { WARN }).add_modifier(Modifier::BOLD),
            ))),
            rows[index],
        );
        index += 1;
    }
    live_io(frame, app, rows[index]);
    history_charts(frame, app, rows[index + 1]);
}

fn power_cards(frame: &mut Frame, app: &App, area: Rect) {
    let power = app.stats_ref().map(|stats| stats.power.clone()).unwrap_or_default();
    let cards = Layout::horizontal([Constraint::Ratio(1, 5); 5]).split(area);
    value_card(frame, cards[0], "Wall", power.wall_w, "W", ACC);
    value_card(frame, cards[1], "CPU", power.cpu_w, "W", ACC2);
    value_card(frame, cards[2], "RAM", power.dram_w, "W", ACC2);
    value_card(frame, cards[3], "Platform Base", power.platform_base_w, "W", DIM);
    let adapter = power.adapter_factor.map(|factor| format!("x{factor:.2}")).unwrap_or_else(|| "-".into());
    text_card(frame, cards[4], "Adapter", &adapter, "factor", GOOD);
}

fn value_card(frame: &mut Frame, area: Rect, title: &str, value: Option<f64>, unit: &str, color: Color) {
    let value = value.map(|number| format!("{number:.1}")).unwrap_or_else(|| "-".into());
    text_card(frame, area, title, &value, unit, color);
}

fn text_card(frame: &mut Frame, area: Rect, title: &str, value: &str, subtitle: &str, color: Color) {
    if area.height < 3 || area.width < 8 {
        return;
    }
    let lines = vec![
        Line::from(Span::styled(format!(" {}", clip(value, area.width.saturating_sub(3) as usize)), Style::default().fg(color).add_modifier(Modifier::BOLD))),
        Line::from(Span::styled(format!(" {}", clip(subtitle, area.width.saturating_sub(3) as usize)), Style::default().fg(DIM))),
    ];
    frame.render_widget(Paragraph::new(lines).block(panel(title)), area);
}

fn live_io(frame: &mut Frame, app: &App, area: Rect) {
    let Some(stats) = app.stats_ref() else {
        frame.render_widget(Paragraph::new(" Loading...").block(panel("Live Network & Disk I/O")), area);
        return;
    };
    let net = &stats.net;
    let io = &stats.io;
    let lines = vec![Line::from(vec![
        Span::styled(" Network ", Style::default().fg(DIM)),
        Span::styled(
            format!("Rx {} ({})  Tx {} ({})", app::mbps(net.rx_bytes_per_sec), app::bytes_rate(net.rx_bytes_per_sec), app::mbps(net.tx_bytes_per_sec), app::bytes_rate(net.tx_bytes_per_sec)),
            Style::default().fg(ACC).add_modifier(Modifier::BOLD),
        ),
    ]), Line::from(vec![
        Span::styled(" Disk I/O ", Style::default().fg(DIM)),
        Span::styled(
            format!("SSD R {} W {}  |  HDD R {} W {}", app::bytes_rate(io.ssd_read_bps), app::bytes_rate(io.ssd_write_bps), app::bytes_rate(io.hdd_read_bps), app::bytes_rate(io.hdd_write_bps)),
            Style::default().fg(FG),
        ),
    ])];
    frame.render_widget(Paragraph::new(lines).block(panel("Live Throughput (Mbps & MB/s)")), area);
}

fn history_charts(frame: &mut Frame, app: &App, area: Rect) {
    let history = app.hist.as_ref();
    let wall = history.map(|history| history.wall_series()).unwrap_or_default();
    let cpu = history.map(|history| history.cpu_temp_series()).unwrap_or_default();
    let gpu = history.map(|history| history.gpu_temp_series()).unwrap_or_default();
    let rx = history.map(|history| history.net_rx_series()).unwrap_or_default();
    let tx = history.map(|history| history.net_tx_series()).unwrap_or_default();
    if area.width >= 118 {
        let charts = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(area);
        spark(frame, charts[0], &format!("Power (W) | {}", app::spark_range(&wall)), &wall, ACC);
        dual_spark(frame, charts[1], "CPU/GPU Temp (C)", &[("CPU", &cpu, WARN), ("GPU", &gpu, GOOD)]);
        dual_spark(frame, charts[2], "Network Rx/Tx (Mbps)", &[("Rx", &rx, ACC), ("Tx", &tx, ACC2)]);
    } else {
        let charts = Layout::vertical([Constraint::Ratio(1, 3); 3]).split(area);
        spark(frame, charts[0], &format!("Power (W) | {}", app::spark_range(&wall)), &wall, ACC);
        dual_spark(frame, charts[1], "CPU/GPU Temp (C)", &[("CPU", &cpu, WARN), ("GPU", &gpu, GOOD)]);
        dual_spark(frame, charts[2], "Network Rx/Tx (Mbps)", &[("Rx", &rx, ACC), ("Tx", &tx, ACC2)]);
    }
}

fn spark(frame: &mut Frame, area: Rect, title: &str, values: &[f64], color: Color) {
    if area.height < 3 {
        return;
    }
    let (data, maximum) = app::spark_data(values, 10.0);
    frame.render_widget(Sparkline::default().block(panel(title)).data(&data).max(maximum).style(Style::default().fg(color)), area);
}

fn dual_spark(frame: &mut Frame, area: Rect, title: &str, series: &[(&str, &[f64], Color); 2]) {
    if area.height < 3 {
        return;
    }
    let block = panel(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(inner);
    for (index, (label, values, color)) in series.iter().enumerate() {
        let (data, maximum) = app::spark_data(values, 10.0);
        let title = format!("{label} {}", app::spark_range(values));
        frame.render_widget(
            Sparkline::default().block(Block::default().title(Span::styled(title, Style::default().fg(DIM)))).data(&data).max(maximum).style(Style::default().fg(*color)),
            columns[index],
        );
    }
}

// Tab 2: Hardware.

fn hardware(frame: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(3),
        Constraint::Length(7),
        Constraint::Min(4),
    ])
    .split(area);
    let stats = app.stats_ref();
    let cpu = stats.map(|stats| stats.cpu.clone()).unwrap_or_default();
    let top = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[0]);
    let cpu_title = if cpu.model.is_empty() { "CPU".into() } else { format!("CPU | {}", cpu.model) };
    gauge(frame, top[0], &cpu_title, cpu.pct.unwrap_or(0.0) / 100.0, &format!("{:.1}% | load {:.2}/{:.2}/{:.2}", cpu.pct.unwrap_or(0.0), cpu.load1.unwrap_or(0.0), cpu.load5.unwrap_or(0.0), cpu.load15.unwrap_or(0.0)), ACC);
    gauge(frame, top[1], "RAM", cpu.ram_pct.unwrap_or(0.0) / 100.0, &format!("{:.1}% | {} / {}", cpu.ram_pct.unwrap_or(0.0), app::fmt_mb(cpu.ram_used_mb), app::fmt_mb(cpu.ram_total_mb)), ACC2);
    core_bars(frame, &cpu.cores, rows[1]);

    let middle = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(rows[2]);
    let temps = stats.map(|stats| stats.temps.clone()).unwrap_or_default();
    let gpu = stats.map(|stats| stats.gpu.clone()).unwrap_or_default();
    let battery = stats.map(|stats| stats.battery.clone()).unwrap_or_default();
    let ssd_temp = app.disk("ssd").and_then(|disk| disk.smart.temp_c);
    let hdd_temp = app.disk("hdd").and_then(|disk| disk.smart.temp_c);
    let temp_lines = vec![
        key_value("CPU", &format!("{} C", app::fmt1(temps.cpu)), temp_color(temps.cpu)),
        key_value("GPU", &format!("{} C", app::fmt1(gpu.temp)), temp_color(gpu.temp)),
        key_value("PCH", &format!("{} C", app::fmt1(temps.pch)), temp_color(temps.pch)),
        key_value("SSD/HDD", &format!("{} / {} C", app::fmt1(ssd_temp), app::fmt1(hdd_temp)), FG),
        key_value("Fan", &temps.fan_rpm.map(|rpm| format!("{rpm:.0} rpm")).unwrap_or_else(|| "n/a".into()), DIM),
    ];
    frame.render_widget(Paragraph::new(temp_lines).block(panel("Thermals")), middle[0]);

    let gpu_lines = vec![
        key_value("Name", &clip(&gpu.name, 30), FG),
        key_value("Temp", &format!("{} C", app::fmt1(gpu.temp)), temp_color(gpu.temp)),
        key_value("P-state", if gpu.pstate.is_empty() { "-" } else { &gpu.pstate }, ACC),
        key_value("Util", &format!("{}%", app::fmt1(gpu.util)), GOOD),
        key_value("VRAM", &format!("{} / {}", app::fmt_mb(gpu.mem_used_mb), app::fmt_mb(gpu.mem_total_mb)), ACC2),
    ];
    frame.render_widget(Paragraph::new(gpu_lines).block(panel("GPU")), middle[1]);

    let battery_lines = vec![
        key_value("Capacity", &format!("{}%", app::fmt1(battery.capacity)), GOOD),
        key_value("Health", &format!("{}%", app::fmt1(battery.health_pct)), GOOD),
        key_value("Wear", &format!("{}%", app::fmt1(battery.wear_pct)), FG),
        key_value("Voltage", &format!("{} V", app::fmt2(battery.voltage_v)), FG),
        key_value("Status", if battery.status.is_empty() { "-" } else { &battery.status }, ACC),
    ];
    frame.render_widget(Paragraph::new(battery_lines).block(panel("Battery")), middle[2]);

    let storage = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[3]);
    disk_panel(frame, app, "ssd", storage[0]);
    disk_panel(frame, app, "hdd", storage[1]);
}

/// Compact per-core utilization strip: `C0 ||||.... 42%` per core, side by side.
fn core_bars(frame: &mut Frame, cores: &[f64], area: Rect) {
    if area.height < 3 {
        return;
    }
    let title = if cores.is_empty() {
        "Per-Core Utilization".to_string()
    } else {
        format!("Per-Core Utilization | {} cores | C0..C{}", cores.len(), cores.len() - 1)
    };
    let block = panel(&title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if cores.is_empty() {
        frame.render_widget(Paragraph::new(" no per-core data").style(Style::default().fg(DIM)), inner);
        return;
    }
    if inner.width == 0 {
        return;
    }
    let count = cores.len();
    let constraints: Vec<Constraint> = (0..count).map(|_| Constraint::Ratio(1, count as u32)).collect();
    let columns = Layout::horizontal(constraints).split(inner);
    for (index, pct) in cores.iter().enumerate() {
        let cell = columns[index];
        if cell.width == 0 {
            continue;
        }
        let width = cell.width as usize;
        let color = core_color(*pct);
        let label = if width >= 6 { format!("C{index} ") } else { String::new() };
        let value = if width >= 9 { format!("{:>4}", format!("{:.0}%", pct.clamp(0.0, 100.0))) } else { String::new() };
        let bar_width = width.saturating_sub(label.chars().count() + value.chars().count()).max(1);
        let filled = (((pct.clamp(0.0, 100.0) / 100.0) * bar_width as f64).round() as usize).min(bar_width);
        let mut spans = Vec::new();
        if !label.is_empty() {
            spans.push(Span::styled(label, Style::default().fg(DIM)));
        }
        spans.push(Span::styled("|".repeat(filled), Style::default().fg(color)));
        spans.push(Span::styled(".".repeat(bar_width - filled), Style::default().fg(BORDER)));
        if !value.is_empty() {
            spans.push(Span::styled(value, Style::default().fg(color)));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), cell);
    }
}

fn core_color(pct: f64) -> Color {
    let pct = pct.clamp(0.0, 100.0);
    if pct >= 85.0 {
        BAD
    } else if pct >= 60.0 {
        WARN
    } else {
        GOOD
    }
}

fn key_value(key: &str, value: &str, color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {key:<9}"), Style::default().fg(DIM)),
        Span::styled(value.to_string(), Style::default().fg(color)),
    ])
}

fn temp_color(value: Option<f64>) -> Color {
    match value {
        Some(number) if number >= 85.0 => BAD,
        Some(number) if number >= 70.0 => WARN,
        Some(_) => GOOD,
        None => DIM,
    }
}

fn gauge(frame: &mut Frame, area: Rect, title: &str, ratio: f64, label: &str, color: Color) {
    frame.render_widget(
        Gauge::default().block(panel(title)).gauge_style(Style::default().fg(color)).ratio(ratio.clamp(0.0, 1.0)).label(Span::styled(label.to_string(), Style::default().fg(FG).add_modifier(Modifier::BOLD))),
        area,
    );
}

fn disk_panel(frame: &mut Frame, app: &App, key: &str, area: Rect) {
    let Some(disk) = app.disk(key) else {
        frame.render_widget(Paragraph::new(" No data").block(panel(key)), area);
        return;
    };
    let state = if disk.smart.state.is_empty() { "UNKNOWN" } else { &disk.smart.state };
    let state_color = if state.eq_ignore_ascii_case("STANDBY") { WARN } else { GOOD };
    let rows = Layout::vertical([Constraint::Length(3), Constraint::Min(2)]).split(area);
    let block = Block::default().borders(Borders::ALL).border_style(Style::default().fg(BORDER)).title(Line::from(vec![
        Span::styled(format!(" {} ", disk.label), Style::default().fg(ACC).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {state} "), Style::default().bg(state_color).fg(DARK).add_modifier(Modifier::BOLD)),
    ]));
    frame.render_widget(
        Gauge::default()
            .block(block)
            .gauge_style(Style::default().fg(if disk.pct.unwrap_or(0.0) > 90.0 { BAD } else { ACC }))
            .ratio((disk.pct.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0))
            .label(format!("{:.1}% | {} / {} GB", disk.pct.unwrap_or(0.0), app::fmt1(disk.used_gb), app::fmt1(disk.total_gb))),
        rows[0],
    );
    let mut lines = vec![
        key_value("SMART", &format!("{} | {} h power-on", if disk.smart.health.is_empty() { "UNKNOWN" } else { &disk.smart.health }, app::fmt0(disk.smart.power_on_hours)), if disk.smart.health.eq_ignore_ascii_case("PASSED") { GOOD } else { BAD }),
        key_value("Reallocated", &format!("{} sectors", app::fmt0(disk.smart.reallocated)), if disk.smart.reallocated.unwrap_or(0.0) > 0.0 { BAD } else { FG }),
        key_value("Model", &clip(&disk.smart.model, 35), FG),
        key_value("Mount", &clip(&disk.mount, 35), FG),
    ];
    if disk.smart.stale {
        lines.push(Line::from(Span::styled(" Cached SMART; [f] refreshes without waking standby", Style::default().fg(DIM))));
    }
    if key == "hdd" {
        lines.push(Line::from(Span::styled(" [s] spin down after confirmation", Style::default().fg(WARN))));
    }
    frame.render_widget(Paragraph::new(lines), rows[1]);
}

// Tab 3: Processes and services.

fn processes(frame: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::vertical([Constraint::Min(8), Constraint::Length(9)]).split(area);
    let processes = app.sorted_procs();
    let filter = if app.search_mode {
        format!(" | SEARCH> {}", app.process_filter)
    } else if app.process_filter.is_empty() {
        " | / to search".into()
    } else {
        format!(" | filter: {} (Esc clears)", app.process_filter)
    };
    let title = format!("Processes | {} matches | sort {}{filter}", processes.len(), app.sort.label());
    let block = panel(&title);
    let inner = block.inner(rows[0]);
    frame.render_widget(block, rows[0]);
    let available = inner.height.saturating_sub(1) as usize;
    let start = if available > 0 && app.proc_sel >= available { app.proc_sel + 1 - available } else { 0 };
    let table_rows: Vec<Row> = processes
        .iter()
        .enumerate()
        .skip(start)
        .take(available)
        .map(|(index, process)| {
            let style = if index == app.proc_sel {
                Style::default().bg(ACC2).fg(DARK).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(FG)
            };
            Row::new(vec![
                Cell::from(process.pid.to_string()),
                Cell::from(clip(&process.name, 28)),
                Cell::from(clip(&process.user, 12)),
                Cell::from(app::fmt1(process.cpu_pct)),
                Cell::from(app::fmt_mb(process.mem_mb)),
            ])
            .style(style)
        })
        .collect();
    if table_rows.is_empty() {
        frame.render_widget(Paragraph::new(" No matching processes. Esc clears the filter.").style(Style::default().fg(DIM)), inner);
    } else {
        let header = Row::new(vec!["PID", "NAME", "USER", "CPU%", "RAM"]).style(Style::default().fg(DIM).add_modifier(Modifier::BOLD));
        frame.render_widget(
            Table::new(table_rows, [Constraint::Length(7), Constraint::Min(12), Constraint::Length(12), Constraint::Length(7), Constraint::Length(9)])
                .header(header)
                .column_spacing(1),
            inner,
        );
    }

    match app.bottom_view() {
        app::BottomView::Docker => docker_panel(frame, app, rows[1]),
        app::BottomView::Services => services_panel(frame, app, rows[1]),
    }
}

fn services_panel(frame: &mut Frame, app: &App, area: Rect) {
    let hint = if app.docker_visible() { " | v docker" } else { "" };
    let title = format!("Services | j/k or Left/Right select | l logs | u/d/Enter{hint}");
    let block = panel(&title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let services = app.services();
    let lines: Vec<Line> = services
        .iter()
        .enumerate()
        .map(|(index, service)| {
            let selected = index == app.svc_sel;
            let style = if selected {
                Style::default().bg(ACC).fg(DARK).add_modifier(Modifier::BOLD)
            } else if service.manageable {
                Style::default().fg(FG)
            } else {
                Style::default().fg(DIM)
            };
            let permission = if service.protected {
                "PROTECTED"
            } else if service.manageable {
                "manageable"
            } else {
                "read-only"
            };
            Line::from(vec![
                Span::styled(if selected { " > " } else { "   " }, Style::default().fg(ACC)),
                Span::styled(
                    format!("{} {:<25} {:<10} {:<22} {}", if service.active { "*" } else { "-" }, clip(&service.label, 25), service.state, clip(&service.unit, 22), permission),
                    style,
                ),
            ])
        })
        .collect();
    if services.is_empty() {
        frame.render_widget(Paragraph::new(" No service data"), inner);
    } else {
        frame.render_widget(Paragraph::new(lines), inner);
    }
}

/// Container list shown when the host exposes a Docker socket (`v` toggles).
fn docker_panel(frame: &mut Frame, app: &App, area: Rect) {
    let docker = app.docker();
    let (running, count) = docker.map(|docker| (docker.running, docker.count)).unwrap_or((0, 0));
    let title = format!(
        "Docker Containers | {running}/{count} running | j/k select | u start d stop Enter restart | l logs | v services"
    );
    let block = panel(&title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let containers = app.containers();
    if containers.is_empty() {
        frame.render_widget(Paragraph::new(" No containers reported").style(Style::default().fg(DIM)), inner);
        return;
    }
    let available = inner.height as usize;
    let start = if available > 0 && app.docker_sel >= available { app.docker_sel + 1 - available } else { 0 };
    let lines: Vec<Line> = containers
        .iter()
        .enumerate()
        .skip(start)
        .take(available)
        .map(|(index, container)| {
            let selected = index == app.docker_sel;
            let style = if selected {
                Style::default().bg(ACC2).fg(DARK).add_modifier(Modifier::BOLD)
            } else if container.is_running() {
                Style::default().fg(FG)
            } else {
                Style::default().fg(DIM)
            };
            let cpu = container.cpu_pct.map_or("-".to_string(), |pct| format!("{pct:.1}%"));
            let mem = if container.mem_mb.is_some() { app::fmt_mb(container.mem_mb) } else { "-".to_string() };
            Line::from(vec![
                Span::styled(if selected { " > " } else { "   " }, Style::default().fg(ACC2)),
                Span::styled(
                    format!(
                        "{} {:<18} {:<20} {:<9} {:>7} {:>9}",
                        if container.is_running() { "*" } else { "-" },
                        clip(&container.name, 18),
                        clip(&container.image, 20),
                        clip(&container.state, 9),
                        cpu,
                        mem
                    ),
                    style,
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn logs_popup(frame: &mut Frame, view: &app::LogView, area: Rect) {
    let rect = centered(area, (area.width * 9 / 10).max(40), (area.height * 4 / 5).max(10));
    frame.render_widget(Clear, rect);
    let title = format!(" Logs: {} | {}/{} lines | Up/Down/PgUp/PgDn | mouse wheel | r refresh | Esc/q close ", view.service, view.scroll.saturating_add(1).min(view.lines.len()), view.lines.len());
    let lines: Vec<Line> = view.lines.iter().map(|line| Line::from(line.clone())).collect();
    frame.render_widget(Paragraph::new(lines).scroll((view.scroll.min(u16::MAX as usize) as u16, 0)).block(panel(&title).border_style(Style::default().fg(ACC2))), rect);
}

// Tab 4: Energy and billing.

fn energy(frame: &mut Frame, app: &App, area: Rect) {
    let Some(stats) = app.stats_ref() else {
        frame.render_widget(Paragraph::new(" Loading energy data...").block(panel("Energy & Billing")), area);
        return;
    };
    let rows = Layout::vertical([Constraint::Length(7), Constraint::Min(10)]).split(area);
    let energy = &stats.energy;
    let currency = app.currency();
    let code = if currency.code.is_empty() { "currency".to_string() } else { currency.code.clone() };
    let summary = vec![
        billing_line("Today", energy.today_kwh, energy.today_cost, &currency),
        billing_line("This Month", energy.month_kwh, energy.month_cost, &currency),
        billing_line("30-Day Projected", energy.proj30_kwh, energy.projected_30d_cost, &currency),
        Line::from(vec![
            Span::styled(" Preset ", Style::default().fg(DIM)),
            Span::styled(format!("{:<9} [P]", stats.settings.preset), Style::default().fg(ACC2).add_modifier(Modifier::BOLD)),
            Span::styled(" Currency ", Style::default().fg(DIM)),
            Span::styled(
                format!("{code} | symbol {} | {} decimals", if currency.symbol.is_empty() { "-" } else { &currency.symbol }, currency.decimals),
                Style::default().fg(FG),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(summary).block(panel("Energy Totals")), rows[0]);

    let columns = Layout::horizontal([Constraint::Percentage(47), Constraint::Percentage(53)]).split(rows[1]);
    billing_controls(frame, app, &stats.settings, stats.power.platform_base_w.unwrap_or(stats.settings.platform_base_w), columns[0]);
    daily_chart(frame, app, columns[1]);
}

fn billing_line<'a>(label: &'a str, kwh: f64, cost: f64, currency: &app::Currency) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!(" {label:<17}"), Style::default().fg(DIM)),
        Span::styled(format!("{kwh:>9.3} kWh  "), Style::default().fg(FG).add_modifier(Modifier::BOLD)),
        Span::styled(currency.money(cost), Style::default().fg(GOOD).add_modifier(Modifier::BOLD)),
    ])
}

fn billing_controls(frame: &mut Frame, app: &App, settings: &Settings, platform_base: f64, area: Rect) {
    let currency = app.currency();
    let mode = if settings.pricing_mode == "fixed" {
        format!("FIXED {}/kWh", currency.money(settings.fixed_rate))
    } else if settings.evn_mode == "progressive" {
        "EVN PROGRESSIVE".into()
    } else {
        format!("EVN MARGINAL TIER {}", settings.evn_marginal_tier.clamp(1, 6))
    };
    let mut lines = vec![
        Line::from(vec![Span::styled(" Mode ", Style::default().fg(DIM)), Span::styled(format!("{mode}  [m]"), Style::default().fg(ACC2).add_modifier(Modifier::BOLD))]),
        Line::from(format!(
            " [t/T] EVN tier 1..6 or fixed rate +/-5% | VAT {:.1}% | P cycle preset",
            settings.evn_vat_pct
        )),
        Line::from(vec![
            Span::styled(" Platform Base ", Style::default().fg(DIM)),
            Span::styled(format!("{platform_base:.1} W  [b/B +/-0.5 W, 0..50]"), Style::default().fg(ACC).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(format!(
            " Adapter x{:.2} | marginal {}/kWh",
            settings.adapter_factor,
            currency.money(App::marginal_rate(settings))
        )),
        Line::from(vec![
            Span::styled(" Extra Load ", Style::default().fg(DIM)),
            Span::styled(
                format!(
                    "+{} W [+/-] | +{}/month | total {}",
                    app.extra_w,
                    currency.money(app.extra_cost_month()),
                    currency.money(app.projected_month_cost())
                ),
                Style::default().fg(WARN).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(" EVN 6-tier breakdown (usage @ rate = pre-VAT cost)", Style::default().fg(DIM).add_modifier(Modifier::BOLD))),
    ];
    for (tier, used, cost) in App::evn_breakdown(settings, app.stats_ref().map(|stats| stats.energy.proj30_kwh).unwrap_or(0.0)) {
        let rate = settings.evn_tiers_vnd.get(tier - 1).copied().unwrap_or(0.0);
        lines.push(Line::from(format!(" T{tier}: {used:7.3} kWh @ {} = {}", currency.money(rate), currency.money(cost))));
    }
    lines.push(Line::from(vec![
        Span::styled(" Alerts ", Style::default().fg(DIM)),
        Span::styled(app.threshold_line(), Style::default().fg(WARN)),
    ]));
    lines.push(Line::from(vec![
        Span::styled(" Webhooks ", Style::default().fg(DIM)),
        Span::styled(app.webhook_line().replace("Webhooks: ", ""), Style::default().fg(ACC2)),
        Span::styled("  [W test]", Style::default().fg(DIM)),
    ]));
    frame.render_widget(Paragraph::new(lines).block(panel("Interactive Billing")), area);
}

fn daily_chart(frame: &mut Frame, app: &App, area: Rect) {
    let daily = app.hist.as_ref().map(|history| history.daily.clone()).unwrap_or_default();
    if daily.is_empty() {
        frame.render_widget(Paragraph::new(" No daily history yet").block(panel("Daily Energy Bar Chart (Wh)")), area);
        return;
    }
    let maximum = daily.iter().map(|day| (day.kwh * 1000.0).round() as u64).max().unwrap_or(1).max(1);
    let bars: Vec<Bar> = daily
        .iter()
        .map(|day| {
            Bar::default()
                .label(Line::from(day.day.get(5..).unwrap_or(&day.day).to_string()))
                .value((day.kwh * 1000.0).round() as u64)
                // ratatui drops a `text_value` wider than the bar, so keep it to
                // the cost alone (the bars themselves are Wh, see the title).
                .text_value(app.money(day.cost_value()))
                .style(Style::default().fg(ACC))
                .value_style(Style::default().fg(FG).add_modifier(Modifier::BOLD))
        })
        .collect();
    let chart_title = format!("Daily Energy Bar Chart (bar = Wh, label = {} cost)", app.currency().code);
    let group = BarGroup::default().bars(&bars);
    frame.render_widget(
        BarChart::default()
            .block(panel(&chart_title))
            .data(group)
            .bar_width(7)
            .bar_gap(2)
            .max(maximum)
            .bar_style(Style::default().fg(ACC)),
        area,
    );
}

// Global help overlay.

fn help_popup(frame: &mut Frame, area: Rect) {
    let rect = centered(area, 84, 26);
    frame.render_widget(Clear, rect);
    let lines = vec![
        Line::from(Span::styled("GLOBAL", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" 1-4 / Tab / Shift-Tab  Select or cycle tabs; click tab labels"),
        Line::from(" p pause/resume | r refresh | q or Ctrl+C quit | ? close help"),
        Line::from(""),
        Line::from(Span::styled("[1] OVERVIEW", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" Live power, alerts, network/disk throughput, and 24-hour charts"),
        Line::from(Span::styled("[2] HARDWARE", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" per-core mini bars (C0..Cn) | s spin down HDD [y/N] | f SMART refresh"),
        Line::from(Span::styled("[3] PROCESSES & SERVICES", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" / live name/user search | Enter lock | Esc clear | c/g CPU/RAM sort"),
        Line::from(" Up/Down/PgUp/PgDn or mouse wheel scroll processes"),
        Line::from(" K SIGTERM selected process [y/N]"),
        Line::from(" Left/Right or j/k select row | l open live logs (docker:<id> in Docker view)"),
        Line::from(" v toggle Services <-> Docker containers (Docker hosts only)"),
        Line::from(" Enter/x restart | u start | d stop (services: manageable only)"),
        Line::from(" R reboot | P shutdown (all actions require [y/N] confirmation)"),
        Line::from(Span::styled("[4] ENERGY & BILLING", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" m EVN/fixed | P or c cycle preset (evn_vn..uk_cap, saved)"),
        Line::from(" t/T EVN tier | fixed rate +500 VND, +0.01 USD/EUR/GBP (matches decimals)"),
        Line::from(" b/B base +/-0.5 W | +/- extra load 0..100 W"),
        Line::from(" W send one test notification to the configured webhook"),
        Line::from(Span::styled("LOG POPUP", Style::default().fg(ACC).add_modifier(Modifier::BOLD))),
        Line::from(" Up/Down/PgUp/PgDn/Home/End or mouse wheel | r refresh | Esc/q close"),
        Line::from(Span::styled(" Press Esc, ? or q to close this help", Style::default().fg(WARN).add_modifier(Modifier::BOLD))),
    ];
    frame.render_widget(Paragraph::new(lines).block(panel("Keyboard Help [?]").border_style(Style::default().fg(ACC))), rect);
}

// Utilities and render tests.

fn clip(text: &str, maximum: usize) -> String {
    if maximum == 0 {
        return String::new();
    }
    if text.chars().count() <= maximum {
        return text.to_string();
    }
    let mut output: String = text.chars().take(maximum.saturating_sub(3)).collect();
    output.push_str("...");
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(width: u16, height: u16, app: &App) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|cell| cell.symbol()).collect()
    }

    fn fixture_app() -> App {
        let mut app = App::new(crate::api::Client::new("http://127.0.0.1:8080"), 5);
        app.stats = Some(serde_json::from_str(crate::api::fixtures::STATS_FIXTURE).unwrap());
        app.hist = Some(serde_json::from_str(crate::api::fixtures::HISTORY_FIXTURE).unwrap());
        app.procs = Some(serde_json::from_str(crate::api::fixtures::PROCESSES_FIXTURE).unwrap());
        app
    }

    #[test]
    fn all_four_tabs_render_from_80x24_through_200x60() {
        let mut app = fixture_app();
        for tab in 0..4 {
            app.tab = tab;
            for (width, height) in [(80, 24), (90, 25), (100, 30), (120, 40), (200, 60), (60, 18), (40, 10), (20, 6)] {
                let text = screen(width, height, &app);
                assert!(!text.trim().is_empty(), "tab {tab} failed at {width}x{height}");
            }
        }
    }

    #[test]
    fn overview_has_live_io_alerts_and_three_history_charts() {
        let app = fixture_app();
        for width in [80, 120, 200] {
            let text = screen(width, 40, &app);
            for needle in ["Wall", "Platform Base", "Adapter", "Power (W)", "CPU/GPU Temp", "Network Rx/Tx", "Live Throughput", "SSD R", "Alerts:"] {
                assert!(text.contains(needle), "overview at {width} missing {needle}");
            }
        }
        let text = screen(80, 24, &app);
        assert!(text.contains("Power (W)") && text.contains("Network Rx/Tx"));
    }

    #[test]
    fn hardware_uses_dynamic_models_and_smart_details() {
        let mut app = fixture_app();
        app.tab = 1;
        let text = screen(120, 40, &app);
        for needle in ["Example Quad-Core CPU", "Example Graphics Adapter", "Battery", "Reallocated", "ACTIVE", "STANDBY", "power-on"] {
            assert!(text.contains(needle), "hardware missing {needle}");
        }
    }

    #[test]
    fn process_filter_help_and_logs_render() {
        let mut app = fixture_app();
        app.tab = 2;
        app.process_filter = "cur".into();
        let text = screen(100, 30, &app);
        assert!(text.contains("filter: cur"));
        assert!(text.contains("g7-monitor"));
        app.logs = Some(app::LogView { service: "smbd".into(), lines: vec!["first log line".into(), "second log line".into()], scroll: 0 });
        let text = screen(100, 30, &app);
        assert!(text.contains("Logs: smbd") && text.contains("first log line"));
        app.logs = None;
        app.show_help = true;
        let text = screen(80, 24, &app);
        assert!(text.contains("Keyboard Help"));
        assert!(text.contains("SIGTERM") && text.contains("preset"));
    }

    #[test]
    fn hardware_shows_per_core_mini_bars() {
        let mut app = fixture_app();
        app.tab = 1;
        for (width, height) in [(80, 24), (120, 40), (200, 60)] {
            let text = screen(width, height, &app);
            assert!(text.contains("Per-Core"), "per-core panel missing at {width}x{height}");
            assert!(text.contains("C0") && text.contains("C7"), "core labels missing at {width}x{height}");
        }
    }

    #[test]
    fn docker_view_only_appears_when_the_socket_is_available() {
        let mut app = fixture_app();
        app.tab = 2;
        let text = screen(100, 30, &app);
        assert!(text.contains("Services |") && !text.contains("Docker Containers"));
        app.toggle_bottom_view();
        assert_eq!(app.bottom_view(), app::BottomView::Services);
        assert!(app.toast_message().unwrap_or_default().contains("unavailable"));

        let docker: crate::api::DockerStats =
            serde_json::from_str(crate::api::fixtures::DOCKER_FIXTURE).unwrap();
        app.stats.as_mut().unwrap().docker = docker;
        app.toggle_bottom_view();
        assert_eq!(app.bottom_view(), app::BottomView::Docker);
        for (width, height) in [(80, 24), (100, 30), (200, 60)] {
            let text = screen(width, height, &app);
            assert!(text.contains("Docker Containers"), "docker panel missing at {width}x{height}");
            assert!(text.contains("nginx:alpine"), "container image missing at {width}x{height}");
        }
        assert!(app.selected_container().is_some());
    }

    #[test]
    fn energy_tab_has_totals_tiers_daily_bars_and_platform_controls() {
        let mut app = fixture_app();
        app.tab = 3;
        app.extra_w = 15;
        let text = screen(120, 40, &app);
        for needle in ["Today", "This Month", "30-Day Projected", "Daily Energy Bar Chart", "EVN 6-tier breakdown", "T6:", "Platform Base", "+15 W", "VND/month"] {
            assert!(text.contains(needle), "energy tab missing {needle}");
        }
        let short = screen(80, 24, &app);
        assert!(short.contains("30-Day Projected") && short.contains("Platform Base"));
    }

    #[test]
    fn confirmations_toasts_and_log_headers_render_at_80x24() {
        let mut app = fixture_app();
        app.confirm = Some(Pending::Spindown);
        let text = screen(80, 24, &app);
        assert!(text.contains("[y/N]") && text.contains("Spin down the HDD"));
        app.confirm = None;
        app.toast("Settings saved", false);
        assert!(screen(80, 24, &app).contains("Settings saved"));
    }


    #[test]
    fn daily_bars_print_usd_costs_with_cents() {
        let mut app = fixture_app();
        {
            let stats = app.stats.as_mut().unwrap();
            stats.currency_code = "USD".into();
            stats.currency_symbol = "$".into();
            stats.currency_decimals = 2;
            stats.energy.currency_code = "USD".into();
            stats.energy.currency_symbol = "$".into();
            stats.energy.currency_decimals = 2;
        }
        app.hist = Some(serde_json::from_str(crate::api::fixtures::USD_HISTORY_FIXTURE).unwrap());
        app.tab = 3;
        for (width, height) in [(120u16, 40u16), (200, 60)] {
            // `vnd` rounds to 0 for these rows; only the `cost` field keeps cents.
            let text = screen(width, height, &app);
            assert!(text.contains("$0.06"), "daily bar label lost the cents at {width}x{height}");
            assert!(text.contains("$0.11"), "daily bar label lost the cents at {width}x{height}");
        }
    }

    #[test]
    fn money_follows_the_server_currency() {
        assert_eq!(app::money(22_269.0, "VND", 0), "22,269 VND");
        assert_eq!(app::money(1234.5, "$", 2), "$1,234.50");
        assert_eq!(app::money(-5.0, "€", 2), "-€5.00");
        assert_eq!(app::money(0.0, "", 2), "0.00");
        let mut app = fixture_app();
        assert_eq!(app.currency().code, "VND");
        assert_eq!(app.currency().decimals, 0);
        assert_eq!(app.money(27.0), "27 VND");
        app.stats.as_mut().unwrap().currency_code = "USD".into();
        app.stats.as_mut().unwrap().currency_symbol = "$".into();
        app.stats.as_mut().unwrap().currency_decimals = 2;
        assert_eq!(app.money(27.4), "$27.40");
    }

    #[test]
    fn clipping_is_safe_for_short_strings() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("a-very-long-name", 6), "a-v...");
        assert_eq!(clip("anything", 0), "");
    }
}
