//! Alert rules evaluated on every `/api/stats` request.
//!
//! The engine is a pure function of the collected telemetry so the thresholds
//! are easy to unit test and to reuse from the TUI.

use serde_json::{json, Value};

/// A critical temperature sits this far above the configured warning level.
pub const TEMP_CRIT_OFFSET_C: f64 = 10.0;
/// A critical fill level sits this far above the configured warning level.
pub const DISK_CRIT_OFFSET_PCT: f64 = 10.0;

pub const CPU_TEMP_CRIT_C: f64 = 90.0;
/// Default warning level; `alert_cpu_temp_c` overrides it at runtime.
pub const CPU_TEMP_WARN_C: f64 = CPU_TEMP_CRIT_C - TEMP_CRIT_OFFSET_C;
pub const GPU_TEMP_CRIT_C: f64 = 90.0;
pub const GPU_TEMP_WARN_C: f64 = GPU_TEMP_CRIT_C - TEMP_CRIT_OFFSET_C;
pub const DISK_USAGE_CRIT_PCT: f64 = 95.0;
pub const DISK_USAGE_WARN_PCT: f64 = DISK_USAGE_CRIT_PCT - DISK_CRIT_OFFSET_PCT;
pub const BATTERY_HEALTH_WARN_PCT: f64 = 70.0;

/// Configurable alert thresholds (`alert_cpu_temp_c`, `alert_gpu_temp_c`,
/// `alert_disk_pct` in the settings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    /// CPU package temperature that raises a warning, in degrees Celsius.
    pub cpu_temp_c: f64,
    /// GPU temperature that raises a warning, in degrees Celsius.
    pub gpu_temp_c: f64,
    /// Filesystem usage that raises a warning, in percent.
    pub disk_pct: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            cpu_temp_c: CPU_TEMP_WARN_C,
            gpu_temp_c: GPU_TEMP_WARN_C,
            disk_pct: DISK_USAGE_WARN_PCT,
        }
    }
}

impl Thresholds {
    /// Clamp into the ranges the settings form offers, falling back to the
    /// defaults for non-finite input.
    pub fn sanitized(self) -> Thresholds {
        let temp = |v: f64, fallback: f64| {
            if v.is_finite() {
                v.clamp(40.0, 105.0)
            } else {
                fallback
            }
        };
        Thresholds {
            cpu_temp_c: temp(self.cpu_temp_c, CPU_TEMP_WARN_C),
            gpu_temp_c: temp(self.gpu_temp_c, GPU_TEMP_WARN_C),
            disk_pct: if self.disk_pct.is_finite() {
                self.disk_pct.clamp(50.0, 99.0)
            } else {
                DISK_USAGE_WARN_PCT
            },
        }
    }

    pub fn cpu_crit_c(&self) -> f64 {
        (self.cpu_temp_c + TEMP_CRIT_OFFSET_C).min(110.0)
    }

    pub fn gpu_crit_c(&self) -> f64 {
        (self.gpu_temp_c + TEMP_CRIT_OFFSET_C).min(110.0)
    }

    pub fn disk_crit_pct(&self) -> f64 {
        (self.disk_pct + DISK_CRIT_OFFSET_PCT).min(100.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    /// Stable machine readable id, e.g. `cpu_temp` or `service_inactive:smbd`.
    pub id: String,
    /// `warning` or `critical`.
    pub severity: &'static str,
    pub title: String,
    pub detail: String,
}

impl Alert {
    pub fn warning(id: &str, title: &str, detail: impl Into<String>) -> Alert {
        Alert {
            id: id.to_string(),
            severity: "warning",
            title: title.to_string(),
            detail: detail.into(),
        }
    }

    pub fn critical(id: &str, title: &str, detail: impl Into<String>) -> Alert {
        Alert {
            id: id.to_string(),
            severity: "critical",
            title: title.to_string(),
            detail: detail.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "severity": self.severity,
            "title": self.title,
            "detail": self.detail,
        })
    }
}

/// Everything the rules look at. `None` means "not available" (rule skipped).
#[derive(Clone, Debug, Default)]
pub struct AlertInput {
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub ssd_used_pct: Option<f64>,
    pub hdd_used_pct: Option<f64>,
    pub ssd_health: Option<String>,
    pub ssd_reallocated: Option<f64>,
    pub hdd_health: Option<String>,
    pub hdd_reallocated: Option<f64>,
    /// `(unit, label)` of services that are not active.
    pub inactive_services: Vec<(String, String)>,
    pub battery_health_pct: Option<f64>,
    pub battery_capacity_pct: Option<f64>,
    pub battery_status: Option<String>,
    pub battery_charge_limit_pct: Option<f64>,
}

/// Severity ordering used for the summary and for the UI.
pub fn severity_rank(severity: &str) -> u8 {
    if severity == "critical" {
        2
    } else {
        1
    }
}

fn temp_alert(
    out: &mut Vec<Alert>,
    id: &str,
    label: &str,
    temp: Option<f64>,
    warn: f64,
    crit: f64,
) {
    let Some(t) = temp else { return };
    if !t.is_finite() || t <= 0.0 {
        return;
    }
    if t >= crit {
        out.push(Alert::critical(
            id,
            &format!("{label} temperature critical"),
            format!("{t:.1} °C (limit {crit:.0} °C) - throttle or shutdown risk"),
        ));
    } else if t >= warn {
        out.push(Alert::warning(
            id,
            &format!("{label} temperature high"),
            format!("{t:.1} °C (warning from {warn:.0} °C)"),
        ));
    }
}

fn usage_alert(out: &mut Vec<Alert>, id: &str, label: &str, pct: Option<f64>, warn: f64, crit: f64) {
    let Some(p) = pct else { return };
    if !p.is_finite() || p <= 0.0 {
        return;
    }
    if p >= crit {
        out.push(Alert::critical(
            id,
            &format!("{label} almost full"),
            format!("{p:.1}% used (critical from {crit:.0}%)"),
        ));
    } else if p >= warn {
        out.push(Alert::warning(
            id,
            &format!("{label} filling up"),
            format!("{p:.1}% used (warning from {warn:.0}%)"),
        ));
    }
}

fn smart_alert(
    out: &mut Vec<Alert>,
    id: &str,
    label: &str,
    health: Option<&str>,
    reallocated: Option<f64>,
) {
    if let Some(health) = health {
        let ok = health.eq_ignore_ascii_case("PASSED") || health.eq_ignore_ascii_case("OK");
        if !health.is_empty() && !ok && !health.eq_ignore_ascii_case("UNKNOWN") {
            out.push(Alert::critical(
                id,
                &format!("{label} SMART health failed"),
                format!("self-assessment reports {health} - back up and plan a replacement"),
            ));
            return;
        }
    }
    if let Some(bad) = reallocated.filter(|v| *v > 0.0) {
        out.push(Alert::critical(
            id,
            &format!("{label} reallocated sectors"),
            format!("{bad:.0} reallocated sector(s) - the disk is degrading"),
        ));
    }
}

/// Evaluate every rule with the shipped default thresholds.
///
/// Test-only: every production caller goes through [`evaluate_with`] so the
/// operator's configured limits apply (`/api/stats`, the webhook notifier).
#[cfg(test)]
pub fn evaluate(input: &AlertInput) -> Vec<Alert> {
    evaluate_with(input, &Thresholds::default())
}

/// Evaluate every rule against the operator's configured thresholds and return
/// the alerts, worst first.
pub fn evaluate_with(input: &AlertInput, t: &Thresholds) -> Vec<Alert> {
    let t = t.sanitized();
    let mut out: Vec<Alert> = Vec::new();

    temp_alert(&mut out, "cpu_temp", "CPU", input.cpu_temp, t.cpu_temp_c, t.cpu_crit_c());
    temp_alert(&mut out, "gpu_temp", "GPU", input.gpu_temp, t.gpu_temp_c, t.gpu_crit_c());

    usage_alert(&mut out, "ssd_usage", "SSD", input.ssd_used_pct, t.disk_pct, t.disk_crit_pct());
    usage_alert(&mut out, "hdd_usage", "HDD", input.hdd_used_pct, t.disk_pct, t.disk_crit_pct());

    smart_alert(
        &mut out,
        "ssd_smart",
        "SSD",
        input.ssd_health.as_deref(),
        input.ssd_reallocated,
    );
    smart_alert(
        &mut out,
        "hdd_smart",
        "HDD",
        input.hdd_health.as_deref(),
        input.hdd_reallocated,
    );

    for (unit, label) in &input.inactive_services {
        out.push(Alert::warning(
            &format!("service_inactive:{unit}"),
            &format!("Service not running: {label}"),
            format!("{unit} is inactive - restart it from the dashboard when appropriate"),
        ));
    }

    if let Some(health) = input.battery_health_pct {
        if health.is_finite() && health < BATTERY_HEALTH_WARN_PCT {
            out.push(Alert::warning(
                "battery_health",
                "Battery health degraded",
                format!(
                    "{health:.0}% of the design capacity (warning below {BATTERY_HEALTH_WARN_PCT:.0}%)"
                ),
            ));
        }
    }

    // 100% charge while a charge limit is configured: the limit is not respected.
    let limit = input.battery_charge_limit_pct.filter(|l| *l < 99.5);
    if let (Some(limit), Some(cap)) = (limit, input.battery_capacity_pct) {
        let charging = input
            .battery_status
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case("Charging") || s.eq_ignore_ascii_case("Full"))
            .unwrap_or(false);
        if cap >= 99.5 && charging {
            out.push(Alert::warning(
                "battery_charge_limit",
                "Battery at 100% despite charge limit",
                format!(
                    "charge limit is {limit:.0}% but the battery sits at {cap:.0}% (limit not honored)"
                ),
            ));
        }
    }

    out.sort_by_key(|a| std::cmp::Reverse(severity_rank(a.severity)));
    out
}

/// `{ "warning": n, "critical": n, "total": n }`
pub fn summary(alerts: &[Alert]) -> Value {
    let critical = alerts.iter().filter(|a| a.severity == "critical").count();
    json!({
        "warning": alerts.len() - critical,
        "critical": critical,
        "total": alerts.len(),
    })
}

pub fn to_json(alerts: &[Alert]) -> Value {
    Value::Array(alerts.iter().map(|a| a.to_json()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(alerts: &[Alert]) -> Vec<&str> {
        alerts.iter().map(|a| a.id.as_str()).collect()
    }

    #[test]
    fn cpu_temperature_thresholds() {
        let mut i = AlertInput::default();
        i.cpu_temp = Some(79.9);
        assert!(evaluate(&i).is_empty());
        i.cpu_temp = Some(80.0);
        assert_eq!(evaluate(&i)[0].severity, "warning");
        i.cpu_temp = Some(90.0);
        let a = evaluate(&i);
        assert_eq!(a[0].severity, "critical");
        assert_eq!(a[0].id, "cpu_temp");
    }

    #[test]
    fn gpu_temperature_thresholds() {
        let mut i = AlertInput::default();
        i.gpu_temp = Some(85.0);
        assert_eq!(evaluate(&i)[0].id, "gpu_temp");
        assert_eq!(evaluate(&i)[0].severity, "warning");
        i.gpu_temp = Some(95.0);
        assert_eq!(evaluate(&i)[0].severity, "critical");
    }

    #[test]
    fn disk_usage_thresholds() {
        let mut i = AlertInput::default();
        i.ssd_used_pct = Some(84.0);
        i.hdd_used_pct = Some(86.0);
        let a = evaluate(&i);
        assert_eq!(ids(&a), vec!["hdd_usage"]);
        assert_eq!(a[0].severity, "warning");
        i.hdd_used_pct = Some(96.0);
        assert_eq!(evaluate(&i)[0].severity, "critical");
        assert_eq!(evaluate(&i)[0].id, "hdd_usage");
    }

    #[test]
    fn smart_failures_and_reallocations_are_critical() {
        let mut i = AlertInput::default();
        i.ssd_health = Some("PASSED".into());
        i.ssd_reallocated = Some(0.0);
        assert!(evaluate(&i).is_empty(), "healthy disks stay quiet");
        i.ssd_health = Some("FAILED!".into());
        assert_eq!(evaluate(&i)[0].severity, "critical");
        assert_eq!(evaluate(&i)[0].id, "ssd_smart");

        let mut i = AlertInput::default();
        i.hdd_health = Some("PASSED".into());
        i.hdd_reallocated = Some(8.0);
        let a = evaluate(&i);
        assert_eq!(a[0].id, "hdd_smart");
        assert_eq!(a[0].severity, "critical");
        assert!(a[0].detail.contains('8'));
    }

    #[test]
    fn inactive_services_report_one_alert_each() {
        let mut i = AlertInput::default();
        i.inactive_services = vec![
            ("smbd".into(), "Samba (smbd)".into()),
            ("hd-idle".into(), "hd-idle".into()),
        ];
        let a = evaluate(&i);
        assert_eq!(a.len(), 2);
        assert!(ids(&a).contains(&"service_inactive:smbd"));
        assert_eq!(a[0].severity, "warning");
    }

    #[test]
    fn battery_health_and_charge_limit_rules() {
        let mut i = AlertInput::default();
        i.battery_health_pct = Some(69.0);
        let a = evaluate(&i);
        assert_eq!(a[0].id, "battery_health");
        assert_eq!(a[0].severity, "warning");

        let mut i = AlertInput::default();
        i.battery_health_pct = Some(85.0);
        i.battery_capacity_pct = Some(100.0);
        i.battery_status = Some("Charging".into());
        i.battery_charge_limit_pct = Some(60.0);
        let a = evaluate(&i);
        assert_eq!(ids(&a), vec!["battery_charge_limit"]);
        assert!(a[0].title.contains("100%"));

        // a limit of 100% (or none) must not fire
        let mut i = AlertInput::default();
        i.battery_capacity_pct = Some(100.0);
        i.battery_status = Some("Full".into());
        i.battery_charge_limit_pct = Some(100.0);
        assert!(evaluate(&i).is_empty());

        // 100% while discharging is fine too
        let mut i = AlertInput::default();
        i.battery_capacity_pct = Some(100.0);
        i.battery_status = Some("Discharging".into());
        i.battery_charge_limit_pct = Some(60.0);
        assert!(evaluate(&i).is_empty());
    }

    #[test]
    fn missing_telemetry_never_fires() {
        let i = AlertInput::default();
        assert!(evaluate(&i).is_empty());
        assert_eq!(summary(&[]), json!({"warning": 0, "critical": 0, "total": 0}));
    }

    #[test]
    fn configured_thresholds_are_honoured() {
        let t = Thresholds { cpu_temp_c: 70.0, gpu_temp_c: 75.0, disk_pct: 60.0 };
        let mut i = AlertInput::default();
        i.cpu_temp = Some(72.0);
        i.gpu_temp = Some(72.0);
        i.ssd_used_pct = Some(65.0);
        let a = evaluate_with(&i, &t);
        assert_eq!(ids(&a), vec!["cpu_temp", "ssd_usage"]);
        assert_eq!(a[0].severity, "warning");
        assert!(a[0].detail.contains("70"), "detail names the configured limit: {}", a[0].detail);
        // just below the configured warning stays quiet
        i.cpu_temp = Some(69.9);
        i.ssd_used_pct = Some(59.9);
        assert!(evaluate_with(&i, &t).is_empty());
        // the critical level rides TEMP_CRIT_OFFSET_C above the warning
        assert_eq!(t.cpu_crit_c(), 80.0);
        assert_eq!(t.disk_crit_pct(), 70.0);
    }

    #[test]
    fn thresholds_are_clamped_before_use() {
        let t = Thresholds { cpu_temp_c: 500.0, gpu_temp_c: -20.0, disk_pct: f64::NAN }.sanitized();
        assert_eq!(t.cpu_temp_c, 105.0);
        assert_eq!(t.gpu_temp_c, 40.0);
        assert_eq!(t.disk_pct, DISK_USAGE_WARN_PCT);
        assert_eq!(Thresholds::default().cpu_crit_c(), CPU_TEMP_CRIT_C);
        assert_eq!(Thresholds::default().disk_crit_pct(), DISK_USAGE_CRIT_PCT);
    }

    #[test]
    fn critical_alerts_sort_first_and_summary_counts_them() {
        let i = AlertInput {
            cpu_temp: Some(95.0),
            ssd_used_pct: Some(86.0),
            inactive_services: vec![("smbd".into(), "Samba".into())],
            ..Default::default()
        };
        let a = evaluate(&i);
        assert_eq!(a[0].severity, "critical");
        assert_eq!(summary(&a), json!({ "warning": 2, "critical": 1, "total": 3 }));
        let json = to_json(&a);
        assert_eq!(json[0]["id"], "cpu_temp");
        assert!(json[0].get("detail").is_some());
    }
}
