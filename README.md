<div align="center">

<img src="docs/assets/logo.png" alt="g7-monitor logo" width="112" />

# g7-monitor

**Self-hosted telemetry for a small Linux home server — wall power, thermals, disks, network and the electricity bill, in one ~5.5 MB Rust binary.**

![CI](https://github.com/NgDG24/g7-monitor/actions/workflows/ci.yml/badge.svg)
![Release](https://img.shields.io/github/v/release/NgDG24/g7-monitor?style=flat-square&color=34d399)

[![Rust](https://img.shields.io/badge/Rust-1.75%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![React + OpenUI](https://img.shields.io/badge/React%2019-OpenUI-61DAFB?logo=react&logoColor=white)](https://github.com/openui)
[![Ratatui](https://img.shields.io/badge/TUI-Ratatui-ff8c00)](https://ratatui.rs)
[![SQLite](https://img.shields.io/badge/Storage-SQLite%20WAL-003B57?logo=sqlite&logoColor=white)](https://sqlite.org)
[![Linux](https://img.shields.io/badge/Platform-Linux-FCC624?logo=linux&logoColor=black)](#requirements)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![GitHub Repo](https://img.shields.io/badge/GitHub-NgDG24%2Fg7--monitor-181717?logo=github&logoColor=white)](https://github.com/NgDG24/g7-monitor)

[Features](#why-g7-monitor) · [Screenshots](#screenshots) · [Architecture](#architecture) · [Quick Start](#quick-start) · [Configuration](#configuration-reference) · [Keybindings](#keyboard--mouse-reference) · [API](#rest-api-reference) · [Security](#security-model) · [Contributing](#development--testing)

</div>

![g7-monitor Overview Dashboard](docs/screenshots/web-overview.png)

---

`g7-monitor` samples wall power (Intel RAPL), CPU/DRAM load, temperatures, GPU state, battery health, disk SMART data, network throughput and disk I/O, keeps a 7-day history in SQLite, rolls it up into daily kWh, prices it with a configurable tariff (Vietnamese EVN 6-tier or a fixed rate), raises threshold alerts, and serves everything over a small JSON API with three front ends on top.

It began as a monitor for one laptop-turned-NAS. Nothing in the source is tied to that machine any more: hosts, IP addresses, disks, mount points and service names are detected or configured.

## What's new in v0.3.0

- **Push alert webhooks.** Discord, Telegram, ntfy and generic JSON targets, with per-rule cooldown, recovery notices, SSRF and redirect blocking, secret masking in the UI/API, and `POST /api/alerts/test`.
- **Optional Docker container monitoring.** Talks to `/var/run/docker.sock` (override with `G7_DOCKER_SOCKET`), lists containers with start/stop/restart and log tails, hides the panel when no socket is present, and refuses to stop its own container.
- **Multi-currency and global electricity presets.** `VND`, `USD`, `EUR` and `GBP`, with Vietnam EVN 6-tier, rental fixed rate, US, EU, UK and custom presets.
- **Per-core CPU bars and safe process `SIGTERM`.** Individual core utilisation is charted, and terminating a process returns `403` for PID 0/1, the monitor itself, kernel threads and critical daemons.
- **TUI updates.** `K` cycles cores, `P` / `c` opens processes, `W` opens webhooks, `v` toggles the view.

## Why `g7-monitor`?

- **~5.5 MB RAM, one static binary.** A Rust/Axum server with zero runtime dependencies (SQLite is bundled). `systemd` caps it at `MemoryMax=256M`; it never gets near it.
- **Standby-safe HDD SMART polling.** Every probe runs `smartctl -n standby`. When the drive answers `STANDBY` the monitor keeps the cached values and *never* spins it up — a sleeping NAS disk is left asleep, even from the dashboard's "Refresh SMART" button unless you force it.
- **Real hardware power telemetry.** Uses the Intel RAPL `psys` domain when the firmware exposes it, otherwise models wall power from `CPU + DRAM + platform_base_w` scaled by an adapter efficiency factor, all live-tunable.
- **Built-in Vietnam EVN billing.** 6-tier progressive or single marginal tier with VAT, a fixed-rate mode, and a CSV export of daily kWh and cost — no spreadsheet required.
- **Three front ends, one API.** A 4-tab OpenUI web SPA served by the monitor itself, a 4-tab mouse-enabled `ratatui` TUI for SSH sessions, and a 1-second `g7-stats` shell CLI for cron and scripts.

## Screenshots

| **Hardware & SMART (Standby-Safe)** | **Energy & EVN Billing** |
| :---: | :---: |
| ![Hardware & SMART](docs/screenshots/web-hardware.png) | ![Energy & EVN Billing](docs/screenshots/web-energy.png) |

| **Processes & Service Controls** | **Interactive Terminal TUI (`g7-tui`)** |
| :---: | :---: |
| ![Processes & Services](docs/screenshots/web-processes.png) | ![Interactive Terminal TUI](docs/screenshots/tui-overview.png) |

> All screenshots above are captured against simulated telemetry data (`homelab-nas`, RFC 6598/1918 documentation IPs).

## Interface comparison

| | **Web Dashboard** (OpenUI) | **Terminal TUI** (`g7-tui`) | **Quick CLI** (`g7-stats`) |
| --- | --- | --- | --- |
| Best for | daily driving, charts, dialogs | SSH sessions, low bandwidth | cron, scripts, one-liners |
| Stack | React 19 + `@openuidev/react-ui` + Vite | `ratatui` 0.29 + `crossterm` 0.28 | POSIX shell + `curl` |
| Input | mouse + keyboard shortcuts | mouse + keyboard, 4 tabs | flags |
| Live charts | power / temperature / network | sparklines and bar charts | text report, `--watch` |
| Actions | start/stop/restart units, HDD park | same, with confirm dialogs | `--json` passthrough |
| Served by | `g7-monitor` itself (same origin) | remote API over HTTP | remote API over HTTP |

### TUI preview

Rendered at 120x34 with full 256-colour support:

![Interactive Terminal TUI](docs/screenshots/tui-overview.png)

<details>
<summary><b>Plain-text ASCII fallback</b> (what it degrades to over a monochrome SSH pipe)</summary>

```text
┌ g7-monitor  homelab-nas · 100.64.0.10 · up 12d 04h ──────────────── 14:32:07 ┐
│ [1] Overview | [2] Hardware | [3] Processes & Services | [4] Energy & Billing │
├──────────────────┬──────────────────┬──────────────────┬───────────────────────┤
│ WALL POWER       │ CPU              │ RAM              │ TODAY                 │
│ 12.4 W           │ 7.3%             │ 38.1%            │ 0.298 kWh · 590 ₫     │
│ psys · ef 1.15   │ load .41 .38 .35 │ 2.9 / 7.6 GiB    │ 0.71 kg CO₂e          │
├──────────────────┴──────────────────┴──────────────────┴───────────────────────┤
│ Temperatures            │ Network                │ Disks                       │
│ CPU package   48.0 °C   │ eth0  ↓ 1.42  ↑ 0.31   │ Generic SATA SSD  41.0 °C   │
│ PCH / chipset 43.0 °C   │ tailscale0 ↓ 0.02 ↑ 0  │ NAS HDD STANDBY   (cached)  │
│ Fan          2180 RPM   │ 14.21 GiB this month   │ usage 46.2% · 12 340 h      │
├───────────────────────────────────────────────────────────────────────────────┤
│ Power  ▁▂▃▅▄▃▂▁▂▃▄▆▅▄▃▂  spikes at 28 W                            peak 31 W │
│ 1-4/Tab tabs | p pause | r refresh | ? Help | q quit                          │
└───────────────────────────────────────────────────────────────────────────────┘
```

</details>

## Architecture

```mermaid
flowchart LR
    subgraph collectors["Linux collectors"]
        P["/proc<br/>stat · cpuinfo · meminfo · net/dev · diskstats"]
        S["sysfs<br/>hwmon · thermal · powercap RAPL"]
        N["nvidia-smi"]
        H["smartctl -n standby"]
        J["journalctl"]
    end

    subgraph core["g7-monitor (Rust)"]
        SAMPLER["Sampler<br/>30 s interval"]
        DB[("SQLite WAL<br/>samples · energy_daily · settings")]
        API["Axum HTTP API<br/>JSON + static host"]
    end

    subgraph clients["Front ends"]
        WEB["Web SPA<br/>@openuidev/react-ui"]
        TUI["g7-tui<br/>ratatui"]
        CLI["g7-stats<br/>shell + curl"]
    end

    P --> SAMPLER
    S --> SAMPLER
    N --> SAMPLER
    H --> SAMPLER
    SAMPLER --> DB
    DB --> API
    J -. "logs on demand" .-> API
    API --> WEB
    API --> TUI
    API --> CLI
```

Power and thermal data never leave the machine: the API is a thin JSON layer over the SQLite history plus a live snapshot.

## Quick start

### Requirements

- Linux with `/proc` and `sysfs` (any modern distro; the code paths are x86_64-first but not x86_64-only)
- Rust 1.75+ (edition 2021) to build from source
- Node.js 20+ and npm to build the web dashboard
- Optional, for full telemetry: `smartmontools` (`smartctl`), `hdparm` (HDD park), an NVIDIA driver with `nvidia-smi`, and `systemd`

### 1-line install

```sh
curl -fsSL https://raw.githubusercontent.com/NgDG24/g7-monitor/main/scripts/install.sh | sudo sh
```

The script installs the release binary, the `g7-tui` companion, the web bundle and the `systemd` unit, then enables and starts `g7-monitor.service`.

### Docker / Docker Compose

```sh
docker run -d --name g7-monitor \
  --privileged --network host \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v g7-monitor-data:/var/lib/g7-monitor \
  ghcr.io/ngdg24/g7-monitor:latest
```

```sh
cp docker-compose.example.yml docker-compose.yml
docker compose up -d
```

Host telemetry needs host namespaces, so the container runs with `--network host` and `--privileged`; drop the `docker.sock` mount if you do not want container monitoring.

### Build from source

```sh
git clone https://github.com/NgDG24/g7-monitor.git
cd g7-monitor

cargo build --release --workspace          # crates/g7-monitor + crates/g7-tui
cd web && npm ci && npm run build && cd .. # web/dist
```

### Install (systemd)

```sh
sudo install -Dm0755 target/release/g7-monitor /usr/local/bin/g7-monitor
sudo install -Dm0755 target/release/g7-tui     /usr/local/bin/g7-tui
sudo install -Dm0755 scripts/g7-stats          /usr/local/bin/g7-stats
sudo install -d    /usr/local/share/g7-monitor/web
sudo cp -r web/dist/. /usr/local/share/g7-monitor/web/

sudo install -Dm0644 deploy/config.example.toml         /etc/g7-monitor/config.toml
sudo install -Dm0644 deploy/g7-monitor.service.example  /etc/systemd/system/g7-monitor.service

sudo systemctl daemon-reload
sudo systemctl enable --now g7-monitor
```

The service runs as `root` because it reads RAPL counters under `/sys/class/powercap`, reads raw disk SMART data, and restarts systemd units. Prefer an unprivileged user? Grant it read access to those paths and drop the `User=` line.

Then open <http://127.0.0.1:8080>. From another machine, tunnel the loopback port:

```sh
ssh -L 8080:127.0.0.1:8080 homelab-nas      # then browse http://localhost:8080
ssh -t homelab g7-tui                       # or run the TUI over SSH
```

> **Tip:** put the SSH alias in `~/.ssh/config` (`Host homelab` → `HostName 100.64.0.10`, `User you`) and `ssh -t homelab g7-tui` becomes a one-word remote dashboard.

## Configuration reference

Three sources, later wins: built-in default → `/etc/g7-monitor/config.toml` (or `$G7_CONFIG`) → `G7_*` environment variable. Keys are matched as `key` first, then `section.key`, so flat and `[server] bind = ...` layouts both work.

| Key | Env | Default | Meaning |
| --- | --- | --- | --- |
| `bind` | `G7_BIND` | `127.0.0.1:8080` | HTTP listen address (loopback by default) |
| `db_path` | `G7_DB_PATH` | `/var/lib/g7-monitor/metrics.db` | SQLite database with the history samples |
| `web_dir` | `G7_WEB_DIR` | `/usr/local/share/g7-monitor/web` | compiled dashboard (`index.html` + `assets/`) |
| `nas_mount` | `G7_NAS_MOUNT` | `/srv/nas/share` | share on the spinning disk (usage alert + device detection) |
| `hdd_device` | `G7_HDD_DEVICE` | auto | block device of the spinning disk |
| `ssd_device` | `G7_SSD_DEVICE` | auto | block device of the system SSD |
| `managed_services` | `G7_MANAGED_SERVICES` | `smbd,hd-idle,cockpit.socket,gnome-remote-desktop.service` | units the API may control |
| `monitored_only_services` | `G7_MONITORED_ONLY_SERVICES` | `ssh.socket,tailscaled` | observed but never controlled |
| `host_label` | `G7_HOST_LABEL` | kernel hostname | name in the dashboard header |
| `api_token` | `G7_API_TOKEN` | unset | shared secret for `/api/action`, `POST /api/settings`, `/api/logs` |
| — | `G7_CONFIG` | `/etc/g7-monitor/config.toml` | alternative config file path |
| — | `G7_MONITOR_URL` | `http://127.0.0.1:8080` | API base used by `g7-tui` and `g7-stats` |

Disks are auto-detected by following `nas_mount` to its backing device and by reading the `rotational` flag for the rest (see `crates/g7-monitor/src/detect.rs`). Tariff and adapter settings live in the `settings` table and are edited from the dashboard or `POST /api/settings`; `platform_base_w` is part of that payload.

`g7-tui` flags: `--url URL`, `--token TOKEN`, `--once` / `-1`, `--logs UNIT`, `--lines N` (1–200, default 40), `--csv`, `-i` / `--interval SEC` (1–3600, default 5), `-h`, `-V`.

`g7-stats` flags: `--report` (default), `--watch [SEC]`, `--json`, `--history [H]`, `--processes`, `--logs [UNIT] [N]`, `--settings`, `--csv`, `-h`.

## Electricity billing & power calibration

<details>
<summary><b>Power model: Intel RAPL, adapter efficiency and platform base</b></summary>

- **RAPL `psys`** is used directly when the firmware exposes the whole-platform energy counter under `/sys/class/powercap`. `power.wall_w` then equals the measured platform power.
- **Automatic fallback** (no `psys`): wall power is modelled as `(CPU + DRAM + platform_base_w) × adapter_factor_vendor`. `platform_base_w` (watts, editable at runtime with `b` / `B` in the TUI or `POST /api/settings`) covers chipset, NIC, fans and idle losses; the **adapter efficiency factor** (default `1.15`) converts DC component draw into AC wall draw.
- Every snapshot reports which path was taken and the effective factor, so a modelled number is never presented as a measurement.

</details>

<details>
<summary><b>Vietnamese EVN 6-tier tariff and fixed-rate mode</b></summary>

Default schedule (VND per kWh, editable per tier at runtime):

| Tier | Consumption band (kWh/month) | Default price |
| --- | --- | --- |
| 1 | 0 – 50 | 1 984 |
| 2 | 51 – 100 | 2 050 |
| 3 | 101 – 200 | 2 380 |
| 4 | 201 – 300 | 2 998 |
| 5 | 301 – 400 | 3 350 |
| 6 | 401 + | 3 460 |

- **`evn` + `progressive`** — every kWh walks the bands above, the subtotal is summed, then VAT is applied (`evn_vat_pct`, default **8 %**, clamped to 0–100 %).
- **`evn` + `marginal`** — every kWh is priced at the single selected tier (`evn_marginal_tier`, 1–6), then VAT.
- **`fixed`** — flat `fixed_rate_vnd` per kWh, **no VAT**, for operators on a flat contract.

Every response carries a human-readable `rate_desc` describing the active mode and rate. See `crates/g7-monitor/src/pricing.rs` for the pure-function implementation and its tests.

</details>

<details>
<summary><b>Extra-load simulator and CSV export</b></summary>

- In the **Energy & Billing** tab, `+` / `-` add or remove a simulated **extra load** of 5 W (0–100 W) to answer "what if I added an always-on box?" without touching the stored history.
- `GET /api/export.csv` returns `date,kwh,cost_vnd,pricing_mode`, one row per day — the daily kWh rollup priced with the *current* tariff. Also available as `g7-stats --csv` and `g7-tui --csv`.

</details>

## Keyboard & mouse reference

### Web dashboard

| Shortcut | Action |
| --- | --- |
| `1` `2` `3` `4` | jump to Overview / Hardware & Storage / Processes & Services / Energy & Billing |
| `p` | pause / resume polling |
| `r` | refresh now |
| mouse / click | tabs, chart ranges (1h · 6h · 24h · 7d), ranges 2s · 5s · 10s, dialogs and toasts |

### `g7-tui`

Global:

| Key | Action |
| --- | --- |
| `1`–`4` | switch tab (Overview, Hardware, Processes & Services, Energy & Billing) |
| `Tab` / `Shift+Tab` | next / previous tab |
| `p` | pause polling |
| `r` | refresh now |
| `?` | help overlay |
| `q`, `Ctrl+C` | quit |

Processes & Services tab:

| Key | Action |
| --- | --- |
| `↑` `↓` `PgUp` `PgDn` | scroll |
| `/` | filter processes (Enter to apply, Esc to clear) |
| `c` / `g` | sort by CPU / memory |
| `k` `j` / `←` `→` | select previous / next service |
| `l` | open the journal for the selected unit (Up/Down/PgUp/PgDn/Home/End, `r` reload, `Esc`/`q` close) |
| `u` / `d` / `x`, `Enter` | start / stop / restart the selected unit (allowlist only) |
| `R` / `P` | reboot / power off, behind a confirm dialog (`y`/`Enter`, `n`/`Esc`) |

Hardware tab: `s` parks the HDD now, `f` refreshes SMART (`force`-awake requires the API payload flag).

Energy & Billing tab:

| Key | Action |
| --- | --- |
| `m` | toggle pricing mode `evn` ↔ `fixed` |
| `t` / `T` | raise / lower the fixed rate by 500 VND, or step the marginal EVN tier |
| `+` / `-` | extra-load simulator ±5 W (0–100 W) |
| `b` / `B` | increase / decrease `platform_base_w` |

Mouse: click tabs, scroll tables and log views, wheel-scroll in the journal popup.

## REST API reference

All responses are JSON except `/api/export.csv` and the dashboard.

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/stats` | full live snapshot (power, thermals, disks, net, io, alerts, settings) |
| GET | `/api/history?hours=N` | bucketed series + daily kWh/cost |
| GET | `/api/processes` | top 15 processes by CPU |
| GET | `/api/logs?service=UNIT&lines=N` | journal tail of an allowlisted unit (1–200 lines) · token-gated |
| GET | `/api/export.csv` | daily kWh and cost history (`date,kwh,cost_vnd,pricing_mode`) |
| GET | `/api/settings` | current tariff / adapter settings + cost estimate |
| POST | `/api/settings` | patch pricing mode, fixed rate, EVN tier, adapter factor, `platform_base_w` · token-gated |
| POST | `/api/action` | `{"action": "...", "target": "...", "force": false}` · token-gated |
| GET | `/` | dashboard, falling back to `index.html` for client routes |

Actions: `hdd_spindown`, `refresh_smart`, `service_start`, `service_stop`, `service_restart`, `reboot`, `poweroff`. Responses are always JSON; protected units return `403`, unknown units `400`, a missing or wrong token `401`.

```sh
# Read
curl -s localhost:8080/api/stats | jq '.cpu.model, .power.wall_w, .alerts'
curl -s "localhost:8080/api/history?hours=24" | jq '.series.power | length'
curl -s localhost:8080/api/export.csv > energy.csv
curl -s "localhost:8080/api/logs?service=smbd&lines=20" \
     -H "X-API-Token: $G7_API_TOKEN"

# Write
curl -sX POST -H 'Content-Type: application/json' \
     -d '{"action":"hdd_spindown"}' localhost:8080/api/action

curl -sX POST -H 'Content-Type: application/json' \
     -d '{"action":"service_restart","target":"smbd"}' \
     -H "X-API-Token: $G7_API_TOKEN" localhost:8080/api/action

curl -sX POST -H 'Content-Type: application/json' \
     -d '{"pricing_mode":"fixed","fixed_rate_vnd":3200}' \
     -H "X-API-Token: $G7_API_TOKEN" localhost:8080/api/settings
```

`refresh_smart` never spins up a sleeping disk: it probes with `smartctl -n standby`, and when the drive answers `STANDBY` it keeps the cached SMART values and returns
`"HDD is in STANDBY - skipped SMART probe to avoid waking drive (cached SMART retained)"`.
Send `{"action":"refresh_smart","force":true}` to deliberately wake the drive.

### `/api/stats` host metadata

Everything a client would otherwise hardcode comes from the server:

| Field | Meaning |
| --- | --- |
| `cpu.model` | CPU model parsed from `/proc/cpuinfo` (`"Unknown CPU"` fallback) |
| `services[].manageable` / `.protected` | in the action allowlist / permanently untouchable |
| `services[].active`, `.state`, `.label`, `.unit` | live unit state |
| `meta.retention_days`, `meta.sample_interval_sec` | history retention (7 days) and sample interval (30 s) |
| `meta.history_keep_secs`, `meta.max_log_lines` | raw retention and log limits |
| `meta.bind`, `meta.auth_required` | effective listen address, and whether a token is demanded |
| `meta.managed_services`, `meta.monitored_only_services`, `meta.protected_units` | effective allowlists |
| `meta.platform_base_w` | modelled platform overhead in watts |

## Security model

- **Loopback by default.** The server binds `127.0.0.1:8080`; nothing is reachable until you say so. Exposing it is an explicit choice: set `G7_BIND` to a Tailscale or LAN address, add a token, and firewall the port.
- **Optional shared token.** With `G7_API_TOKEN` set, `POST /api/action`, `POST /api/settings` and `GET /api/logs` require `Authorization: Bearer <token>` or `X-API-Token: <token>` and answer `401` otherwise. Read-only endpoints (`/api/stats`, `/api/history`, `/api/processes`, `/api/export.csv`) stay open — keep them behind loopback, a tailnet or a TLS reverse proxy.
- **Same-origin POST protection.** Both POST endpoints reject a request whose `Origin` header names a different host than `Host` (`403`), so a rogue browser tab cannot drive your server. Requests without `Origin` (curl, scripts, the TUI) pass.
- **Protected system units.** `ssh*`, `tailscale*`, `g7-monitor`, `dbus` and `logind` always return `403`, together with anything listed in `monitored_only_services` — you cannot lock yourself out of the box.
- **Strict service allowlist.** Actions and `/api/logs` only accept units from `managed_services` / `monitored_only_services` / `g7-monitor`; everything else is `400`. Unit names are normalised (`SMBd` → `smbd`).
- **Static path traversal guard.** The dashboard host rejects `..` and non-regular files and falls back to `index.html` for client routes.
- **Recommended exposure.** Prefer `tailscale serve`, an SSH tunnel, or a TLS reverse proxy over `0.0.0.0`. If you must bind a LAN address, do both:

```sh
G7_BIND=0.0.0.0:8080
G7_API_TOKEN="$(head -c 32 /dev/urandom | base64)"   # in an EnvironmentFile
sudo ufw allow from 192.168.1.0/24 to any port 8080 proto tcp
```

```sh
# tailnet only: bind this machine's tailnet address (`tailscale ip -4`)
G7_BIND=100.64.0.10:8080
```

## Development & testing

```text
g7-monitor/
├── crates/g7-monitor/   telemetry sampler + Axum HTTP API + static dashboard host
│   └── src/             api · config · db · detect · ioinfo · pricing · settings · state · sysfs · alerts
├── crates/g7-tui/       ratatui terminal dashboard (talks to the same API)
├── web/                 OpenUI React SPA (React 19 + OpenUI + Vite + TypeScript)
├── scripts/g7-stats     curl-based CLI snapshot
└── deploy/              systemd unit and config examples
```

```sh
cargo fmt --all
cargo test --release --workspace     # unit + render tests for both crates
cargo build --release --workspace

cd web && npx tsc -b && npm run build
```

The history schema is additive and idempotent: missing columns and indexes are created on start, samples older than 7 days are pruned every minute, and rows written before `net_rx_mbps` / `net_tx_mbps` existed keep `NULL` so clients render gaps rather than zeros.

```sql
samples(ts, cpu_pct, ram_pct, cpu_temp, gpu_temp, psys_w, wall_w, net_rx_mbps, net_tx_mbps)
energy_daily(day, kwh)
settings(key, value)
```

## Contributing

1. Open an issue for anything larger than a typo.
2. Fork, branch from `main`, keep changes focused.
3. `cargo fmt --all`, `cargo test --release --workspace`, `cd web && npx tsc -b && npm run build`.
4. Describe **what you measured** (host, distro, whether `psys` exists) — telemetry regressions are usually environment-specific.
5. Never commit hostnames, IP addresses, disk serials or tokens; the examples use `homelab-nas`, `100.64.0.10` and `192.168.1.50`.

The repository is LF-normalised through `.gitattributes` (`* text=auto eol=lf`, with `*.cmd` / `*.bat` kept CRLF).

## License

MIT — see [LICENSE](LICENSE).
