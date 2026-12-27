//! Optional Docker container monitoring.
//!
//! When no Docker socket is present (`/var/run/docker.sock`, or whatever
//! `G7_DOCKER_SOCKET` points at) every function here is one `stat` call away
//! from returning `{ "available": false, "containers": [] }`, so a machine
//! without Docker pays no polling cost and keeps the same JSON shape.
//!
//! With a socket the daemon is queried over HTTP/1.1 written straight into a
//! `UnixStream` (`/containers/json`, `/containers/{id}/stats`), which avoids the
//! `bollard` + `hyper` dependency tree entirely: the release binary and the
//! ~5 MB RSS budget cannot afford a second HTTP stack just for this.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::state::App;

/// How often the container list and stats are refreshed.
pub const POLL_SECS: u64 = 10;
/// Default Docker daemon socket.
pub const DEFAULT_SOCKET: &str = "/var/run/docker.sock";
/// Environment override, useful for rootless Docker or tests.
pub const SOCKET_ENV: &str = "G7_DOCKER_SOCKET";
/// Longest accepted container id / name (Docker itself uses 64 hex chars).
pub const MAX_ID_LEN: usize = 128;
/// Hard cap on a single daemon response.
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
/// Timeout for one daemon round trip.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// The socket path to use, without touching the filesystem.
pub fn socket_path() -> PathBuf {
    match std::env::var(SOCKET_ENV) {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v.trim()),
        _ => PathBuf::from(DEFAULT_SOCKET),
    }
}

/// The empty section returned when Docker is not installed.
///
/// Every field the dashboard reads is always present, so the Web UI never hits
/// an `undefined` when there is no daemon at all: `running`, `cpu_pct`,
/// `mem_mb` and `reason` are emitted here exactly like in a healthy snapshot.
pub fn unavailable() -> Value {
    json!({
        "available": false,
        "count": 0,
        "running": 0,
        "cpu_pct": 0.0,
        "mem_mb": 0.0,
        "reason": NO_SOCKET_REASON,
        "error": NO_SOCKET_REASON,
        "containers": [],
    })
}

/// `reason` / `error` text of an unavailable snapshot.
pub const NO_SOCKET_REASON: &str = "no docker socket";

/// Docker accepts `[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}` for names, and container
/// ids are hex, so the same rule covers both and rules out any path traversal
/// (` ../../containers/x`) before a URL is built.
pub fn valid_container_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_ID_LEN {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.' || *b == b'-')
}

// ------------------------------------------------------------- http over unix

/// One HTTP/1.1 request/response over the Docker socket.
pub async fn http(sock: &Path, method: &str, path: &str) -> Result<(u16, Vec<u8>), String> {
    let mut stream = tokio::time::timeout(REQUEST_TIMEOUT, UnixStream::connect(sock))
        .await
        .map_err(|_| "docker socket connect timed out".to_string())?
        .map_err(|e| format!("docker socket connect failed: {e}"))?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("docker request write failed: {e}"))?;
    let mut raw = Vec::new();
    let read = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("docker response read failed: {e}"))?;
            if n == 0 {
                return Ok::<(), String>(());
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.len() > MAX_RESPONSE {
                return Err("docker response too large".to_string());
            }
        }
    })
    .await
    .map_err(|_| "docker response timed out".to_string())?;
    read?;
    parse_http_response(&raw)
}

/// Split a raw HTTP/1.1 response into `(status, body)`.
///
/// Docker answers with `Content-Length` for the JSON endpoints and with chunked
/// encoding for `/logs`, so both are handled.
pub fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed docker response (no header terminator)".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed docker status line: {status_line}"))?;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        } else if name == "content-length" {
            length = value.parse::<usize>().ok();
        }
    }
    let body = if chunked {
        dechunk(body)
    } else if let Some(n) = length {
        body.get(..n).unwrap_or(body).to_vec()
    } else {
        body.to_vec()
    };
    Ok((status, body))
}

/// Decode a chunked HTTP body (`<hex len>\r\n<data>\r\n` ... `0\r\n\r\n`).
pub fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        let Some(rel) = body[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&body[i..i + rel]).to_string();
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        i += rel + 2;
        if size == 0 {
            break;
        }
        let end = (i + size).min(body.len());
        out.extend_from_slice(&body[i..end]);
        i = end + 2;
    }
    out
}

/// Strip the 8 byte Docker log stream framing (`[stream, 0, 0, 0, len_be32]`).
///
/// A TTY container logs plain text, so the framing is only removed when the
/// whole buffer really is framed; otherwise the bytes are returned untouched.
pub fn demux_logs(raw: &[u8]) -> String {
    if !looks_framed(raw) {
        return String::from_utf8_lossy(raw).to_string();
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i + 8 <= raw.len() {
        let header = &raw[i..i + 8];
        if header[0] > 2 || header[1] != 0 || header[2] != 0 || header[3] != 0 {
            break;
        }
        let size = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let start = i + 8;
        // a truncated frame contributes whatever payload actually arrived
        let end = start.saturating_add(size).min(raw.len());
        out.extend_from_slice(&raw[start..end]);
        if end < start.saturating_add(size) {
            i = raw.len();
            break;
        }
        i = end;
    }
    if i < raw.len() {
        out.extend_from_slice(&raw[i..]);
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Docker's multiplexed stream starts with `[stream, 0, 0, 0, len_be32]`.
/// A TTY container emits plain text, so the header shape is what tells them
/// apart; a truncated tail is still ours to unpack.
fn looks_framed(raw: &[u8]) -> bool {
    raw.len() >= 8 && raw[0] <= 2 && raw[1] == 0 && raw[2] == 0 && raw[3] == 0
}

// ------------------------------------------------------------------ parsing

/// One container as the dashboard shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
}

/// Parse `/containers/json?all=1`.
pub fn parse_container_list(body: &[u8]) -> Vec<Container> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item.get("Id").and_then(|v| v.as_str())?.to_string();
            if id.is_empty() {
                return None;
            }
            let name = item
                .get("Names")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim_start_matches('/')
                .to_string();
            Some(Container {
                short_id: id.chars().take(12).collect(),
                name,
                image: item
                    .get("Image")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                state: item
                    .get("State")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                status: item
                    .get("Status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                id,
            })
        })
        .collect()
}

/// `(cpu_pct, mem_mb, mem_limit_mb)` from `/containers/{id}/stats?stream=false`.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub cpu_pct: f64,
    pub mem_mb: f64,
    pub mem_limit_mb: f64,
}

pub fn parse_stats(body: &[u8]) -> Stats {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return Stats {
            cpu_pct: 0.0,
            mem_mb: 0.0,
            mem_limit_mb: 0.0,
        };
    };
    let cpu = v.get("cpu_stats").cloned().unwrap_or(Value::Null);
    let pre = v.get("precpu_stats").cloned().unwrap_or(Value::Null);
    let delta = |path: &[&str]| -> Option<f64> {
        let get = |root: &Value| {
            let mut cur = root;
            for key in path {
                cur = cur.get(*key)?;
            }
            cur.as_f64()
        };
        Some(get(&cpu)? - get(&pre).unwrap_or(0.0))
    };
    let cpu_delta = delta(&["cpu_usage", "total_usage"]).unwrap_or(0.0);
    let system_delta = delta(&["system_cpu_usage"]).unwrap_or(0.0);
    let online = cpu
        .get("online_cpus")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            cpu.get("cpu_usage")
                .and_then(|u| u.get("percpu_usage"))
                .and_then(|v| v.as_array())
                .map(|a| a.len() as u64)
        })
        .unwrap_or(1) as f64;
    let cpu_pct = if system_delta > 0.0 && cpu_delta > 0.0 {
        (cpu_delta / system_delta * online * 100.0 * 10.0).round() / 10.0
    } else {
        0.0
    };

    let mem = v.get("memory_stats").cloned().unwrap_or(Value::Null);
    let usage = mem.get("usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cache = mem
        .get("stats")
        .and_then(|s| s.get("cache").or_else(|| s.get("inactive_file")))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let used = (usage - cache).max(0.0);
    let limit = mem.get("limit").and_then(|v| v.as_f64()).unwrap_or(0.0);
    Stats {
        cpu_pct,
        mem_mb: (used / 1_048_576.0 * 10.0).round() / 10.0,
        mem_limit_mb: (limit / 1_048_576.0 * 10.0).round() / 10.0,
    }
}

/// Extract a container id out of `/<kind>/docker-<id>[.scope]` paths.
pub fn container_id_from_cgroup(text: &str) -> Option<String> {
    for token in text.split(['/', '\n']) {
        let token = token.trim();
        let token = token.strip_suffix(".scope").unwrap_or(token);
        let id = match token.rfind("docker-") {
            Some(at) => &token[at + 7..],
            None => token,
        };
        if is_container_id(id) {
            return Some(id.to_string());
        }
    }
    None
}

/// A full or short container id: 12..=64 hex characters.
fn is_container_id(id: &str) -> bool {
    id.len() >= 12 && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Extract the container id out of `/proc/self/mountinfo`.
///
/// A cgroup-v2 host shows the id in the mount source, not in
/// `/proc/self/cgroup` with the classic `docker-<id>.scope` shape:
/// `/docker/containers/<64-hex>/resolv.conf` and
/// `/containers/<64-hex>/hostname` both appear there.
pub fn container_id_from_mountinfo(text: &str) -> Option<String> {
    let tokens: Vec<&str> = text
        .split(|c: char| c == '/' || c.is_whitespace())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        if *token != "containers" {
            continue;
        }
        if let Some(id) = tokens.get(i + 1) {
            if is_container_id(id) {
                return Some((*id).to_string());
            }
        }
    }
    None
}

/// The container this process runs in, so a `docker_stop` can never kill the
/// monitor itself.
///
/// Both shapes are inspected: `/proc/self/cgroup` (cgroup v1 `docker-<id>.scope`
/// and cgroup v2 `/docker/<id>`) and, on cgroup-v2 hosts, the mount table, where
/// the id only shows up as `/docker/containers/<id>/...`.
pub fn own_container_id() -> Option<String> {
    if !Path::new("/.dockerenv").exists() && !Path::new("/run/.containerenv").exists() {
        return None;
    }
    if let Ok(cgroup) = std::fs::read_to_string("/proc/self/cgroup") {
        if let Some(id) = container_id_from_cgroup(&cgroup) {
            return Some(id);
        }
    }
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    container_id_from_mountinfo(&mountinfo)
}

/// True when `target` names the container that runs g7-monitor.
///
/// Called *after* `resolve_id`, so a name (`g7-monitor`), a 12-char short id and
/// the full 64-char id all land on the same container.
pub fn is_own_container(live: &Value, target: &str) -> bool {
    let Some(own) = own_container_id() else {
        return false;
    };
    let own_full = resolve_id(live, &own);
    let target_full = resolve_id(live, target);
    same_container(&own_full, &target_full)
}

/// Compare two container references by full id, short id or unambiguous prefix.
pub fn same_container(own: &str, target: &str) -> bool {
    let own = own.trim();
    let target = target.trim();
    if own.is_empty() || target.is_empty() {
        return false;
    }
    if own == target {
        return true;
    }
    let short = |s: &str| s.chars().take(12).collect::<String>();
    if short(own) == short(target) {
        return true;
    }
    (target.len() >= 12 && own.starts_with(target)) || (own.len() >= 12 && target.starts_with(own))
}

// ------------------------------------------------------------------ polling

/// Build the `docker` section of `/api/stats`.
///
/// The shape is identical on every path - healthy, socket error, daemon error:
/// `count`, `running`, `cpu_pct`, `mem_mb`, `reason` and `containers` are always
/// emitted, so the Web UI never hits a missing field.
pub async fn snapshot(sock: &Path) -> Value {
    let (status, body) = match http(sock, "GET", "/containers/json?all=1").await {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "available": true,
                "count": 0,
                "running": 0,
                "cpu_pct": 0.0,
                "mem_mb": 0.0,
                "reason": e.clone(),
                "error": e,
                "containers": [],
            })
        }
    };
    if status != 200 {
        let reason = format!("docker daemon returned HTTP {status}");
        return json!({
            "available": true,
            "count": 0,
            "running": 0,
            "cpu_pct": 0.0,
            "mem_mb": 0.0,
            "reason": reason.clone(),
            "error": reason,
            "containers": [],
        });
    }
    let containers = parse_container_list(&body);
    let total = containers.len();
    let running = containers
        .iter()
        .filter(|c| c.state == "running")
        .count();
    let mut out = Vec::with_capacity(containers.len());
    let mut cpu_pct = 0.0f64;
    let mut mem_mb = 0.0f64;
    for c in containers {
        // statistics are only served for running containers
        let stats = if c.state == "running" {
            match http(sock, "GET", &format!("/containers/{}/stats?stream=false", c.id)).await {
                Ok((200, body)) => parse_stats(&body),
                _ => Stats {
                    cpu_pct: 0.0,
                    mem_mb: 0.0,
                    mem_limit_mb: 0.0,
                },
            }
        } else {
            Stats {
                cpu_pct: 0.0,
                mem_mb: 0.0,
                mem_limit_mb: 0.0,
            }
        };
        out.push(json!({
            "id": c.id,
            "short_id": c.short_id,
            "name": c.name,
            "image": c.image,
            "state": c.state,
            "status": c.status,
            "cpu_pct": stats.cpu_pct,
            "mem_mb": stats.mem_mb,
            "mem_limit_mb": stats.mem_limit_mb,
        }));
    }
    // aggregates: the dashboard's one-line Docker row needs a single number
    for item in &out {
        cpu_pct += item.get("cpu_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
        mem_mb += item.get("mem_mb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    }
    json!({
        "available": true,
        "count": total,
        "running": running,
        "cpu_pct": (cpu_pct * 10.0).round() / 10.0,
        "mem_mb": (mem_mb * 10.0).round() / 10.0,
        "reason": Value::Null,
        "error": Value::Null,
        "containers": out,
    })
}

/// `start` / `stop` / `restart` one container.
pub async fn action(sock: &Path, verb: &str, id: &str) -> Result<String, String> {
    if !valid_container_id(id) {
        return Err("invalid container id".into());
    }
    let method = match verb {
        "start" => "POST",
        "stop" => "POST",
        "restart" => "POST",
        _ => return Err(format!("unknown docker action: {verb}")),
    };
    let (status, body) = http(sock, method, &format!("/containers/{id}/{verb}")).await?;
    match status {
        204 | 304 => Ok(format!("container {verb} accepted")),
        200..=299 => Ok(format!("container {verb} accepted")),
        _ => {
            let msg = String::from_utf8_lossy(&body).trim().to_string();
            Err(format!(
                "docker daemon returned HTTP {status}{}",
                if msg.is_empty() {
                    String::new()
                } else {
                    format!(": {}", crate::notify::truncate(&msg, 160))
                }
            ))
        }
    }
}

/// Last `lines` log lines of one container, framing removed.
pub async fn logs(sock: &Path, id: &str, lines: usize) -> Result<Vec<String>, String> {
    if !valid_container_id(id) {
        return Err("invalid container id".into());
    }
    let lines = lines.clamp(1, crate::api::MAX_LOG_LINES);
    let path = format!("/containers/{id}/logs?stdout=1&stderr=1&timestamps=0&tail={lines}");
    let (status, body) = http(sock, "GET", &path).await?;
    if status != 200 {
        return Err(format!("docker daemon returned HTTP {status}"));
    }
    let text = demux_logs(&body);
    Ok(text
        .lines()
        .rev()
        .take(lines)
        .collect::<Vec<&str>>()
        .into_iter()
        .rev()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect())
}

/// Resolve a user supplied short id / name to the full id in the live snapshot.
pub fn resolve_id(live: &Value, id: &str) -> String {
    let Some(items) = live
        .get("docker")
        .and_then(|d| d.get("containers"))
        .and_then(|c| c.as_array())
    else {
        return id.to_string();
    };
    for item in items {
        let full = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let short = item.get("short_id").and_then(|v| v.as_str()).unwrap_or("");
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if !full.is_empty() && (full == id || short == id || name == id || full.starts_with(id)) {
            return full.to_string();
        }
    }
    id.to_string()
}

/// Background poller: refreshes `live["docker"]` every `POLL_SECS`.
///
/// A machine without a Docker socket exits immediately, so nothing is polled
/// and no memory is spent on it.
pub async fn monitor_loop(app: Arc<App>) {
    let sock = socket_path();
    if !sock.exists() {
        app.live_set("docker", unavailable());
        return;
    }
    loop {
        let value = snapshot(&sock).await;
        let available = value
            .get("available")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        app.live_set("docker", value);
        if !available {
            return;
        }
        tokio::time::sleep(Duration::from_secs(POLL_SECS)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_ids_are_validated_before_use() {
        assert!(valid_container_id("a"));
        assert!(valid_container_id("web"));
        assert!(valid_container_id("3f4a1b2c9d8e"));
        assert!(valid_container_id("my.app_1-test"));
        assert!(valid_container_id(&"a".repeat(MAX_ID_LEN)));
        assert!(!valid_container_id(""));
        assert!(!valid_container_id(&"a".repeat(MAX_ID_LEN + 1)));
        assert!(!valid_container_id("../etc/passwd"));
        assert!(!valid_container_id("-leading-dash"));
        assert!(!valid_container_id("has space"));
        assert!(!valid_container_id("web/../../containers/json"));
        assert!(!valid_container_id("web?all=1"));
        assert!(!valid_container_id("web\nstop"));
    }

    #[test]
    fn container_list_is_parsed() {
        let body = br#"[
            {"Id":"3f4a1b2c9d8e7f60aa11","Names":["/g7-web"],"Image":"nginx:alpine",
             "State":"running","Status":"Up 3 hours"},
            {"Id":"aa11bb22cc33dd44ee55","Names":["/g7-db"],"Image":"postgres:16",
             "State":"exited","Status":"Exited (0) 2 hours ago"},
            {"Names":["/broken"],"State":"running"}
        ]"#;
        let list = parse_container_list(body);
        assert_eq!(list.len(), 2, "an entry without an id is dropped");
        assert_eq!(list[0].name, "g7-web");
        assert_eq!(list[0].short_id, "3f4a1b2c9d8e");
        assert_eq!(list[0].id, "3f4a1b2c9d8e7f60aa11");
        assert_eq!(list[0].image, "nginx:alpine");
        assert_eq!(list[1].state, "exited");
        assert!(parse_container_list(b"not json").is_empty());
        assert!(parse_container_list(b"{}").is_empty());
    }

    #[test]
    fn stats_are_converted_to_percent_and_megabytes() {
        let body = br#"{
            "cpu_stats":{"cpu_usage":{"total_usage":2000000,"percpu_usage":[1,2]},
                         "system_cpu_usage":10000000,"online_cpus":2},
            "precpu_stats":{"cpu_usage":{"total_usage":1000000},
                            "system_cpu_usage":9000000},
            "memory_stats":{"usage":209715200,"limit":1073741824,
                            "stats":{"cache":104857600}}
        }"#;
        let s = parse_stats(body);
        // cpu_delta 1e6 over system_delta 1e6 on 2 cpus = 200%
        assert!((s.cpu_pct - 200.0).abs() < 0.05);
        // 200 MiB - 100 MiB cache = 100 MiB
        assert!((s.mem_mb - 100.0).abs() < 0.05);
        assert!((s.mem_limit_mb - 1024.0).abs() < 0.05);

        // no previous sample: 0% and never a division by zero
        let cold = parse_stats(
            br#"{"cpu_stats":{"system_cpu_usage":5},"precpu_stats":{},"memory_stats":{}}"#,
        );
        assert_eq!(cold.cpu_pct, 0.0);
        assert_eq!(cold.mem_mb, 0.0);
        assert!(parse_stats(b"garbage").cpu_pct == 0.0);
    }

    #[test]
    fn http_responses_are_split_correctly() {
        let raw = b"HTTP/1.1 200 OK\r\nApi-Version: 1.44\r\nContent-Length: 2\r\n\r\n[]";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"[]");

        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(chunked).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"hello world");

        let error = b"HTTP/1.1 404 Not Found\r\nContent-Length: 21\r\n\r\n{\"message\":\"no such\"}";
        assert_eq!(parse_http_response(error).unwrap().0, 404);
        assert!(parse_http_response(b"garbage").is_err());
        // a truncated body never panics
        assert_eq!(
            parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nab")
                .unwrap()
                .1,
            b"ab"
        );
    }

    #[test]
    fn log_framing_is_removed() {
        let mut raw = Vec::new();
        for (stream, line) in [(1u8, b"first line\n".as_slice()), (2u8, b"second line\n".as_slice())] {
            raw.push(stream);
            raw.extend_from_slice(&[0, 0, 0]);
            raw.extend_from_slice(&(line.len() as u32).to_be_bytes());
            raw.extend_from_slice(line);
        }
        assert_eq!(demux_logs(&raw), "first line\nsecond line\n");

        // TTY containers return plain text and must be passed through
        let plain = b"just text\nno framing\n";
        assert_eq!(demux_logs(plain), "just text\nno framing\n");
        assert_eq!(demux_logs(b""), "");
        // a truncated frame keeps the payload bytes that arrived
        assert_eq!(demux_logs(&raw[..12]), "firs");
        assert_eq!(demux_logs(&raw[..8]), "");
    }

    #[test]
    fn own_container_is_detected_from_cgroups() {
        assert_eq!(
            container_id_from_cgroup("0::/docker/3f4a1b2c9d8e7f60aa112233\n").as_deref(),
            Some("3f4a1b2c9d8e7f60aa112233")
        );
        assert_eq!(
            container_id_from_cgroup(
                "12:cpu:/system.slice/docker-aa11bb22cc33dd44ee55.scope\n"
            )
            .as_deref(),
            Some("aa11bb22cc33dd44ee55")
        );
        assert_eq!(container_id_from_cgroup("0::/init.scope\n"), None);
        assert_eq!(container_id_from_cgroup(""), None);
        assert_eq!(container_id_from_cgroup("0::/docker/short\n"), None);
    }

    #[test]
    fn own_container_is_detected_from_a_cgroup_v2_mount_table() {
        // Docker on a cgroup-v2 host: the id only shows up in the mount sources
        let mountinfo = "\
1234 1200 0:56 /docker/containers/3f4a1b2c9d8e7f60aa11223344556677889900aabbccddeeff00112233445566/resolv.conf \
/etc/resolv.conf rw,relatime - ext4 /dev/sda1 rw\n\
1235 1200 0:57 /containers/aa11bb22cc33dd44ee5566 rw - tmpfs tmpfs rw\n";
        assert_eq!(
            container_id_from_mountinfo(mountinfo).as_deref(),
            Some("3f4a1b2c9d8e7f60aa11223344556677889900aabbccddeeff00112233445566")
        );
        // no containers/ segment at all
        assert_eq!(
            container_id_from_mountinfo("/ / rw - overlay overlay rw\n"),
            None
        );
        // short (non-hex) ids are ignored
        assert_eq!(container_id_from_mountinfo("/containers/short/x"), None);
        assert_eq!(container_id_from_mountinfo(""), None);
    }

    #[test]
    fn stopping_self_is_refused_by_full_id_short_id_and_name() {
        let own = "3f4a1b2c9d8e7f60aa11223344556677";
        let own_short = "3f4a1b2c9d8e";
        assert!(same_container(own, own));
        assert!(same_container(own, own_short));
        assert!(same_container(own_short, own));
        // a name is resolved to its full id before this check (see
        // `is_own_container`), so a raw name is not an id match
        // a different container is never mistaken for the monitor
        assert!(!same_container(own, "aa11bb22cc33dd44ee55"));
        assert!(!same_container(own, "g7-web"));
        assert!(!same_container(own, ""));
        assert!(!same_container("", "g7-web"));
        // a 12-char prefix of another id is not the monitor either
        assert!(!same_container(own, "3f4a1b2c9d99"));
    }

    #[test]
    fn snapshot_and_action_shapes() {
        let v = unavailable();
        assert_eq!(v["available"], false);
        assert_eq!(v["containers"], json!([]));
        // the dashboard reads these fields unconditionally
        for key in ["running", "cpu_pct", "mem_mb", "reason", "count"] {
            assert!(!v[key].is_null(), "{key} must be present in an unavailable snapshot");
        }
        assert_eq!(v["running"], json!(0));
        assert_eq!(v["cpu_pct"], json!(0.0));
        assert_eq!(v["mem_mb"], json!(0.0));
        assert!(v["reason"].as_str().is_some());
        // the section is always present in the stats payload
        let stats = json!({ "cpu": {}, "docker": unavailable() });
        assert_eq!(stats["docker"]["available"], false);
        assert_eq!(stats["docker"]["running"], 0);
    }

    #[test]
    fn socket_path_honours_the_environment() {
        // the default is used when the override is absent or blank
        std::env::remove_var(SOCKET_ENV);
        assert_eq!(socket_path(), PathBuf::from(DEFAULT_SOCKET));
        std::env::set_var(SOCKET_ENV, "  ");
        assert_eq!(socket_path(), PathBuf::from(DEFAULT_SOCKET));
        std::env::set_var(SOCKET_ENV, "/run/user/1000/docker.sock");
        assert_eq!(socket_path(), PathBuf::from("/run/user/1000/docker.sock"));
        std::env::remove_var(SOCKET_ENV);
    }

    #[test]
    fn short_ids_are_resolved_against_the_live_snapshot() {
        let live = json!({
            "docker": {
                "available": true,
                "containers": [
                    {"id":"3f4a1b2c9d8e7f60aa11","short_id":"3f4a1b2c9d8e","name":"g7-web"}
                ]
            }
        });
        assert_eq!(resolve_id(&live, "3f4a1b2c9d8e"), "3f4a1b2c9d8e7f60aa11");
        assert_eq!(resolve_id(&live, "g7-web"), "3f4a1b2c9d8e7f60aa11");
        assert_eq!(resolve_id(&live, "3f4a1b"), "3f4a1b2c9d8e7f60aa11");
        // unknown ids fall through untouched (the daemon rejects them)
        assert_eq!(resolve_id(&live, "unknown1"), "unknown1");
        assert_eq!(resolve_id(&json!({}), "unknown1"), "unknown1");
    }
}
