//! Push notifications for alerts: Discord, Telegram, ntfy and generic webhooks.
//!
//! The transport is deliberately tiny: one `ureq` request per notification,
//! issued from `tokio::task::spawn_blocking` so the HTTP server keeps serving
//! while a slow endpoint is contacted. Nothing else in the process is blocked.
//!
//! Two things are pure (and therefore unit tested): the URL validator that keeps
//! the daemon from being used as an SSRF gadget, and the dispatcher state
//! machine that decides which notifications are due.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::alerts::Alert;
use crate::pricing::now_unix;
use crate::settings::Settings;
use crate::state::App;

/// Hard upper bound for one delivery attempt.
pub const WEBHOOK_TIMEOUT_SECS: u64 = 8;
/// How often the alert dispatcher evaluates the rules.
pub const TICK_SECS: u64 = 30;

/// A masked secret marker: a URL containing it is treated as "unchanged".
pub const MASK: &str = "••••";

// ------------------------------------------------------------ url validation

/// Why an IP literal must never be contacted by the webhook transport.
///
/// Loopback, unspecified and link-local (which is where every cloud metadata
/// endpoint lives) are refused; RFC 1918 LAN addresses are deliberately allowed
/// so a self-hosted `ntfy` on `192.168.*` / `10.*` keeps working.
pub fn blocked_ip_reason(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                Some("loopback webhook hosts are refused")
            } else if v4.is_link_local() {
                Some("link-local (169.254.0.0/16) webhook hosts are refused")
            } else if v4.is_unspecified() || v4.octets()[0] == 0 {
                Some("unspecified webhook hosts are refused")
            } else if v4.is_broadcast() {
                Some("broadcast webhook hosts are refused")
            } else {
                None
            }
        }
        IpAddr::V6(v6) => {
            // ::ffff:127.0.0.1 and friends are IPv4 under the hood: check them
            // as IPv4 so the whole 127.0.0.0/8 and 169.254.0.0/16 blocks apply.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return blocked_ip_reason(IpAddr::V4(v4));
            }
            if v6.is_loopback() {
                Some("loopback webhook hosts are refused")
            } else if v6.is_unspecified() {
                Some("unspecified webhook hosts are refused")
            } else if is_link_local_v6(&v6) {
                Some("link-local (fe80::/10) webhook hosts are refused")
            } else {
                None
            }
        }
    }
}

/// `fe80::/10` (and the deprecated `fec0::/10` site-local block) are never
/// routable destinations for a notification.
fn is_link_local_v6(ip: &Ipv6Addr) -> bool {
    let seg = ip.segments()[0];
    seg & 0xffc0 == 0xfe80 || seg & 0xffc0 == 0xfec0
}

/// `(scheme, host, port)` from a webhook URL.
///
/// Userinfo (`user:pass@`) is dropped here: credentials in the URL are never
/// part of the connection decision, never logged, and never echoed back. IPv6
/// literals are unbracketed and `:port` is stripped for both families before
/// any IP check runs.
pub fn split_webhook_url(raw: &str) -> Result<(String, String, u16), String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let (scheme, rest, default_port) = if lower.starts_with("https://") {
        ("https", &raw[8..], 443u16)
    } else if lower.starts_with("http://") {
        ("http", &raw[7..], 80u16)
    } else {
        return Err("webhook URL must start with http:// or https://".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("webhook URL has no host".into());
    }
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err("webhook URL has a malformed IPv6 host".into());
        };
        let port = after.strip_prefix(':').unwrap_or("");
        (inside.to_string(), port.to_string())
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.to_string()),
            None => (hostport.to_string(), String::new()),
        }
    };
    let host = host.trim().trim_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("webhook URL has no host".into());
    }
    let port = if port.is_empty() {
        default_port
    } else {
        port.parse::<u16>()
            .map_err(|_| "webhook URL has an invalid port".to_string())?
    };
    Ok((scheme.to_string(), host, port))
}

/// Validate an operator supplied webhook URL.
///
/// Only `http`/`https` are accepted: `file://`, `gopher://`, `localhost`, any
/// loopback or unspecified address and every link-local / cloud metadata block
/// (`169.254.0.0/16`, `fe80::/10`, `::ffff:169.254.0.0/112`) are refused, as is
/// anything with whitespace or control characters (request splitting).
pub fn validate_webhook_url(url: &str) -> Result<String, String> {
    let raw = url.trim();
    if raw.is_empty() {
        return Err("webhook URL is empty".into());
    }
    if raw.len() > 2048 {
        return Err("webhook URL is too long".into());
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '<' || c == '>')
    {
        return Err("webhook URL contains whitespace or control characters".into());
    }
    let (_scheme, host, _port) = split_webhook_url(raw)?;
    if host == "localhost" || host.ends_with(".localhost") {
        return Err("localhost webhook hosts are refused".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if let Some(why) = blocked_ip_reason(ip) {
            return Err(why.into());
        }
    }
    Ok(raw.to_string())
}

/// Resolve the webhook host right before sending and refuse the whole request
/// when *any* answer is loopback, unspecified, link-local or metadata.
///
/// A DNS name can point at an address the URL validator never saw, so this is
/// the check that actually stops `ssrf.example.com -> 169.254.169.254`.
pub fn check_destination(url: &str) -> Result<(), String> {
    let (scheme, host, port) = split_webhook_url(url)?;
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| format!("could not resolve webhook host: {:?}", e.kind()))?
            .collect(),
    };
    if addrs.is_empty() {
        return Err("webhook host resolved to no address".into());
    }
    for addr in &addrs {
        if let Some(why) = blocked_ip_reason(addr.ip()) {
            return Err(format!("webhook destination refused: {why} ({scheme} host)"));
        }
    }
    Ok(())
}

/// Translate a `ureq` error without ever echoing the request URL.
///
/// `ureq`'s `Display`/`Debug` for both variants embeds the full URL, and the URL
/// is where Discord/Telegram tokens live, so only the status code and the
/// transport error *kind* are reported.
pub fn describe_send_error(err: &ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, _) => format!("HTTP {code} from webhook endpoint"),
        ureq::Error::Transport(t) => {
            format!("webhook transport error: {:?}", t.kind())
        }
    }
}

/// `https://discord.com/api/webhooks/••••` style preview for the UI.
///
/// Any `user:pass@` userinfo is dropped first, so basic-auth credentials in the
/// URL are never echoed. The secret lives in the last path segments, so only the
/// first two are kept (and only when at least three exist, so a two-segment
/// token is never shown); anything shorter is masked whole.
pub fn mask_webhook_url(url: &str) -> String {
    let raw = url.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return MASK.to_string();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // strip userinfo: only the host[:port] may ever be shown
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() {
        return MASK.to_string();
    }
    let path = rest.strip_prefix(authority).unwrap_or("");
    let segments: Vec<&str> = path
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let prefix = format!("{scheme}://{host}");
    if segments.len() >= 3 {
        format!("{prefix}/{}/{}/{}", segments[0], segments[1], MASK)
    } else {
        format!("{prefix}/{}", MASK)
    }
}

// --------------------------------------------------------------- transport

/// Which transport a settings row describes.
pub fn is_known_type(kind: &str) -> bool {
    crate::settings::WEBHOOK_TYPES.contains(&kind)
}

/// The `(url, content_type, body)` triple for one notification.
pub fn build_request(
    kind: &str,
    url: &str,
    chat_id: &str,
    title: &str,
    detail: &str,
) -> Result<(String, String, String), String> {
    if !is_known_type(kind) {
        return Err(format!("unknown webhook type: {kind}"));
    }
    let url = validate_webhook_url(url)?;
    let text = if detail.is_empty() {
        title.to_string()
    } else {
        format!("{title}\n{detail}")
    };
    match kind {
        "discord" => {
            // Discord renders Markdown; a bold first line reads as a headline.
            let body = json!({ "content": format!("**{title}**\n{detail}") });
            Ok((url, json_ct(), body.to_string()))
        }
        "telegram" => {
            if chat_id.trim().is_empty() {
                return Err("telegram requires telegram_chat_id".into());
            }
            let body = json!({ "chat_id": chat_id, "text": text, "disable_web_page_preview": true });
            Ok((url, json_ct(), body.to_string()))
        }
        "ntfy" => Ok((url, "text/plain; charset=utf-8".to_string(), text)),
        "generic" => {
            let body = json!({
                "ts": now_unix(),
                "source": "g7-monitor",
                "title": title,
                "detail": detail,
            });
            Ok((url, json_ct(), body.to_string()))
        }
        other => Err(format!("unknown webhook type: {other}")),
    }
}

fn json_ct() -> String {
    "application/json".to_string()
}

/// One delivery result, kept as `last_notification` for the dashboard.
#[derive(Clone, Debug)]
pub struct Delivery {
    pub ok: bool,
    pub message: String,
}

impl Delivery {
    pub fn to_json(&self, ts: i64) -> Value {
        json!({ "ts": ts, "ok": self.ok, "message": self.message })
    }
}

/// Blocking send; always called from `spawn_blocking`.
pub fn send_blocking(
    kind: &str,
    url: &str,
    chat_id: &str,
    title: &str,
    detail: &str,
) -> Delivery {
    let (url, content_type, body) = match build_request(kind, url, chat_id, title, detail) {
        Ok(req) => req,
        Err(e) => {
            return Delivery {
                ok: false,
                message: e,
            }
        }
    };
    // Re-resolve immediately before sending: a name that validates fine can
    // still answer with a loopback / metadata address.
    if let Err(e) = check_destination(&url) {
        return Delivery {
            ok: false,
            message: e,
        };
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(WEBHOOK_TIMEOUT_SECS))
        // never follow a redirect: a 30x is how an open redirect pivots to
        // metadata or loopback after the URL check has already passed
        .redirects(0)
        .user_agent(concat!("g7-monitor/", env!("CARGO_PKG_VERSION")))
        .build();
    let mut request = agent
        .post(&url)
        .set("Content-Type", &content_type)
        .set("Title", title)
        .set("Tags", "warning");
    if kind == "ntfy" {
        request = request.set("Priority", "4");
    }
    match request.send_string(&body) {
        Ok(resp) => Delivery {
            ok: true,
            message: format!("HTTP {}", resp.status()),
        },
        Err(e) => Delivery {
            ok: false,
            message: describe_send_error(&e),
        },
    }
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// Async wrapper: the request happens on the blocking pool.
pub async fn deliver(settings: Settings, title: String, detail: String) -> Delivery {
    let kind = settings.webhook_type.clone();
    let url = settings.webhook_url.clone();
    let chat_id = settings.telegram_chat_id.clone();
    match tokio::task::spawn_blocking(move || send_blocking(&kind, &url, &chat_id, &title, &detail))
        .await
    {
        Ok(d) => d,
        Err(e) => Delivery {
            ok: false,
            message: format!("notification task failed: {e}"),
        },
    }
}

// -------------------------------------------------------------- dispatcher

/// Alerts that are currently firing, and when each was last pushed.
#[derive(Debug, Default)]
pub struct Notifier {
    /// alert id -> human title, so a recovery message can name the condition
    pub active: HashMap<String, String>,
    /// alert id -> unix ts of the last successful push
    pub last_sent: HashMap<String, i64>,
    /// last delivery attempt, exposed as `last_notification`
    pub last: Option<Value>,
}

/// What one tick wants to push.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub fire: Vec<Alert>,
    pub recovered: Vec<(String, String)>,
}

impl Notifier {
    /// Decide which notifications are due, updating the active set.
    ///
    /// `fire` only contains alerts that just appeared (and are outside the
    /// cooldown); `recovered` contains the alerts that cleared since last tick,
    /// so a push channel also learns about recovery.
    pub fn plan(&mut self, alerts: &[Alert], now: i64, cooldown_secs: i64) -> Plan {
        let mut plan = Plan::default();
        for alert in alerts {
            match self.active.get(&alert.id) {
                Some(_) => {}
                None => {
                    self.active.insert(alert.id.clone(), alert.title.clone());
                    let cooled = self
                        .last_sent
                        .get(&alert.id)
                        .map(|ts| now - *ts >= cooldown_secs)
                        .unwrap_or(true);
                    if cooled {
                        plan.fire.push(alert.clone());
                    }
                }
            }
        }
        let mut cleared: Vec<String> = self
            .active
            .keys()
            .filter(|id| !alerts.iter().any(|a| &a.id == *id))
            .cloned()
            .collect();
        cleared.sort();
        for id in cleared {
            if let Some(title) = self.active.remove(&id) {
                plan.recovered.push((id.clone(), title));
                // a fresh occurrence notifies immediately again
                self.last_sent.remove(&id);
            }
        }
        plan
    }

    pub fn mark_sent(&mut self, id: &str, ts: i64, delivery: &Delivery) {
        if delivery.ok {
            self.last_sent.insert(id.to_string(), ts);
        }
        self.last = Some(delivery.to_json(ts));
    }

    /// Record the outcome of a one-off (test) delivery without touching the
    /// per-alert cooldown bookkeeping.
    pub fn record(&mut self, ts: i64, delivery: &Delivery) {
        self.last = Some(delivery.to_json(ts));
    }

    pub fn last_json(&self) -> Value {
        self.last.clone().unwrap_or(Value::Null)
    }
}

/// Evaluate the rules once and push whatever is due. Called from a tokio task.
pub async fn tick(app: &Arc<App>) {
    let settings = app.settings_snapshot();
    let input = crate::api::alert_input(app);
    let alerts = crate::alerts::evaluate_with(&input, &settings.thresholds());
    let cooldown = settings.alert_cooldown_mins as i64 * 60;
    let now = now_unix();

    let plan = match app.notifier.lock() {
        Ok(mut n) => n.plan(&alerts, now, cooldown),
        Err(_) => return,
    };
    if !settings.webhook_enabled || !settings.webhook_configured() {
        return;
    }

    for alert in plan.fire {
        let delivery = deliver(
            settings.clone(),
            format!("[{}] {}", alert.severity, alert.title),
            alert.detail.clone(),
        )
        .await;
        if let Ok(mut n) = app.notifier.lock() {
            n.mark_sent(&alert.id, now_unix(), &delivery);
        }
    }
    for (id, title) in plan.recovered {
        let delivery = deliver(
            settings.clone(),
            format!("[recovered] {title}"),
            "the condition cleared".to_string(),
        )
        .await;
        if let Ok(mut n) = app.notifier.lock() {
            n.mark_sent(&format!("recovery:{id}"), now_unix(), &delivery);
        }
    }
}

/// Background dispatcher: one evaluation every `TICK_SECS`.
pub async fn monitor_loop(app: Arc<App>) {
    loop {
        tick(&app).await;
        tokio::time::sleep(Duration::from_secs(TICK_SECS)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(id: &str, title: &str) -> Alert {
        Alert::warning(id, title, "detail")
    }

    #[test]
    fn only_http_and_https_urls_are_accepted() {
        assert!(validate_webhook_url("https://discord.com/api/webhooks/1/x").is_ok());
        // RFC 1918 LAN endpoints stay usable for a self-hosted ntfy
        assert!(validate_webhook_url("http://192.168.1.9:8080/hook").is_ok());
        assert!(validate_webhook_url("http://10.0.0.5:8080/topic").is_ok());
        assert!(validate_webhook_url("  https://ntfy.sh/topic  ").is_ok());
        assert!(validate_webhook_url("file:///etc/passwd").is_err());
        assert!(validate_webhook_url("gopher://example.com/").is_err());
        assert!(validate_webhook_url("").is_err());
        assert!(validate_webhook_url("https://exa mple.com/x").is_err());
        assert!(validate_webhook_url("https://example.com/a\r\nX-Injected: 1").is_err());
        assert!(validate_webhook_url("https://example.com/\u{0}").is_err());
        assert!(validate_webhook_url("https://").is_err());
        assert!(validate_webhook_url(&format!("https://x.com/{}", "a".repeat(3000))).is_err());
    }

    #[test]
    fn ssrf_targets_are_refused() {
        for bad in [
            // loopback, plain and mapped, with and without a port
            "http://127.0.0.1:8080/hook",
            "http://127.1.2.3/hook",
            "http://[::1]:8080/hook",
            "http://[::1]/hook",
            "http://[::ffff:127.0.0.1]:8080/hook",
            // unspecified
            "http://0.0.0.0:9000/hook",
            "http://0.1.2.3/hook",
            "http://[::]:8080/hook",
            // link-local / cloud metadata
            "http://169.254.169.254/latest/meta-data",
            "http://169.254.1.5/hook",
            "http://[::ffff:169.254.169.254]:80/latest/meta-data",
            "http://[fe80::1]/hook",
            "http://[fe80::1]:8080/hook",
            // names that mean loopback
            "http://localhost/hook",
            "http://localhost:8080/hook",
            "http://api.localhost/hook",
            // userinfo must not smuggle a blocked host past the check
            "https://user:pw@169.254.169.254/",
            "https://user:pw@127.0.0.1:8080/hook",
        ] {
            assert!(validate_webhook_url(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn hosts_and_ports_are_split_for_both_families() {
        assert_eq!(
            split_webhook_url("https://example.com:8443/x").unwrap(),
            ("https".into(), "example.com".into(), 8443)
        );
        assert_eq!(
            split_webhook_url("http://example.com/x").unwrap(),
            ("http".into(), "example.com".into(), 80)
        );
        assert_eq!(
            split_webhook_url("https://[::ffff:169.254.169.254]:80/x").unwrap(),
            ("https".into(), "::ffff:169.254.169.254".into(), 80)
        );
        assert_eq!(
            split_webhook_url("http://[fe80::1]:8080/x").unwrap(),
            ("http".into(), "fe80::1".into(), 8080)
        );
        // userinfo is dropped from the host
        assert_eq!(
            split_webhook_url("https://user:pw@hooks.example.com/a").unwrap(),
            ("https".into(), "hooks.example.com".into(), 443)
        );
        assert!(split_webhook_url("http://host:notaport/x").is_err());
        assert!(split_webhook_url("http://[::1/x").is_err());
    }

    #[test]
    fn unresolved_metadata_names_are_caught_before_sending() {
        // a literal is checked without touching the resolver
        assert!(check_destination("http://[::ffff:169.254.169.254]:80/x").is_err());
        assert!(check_destination("http://169.254.169.254/x").is_err());
        assert!(check_destination("http://[::]:8080/x").is_err());
        assert!(check_destination("http://[::1]:8080/x").is_err());
        assert!(check_destination("http://127.0.0.1/x").is_err());
        // a LAN address is allowed, that is the self-hosted ntfy case
        assert!(check_destination("http://192.168.1.9:8080/topic").is_ok());
    }

    #[test]
    fn delivery_errors_never_echo_the_webhook_secret() {
        // a refused destination reports the rule, never the URL
        let secret = "http://example.invalid/hook/SECRET-TOKEN";
        let d = send_blocking("generic", "http://127.0.0.1:1/hook?token=SECRET-TOKEN", "", "t", "d");
        assert!(!d.ok);
        assert!(!d.message.contains("SECRET-TOKEN"), "{}", d.message);
        assert!(!d.message.contains("127.0.0.1"), "{}", d.message);

        // a transport failure reports only the error kind
        let d = send_blocking("generic", secret, "", "t", "d");
        assert!(!d.ok);
        assert!(!d.message.contains("SECRET-TOKEN"), "{}", d.message);
    }

    #[test]
    fn masking_hides_userinfo_and_tokens() {
        // basic-auth credentials in the URL are never echoed
        let masked = mask_webhook_url("https://user:S3cretPw@hooks.example.com/api/v1/SECRET");
        assert_eq!(masked, "https://hooks.example.com/api/v1/••••");
        assert!(!masked.contains("S3cretPw"));
        assert!(!masked.contains("SECRET"));
        assert!(!masked.contains("user"));
        // a two-segment token is masked whole
        let masked = mask_webhook_url("https://user:pw@api.telegram.org/botTOKEN/sendMessage");
        assert_eq!(masked, "https://api.telegram.org/••••");
        assert!(!masked.contains("TOKEN"));
        assert_eq!(mask_webhook_url("https://user:pw@"), MASK);
    }

    #[test]
    fn masking_never_leaks_the_secret() {
        let discord = "https://discord.com/api/webhooks/123456/abcdefSECRET";
        assert_eq!(mask_webhook_url(discord), "https://discord.com/api/webhooks/••••");
        assert!(!mask_webhook_url(discord).contains("abcdefSECRET"));
        // one short segment is masked whole
        assert_eq!(mask_webhook_url("https://ntfy.sh/g7home"), "https://ntfy.sh/••••");
        assert_eq!(
            mask_webhook_url("https://api.telegram.org/botTOKEN/sendMessage"),
            "https://api.telegram.org/••••"
        );
        assert_eq!(mask_webhook_url("nonsense"), MASK);
        assert!(!mask_webhook_url("https://hooks.example.com/SECRET").contains("SECRET"));
    }

    #[test]
    fn payloads_match_each_transport() {
        let (url, ct, body) = build_request(
            "discord",
            "https://discord.com/api/webhooks/1/x",
            "",
            "CPU temperature high",
            "82.0 C",
        )
        .unwrap();
        assert!(url.starts_with("https://discord.com/"));
        assert!(ct.starts_with("application/json"));
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v["content"].as_str().unwrap().contains("CPU temperature high"));

        let (_, _, body) = build_request(
            "telegram",
            "https://api.telegram.org/botT/sendMessage",
            "-100200",
            "t",
            "d",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["chat_id"], "-100200");
        assert_eq!(v["text"], "t\nd");
        assert!(build_request(
            "telegram",
            "https://api.telegram.org/botT/sendMessage",
            "",
            "t",
            "d"
        )
        .is_err());

        let (_, ct, body) =
            build_request("ntfy", "https://ntfy.sh/topic", "", "t", "d").unwrap();
        assert!(ct.starts_with("text/plain"));
        assert_eq!(body, "t\nd");

        let (_, _, body) = build_request("generic", "https://example.com/hook", "", "t", "d").unwrap();
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["source"], "g7-monitor");
        assert_eq!(v["title"], "t");

        assert!(build_request("slack", "https://example.com/hook", "", "t", "d").is_err());
        // an invalid URL never reaches the transport
        assert!(build_request("generic", "file:///etc/passwd", "", "t", "d").is_err());
    }

    #[test]
    fn dispatcher_fires_once_per_alert_and_announces_recovery() {
        let mut n = Notifier::default();
        let alerts = vec![alert("cpu_temp", "CPU hot")];
        let first = n.plan(&alerts, 1000, 900);
        assert_eq!(first.fire.len(), 1);
        assert!(first.recovered.is_empty());
        n.mark_sent("cpu_temp", 1000, &Delivery { ok: true, message: "HTTP 204".into() });
        assert_eq!(n.last_sent.get("cpu_temp"), Some(&1000));

        // still firing: nothing new is pushed
        assert_eq!(n.plan(&alerts, 1030, 900), Plan::default());

        // cleared: one recovery message, and the state is clean again
        n.mark_sent("recovery:cpu_temp", 1040, &Delivery { ok: true, message: "HTTP 204".into() });
        let cleared = n.plan(&[], 1040, 900);
        assert_eq!(cleared.fire.len(), 0);
        assert_eq!(cleared.recovered, vec![("cpu_temp".to_string(), "CPU hot".to_string())]);
        assert!(n.active.is_empty());
        assert!(!n.last_sent.contains_key("cpu_temp"));

        // a new occurrence notifies immediately
        assert_eq!(n.plan(&alerts, 1050, 900).fire.len(), 1);
    }

    #[test]
    fn cooldown_suppresses_immediate_resends() {
        let mut n = Notifier::default();
        n.mark_sent("cpu_temp", 1000, &Delivery { ok: true, message: "HTTP 204".into() });
        // a fresh alert id outside the map but inside the cooldown for that id
        let first = n.plan(&[alert("cpu_temp", "CPU hot")], 1100, 900);
        assert!(first.fire.is_empty(), "cooldown holds the push back");
        assert!(n.active.contains_key("cpu_temp"), "state still tracks it");
        // clearing resets the cooldown
        n.plan(&[], 1200, 900);
        assert_eq!(n.plan(&[alert("cpu_temp", "CPU hot")], 1300, 900).fire.len(), 1);
    }

    #[test]
    fn failed_delivery_is_reported_but_does_not_hold_the_cooldown() {
        let mut n = Notifier::default();
        n.mark_sent("gpu_temp", 1000, &Delivery { ok: false, message: "timeout".into() });
        assert!(n.last_sent.is_empty(), "only successful pushes start a cooldown");
        let last = n.last_json();
        assert_eq!(last["ok"], false);
        assert_eq!(last["message"], "timeout");
        assert_eq!(last["ts"], 1000);
        assert_eq!(Notifier::default().last_json(), Value::Null);
    }

    #[test]
    fn several_alerts_are_tracked_independently() {
        let mut n = Notifier::default();
        let alerts = vec![alert("cpu_temp", "CPU hot"), alert("ssd_usage", "SSD filling up")];
        assert_eq!(n.plan(&alerts, 10, 900).fire.len(), 2);
        assert_eq!(n.active.len(), 2);
        let cleared = n.plan(&alerts[..1], 20, 900);
        assert_eq!(cleared.recovered.len(), 1);
        assert_eq!(cleared.recovered[0].0, "ssd_usage");
        assert_eq!(n.active.len(), 1);
    }

    #[test]
    fn truncate_keeps_messages_short() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("0123456789abcdef", 5), "01234");
    }

    #[test]
    fn known_transports_are_advertised() {
        for kind in ["discord", "telegram", "ntfy", "generic"] {
            assert!(is_known_type(kind));
        }
        assert!(!is_known_type("slack"));
    }
}
