//! Vietnamese (EVN) retail electricity pricing plus small numeric/date helpers.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::settings::Settings;

/// Off-peak-to-peak tariff bands of the EVN 6-tier retail schedule (kWh/month).
pub const EVN_TIER_BOUNDS: [f64; 6] = [50.0, 100.0, 200.0, 300.0, 400.0, f64::MAX];

/// Default EVN tier prices in VND per kWh (tiers 1..6).
pub const EVN_DEFAULT_TIERS_VND: [f64; 6] = [1984.0, 2050.0, 2380.0, 2998.0, 3350.0, 3460.0];

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Calendar date (UTC+7) for a unix timestamp, as `YYYY-MM-DD`.
pub fn vn_date(ts: i64) -> String {
    civil_from_days((ts + 7 * 3600).div_euclid(86400))
}

/// Howard Hinnant's `civil_from_days` algorithm (days since 1970-01-01).
pub fn civil_from_days(z: i64) -> String {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Cost in VND for `kwh` under the supplied pricing settings.
///
/// - `fixed`: flat VND/kWh, no VAT.
/// - `evn` + `progressive`: every kWh walks the 6 tiers, then VAT on top.
/// - `evn` + `marginal`: every kWh priced at the single selected tier, then VAT.
pub fn calc_vnd(s: &Settings, kwh: f64) -> f64 {
    if kwh <= 0.0 || !kwh.is_finite() {
        return 0.0;
    }
    if s.pricing_mode == "fixed" {
        return kwh * s.fixed_rate_vnd;
    }
    let mut vat = s.evn_vat_pct / 100.0;
    if !(0.0..=1.0).contains(&vat) {
        vat = 0.08;
    }
    let raw = if s.evn_mode == "progressive" {
        let mut rem = kwh;
        let mut prev = 0.0;
        let mut sum = 0.0;
        for (i, bound) in EVN_TIER_BOUNDS.iter().enumerate() {
            let span = if *bound == f64::MAX { f64::MAX } else { bound - prev };
            let take = rem.min(span);
            if take <= 0.0 {
                break;
            }
            sum += take * s.tier_rate(i);
            rem -= take;
            prev = *bound;
            if rem <= 0.0 {
                break;
            }
        }
        sum
    } else {
        kwh * s.tier_rate((s.evn_marginal_tier.clamp(1, 6) - 1) as usize)
    };
    raw * (1.0 + vat)
}

/// Cost under the configured display currency.
///
/// `calc_vnd` already works in "rate units", so switching `currency_code` and
/// the rate together (a preset) is enough; the arithmetic is unchanged and the
/// legacy `*_vnd` JSON keys keep their old meaning for VND installs.
pub fn calc_cost(s: &Settings, kwh: f64) -> f64 {
    calc_vnd(s, kwh)
}

/// Round a money amount to the configured number of decimals (0..=4).
pub fn round_money(s: &Settings, v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let factor = 10f64.powi(s.currency_decimals.min(4) as i32);
    (v * factor).round() / factor
}

/// Plain amount with the configured decimals, e.g. `12345` or `0.42`.
///
/// Used by the CSV export, where a symbol would break the column format.
pub fn format_amount(s: &Settings, v: f64) -> String {
    let decimals = s.currency_decimals.min(4) as usize;
    format!("{:.1$}", round_money(s, v), decimals)
}

/// Amount with its symbol, e.g. `3500 VND`, `$0.42` or `€12.30`.
pub fn format_money(s: &Settings, v: f64) -> String {
    let amount = format_amount(s, v);
    let symbol = s.currency_symbol.trim();
    if symbol.is_empty() {
        return amount;
    }
    // `VND`, `USD` style codes follow the amount; `$`, `€`, `£` lead it.
    if symbol.chars().any(|c| c.is_ascii_alphabetic()) {
        format!("{amount} {symbol}")
    } else {
        format!("{symbol}{amount}")
    }
}

pub fn days_in_month(ym: &str) -> i64 {
    let m: i64 = ym.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(30);
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => 28,
    }
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Settings {
        Settings::default()
    }

    #[test]
    fn marginal_evn_uses_tier_rate_plus_vat() {
        let mut st = s();
        st.pricing_mode = "evn".into();
        st.evn_mode = "marginal".into();
        st.evn_marginal_tier = 5;
        st.evn_vat_pct = 8.0;
        // 10 kWh at tier 5 (3350 VND) + 8% VAT
        assert!((calc_vnd(&st, 10.0) - 36_180.0).abs() < 1.0);
    }

    #[test]
    fn progressive_evn_sums_each_tier() {
        let mut st = s();
        st.pricing_mode = "evn".into();
        st.evn_mode = "progressive".into();
        st.evn_vat_pct = 0.0;
        // 450 kWh = 50*1984 + 50*2050 + 100*2380 + 100*2998 + 100*3350 + 50*3460
        let want = 50.0 * 1984.0
            + 50.0 * 2050.0
            + 100.0 * 2380.0
            + 100.0 * 2998.0
            + 100.0 * 3350.0
            + 50.0 * 3460.0;
        assert!((calc_vnd(&st, 450.0) - want).abs() < 1.0);
        // 50 kWh stays inside tier 1
        assert!((calc_vnd(&st, 50.0) - 50.0 * 1984.0).abs() < 1.0);
        // 500 kWh spills into the unbounded 6th tier
        let full = 50.0 * 1984.0
            + 50.0 * 2050.0
            + 100.0 * 2380.0
            + 100.0 * 2998.0
            + 100.0 * 3350.0
            + 100.0 * 3460.0;
        assert!((calc_vnd(&st, 500.0) - full).abs() < 1.0);
    }

    #[test]
    fn progressive_evn_applies_vat_after_summing() {
        let mut st = s();
        st.pricing_mode = "evn".into();
        st.evn_mode = "progressive".into();
        st.evn_vat_pct = 10.0;
        let raw = 50.0 * 1984.0 + 50.0 * 2050.0;
        assert!((calc_vnd(&st, 100.0) - raw * 1.10).abs() < 1.0);
    }

    #[test]
    fn fixed_mode_ignores_evn() {
        let mut st = s();
        st.pricing_mode = "fixed".into();
        st.fixed_rate_vnd = 3200.0;
        assert!((calc_vnd(&st, 10.0) - 32_000.0).abs() < 0.5);
    }

    #[test]
    fn zero_and_negative_kwh_cost_nothing() {
        let st = s();
        assert_eq!(calc_vnd(&st, 0.0), 0.0);
        assert_eq!(calc_vnd(&st, -5.0), 0.0);
        assert_eq!(calc_vnd(&st, f64::NAN), 0.0);
    }

    #[test]
    fn vn_date_handles_utc_offset() {
        // 2026-12-26T18:30:00Z is 2026-12-27 01:30 in Vietnam (UTC+7)
        assert_eq!(vn_date(1_798_309_800), "2026-12-27");
        assert_eq!(vn_date(1_798_300_000), "2026-12-26");
    }

    #[test]
    fn money_formatting_follows_the_currency() {
        // VND (default): no decimals, code after the amount
        let st = s();
        assert_eq!(format_amount(&st, 12_345.7), "12346");
        assert_eq!(format_money(&st, 12_345.7), "12346 VND");
        assert_eq!(round_money(&st, 12_345.6), 12_346.0);

        // USD: two decimals, `$` prefixed
        let mut st = s();
        st.apply_patch(&serde_json::json!({ "preset": "us_avg" }));
        assert_eq!(format_amount(&st, 0.4237), "0.42");
        assert_eq!(format_money(&st, 0.4237), "$0.42");
        assert!((calc_cost(&st, 10.0) - 1.7).abs() < 1e-9);

        // EUR keeps the symbol in front, JPY style codes stay behind
        let mut st = s();
        st.currency_symbol = "€".into();
        st.currency_code = "EUR".into();
        st.currency_decimals = 2;
        assert_eq!(format_money(&st, 12.3), "€12.30");
        let mut st = s();
        st.currency_symbol = "JPY".into();
        st.currency_decimals = 0;
        assert_eq!(format_money(&st, 12.6), "13 JPY");

        // empty / nonsense values never panic
        let mut st = s();
        st.currency_symbol = String::new();
        assert_eq!(format_money(&st, 7.0), "7");
        assert_eq!(format_money(&st, f64::NAN), "0");
        assert_eq!(round_money(&st, f64::INFINITY), 0.0);
    }

    #[test]
    fn currency_aware_cost_matches_the_legacy_vnd_field() {
        let st = s();
        for kwh in [0.0, 0.5, 12.5, 450.0] {
            assert_eq!(calc_cost(&st, kwh), calc_vnd(&st, kwh));
        }
    }

    #[test]
    fn days_in_month_is_calendar_aware() {
        assert_eq!(days_in_month("2026-12"), 31);
        assert_eq!(days_in_month("2026-02"), 28);
        assert_eq!(days_in_month("2026-04"), 30);
    }
}
