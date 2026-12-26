# g7-monitor

Portable host telemetry for a small Linux home server, written in Rust.

It samples wall power (Intel RAPL), CPU/DRAM load, temperatures, GPU state,
battery health, disk SMART data, network throughput and disk I/O, stores a
7-day history in SQLite, rolls it up into daily kWh, prices it with a
configurable tariff, raises threshold alerts, and serves everything over a
small JSON API with a web dashboard and a terminal UI on top.

The project started as a monitor for one specific laptop-turned-NAS. Nothing in
the source is tied to that machine any more: hosts, IP addresses, disks, mount
points and service names are detected or configured.

```
crates/g7-monitor   telemetry sampler + axum HTTP API + static dashboard host
crates/g7-tui       ratatui terminal dashboard (talks to the same API)
web                 OpenUI React SPA (React 19 + OpenUI + Vite + TypeScript)
scripts/g7-stats    curl-based CLI snapshot
deploy              systemd unit and config examples
```

## Features

- **Power.** Reads the Intel RAPL `psys` domain when the firmware exposes it,
  otherwise models wall power from `cpu + dram + platform_base_w` scaled by an
  adapter efficiency factor. Shows total W, kWh today / this month / projected,
  and the cost of that energy.
- **Energy pricing.** Vietnamese EVN 6-tier residential tariff (progressive or
  single marginal tier) or a fixed rate, all editable at runtime and stored in
  SQLite. Every response carries a human-readable `rate_desc`.
- **Thermals.** Package and per-core CPU temps, PCH, WiFi, ambient (acpitz),
  fan RPM, GPU temp / utilization / P-state / VRAM.
- **Disks without waking them.** SMART is read with `smartctl -n standby`; a
  parked drive is detected from the exit status bit and the last known values
  are served from a cache, so a sleeping HDD is never spun up by the monitor.
  Includes usage %, power-on hours, reallocated sectors and a manual "park the
  HDD now" action.
- **Network and I/O.** Per-interface rx/tx rates from `/proc/net/dev`, disk
  read/write rates from `/proc/diskstats`, Tailscale and LAN addresses.
- **Alerts.** A pure-function rule engine (CPU/GPU temperature, disk usage,
  battery health, service down) exposed as `alerts[]` plus `alerts_summary`.
- **Control.** Start / stop / restart allowlisted systemd units, reboot and
  power off. SSH, Tailscale and the monitor itself are always protected; any
  attempt to touch them returns `403`.
- **History.** 30 s samples kept for 7 days, bucketed automatically
  (60 s ≤ 1 h, 300 s ≤ 6 h, 600 s ≤ 24 h, 3600 s beyond), plus a daily kWh
  rollup and a CSV export.
- **Three front ends, one API.** A four-tab OpenUI React SPA served by the
  monitor itself, a four-tab `ratatui` TUI for SSH sessions (mouse, `?` help,
  `/` filter, `l` logs, `b`/`B` platform base), and `g7-stats`, a curl-based
  CLI for scripts and cron. See [Front ends](#front-ends).

## Front ends

### Web UI (`web/dist`, served by the monitor)

A React 19 single-page app built on `@openuidev/react-ui` (Tabs, Cards, Badges,
Tables, Dialog, Toast) with `lucide-react` icons. Same origin as the API, so
there is no CORS setup; hash-free client routing falls back to `index.html`.
Four tabs:

| Tab | Contents |
| --- | --- |
| Overview | wall power, CPU/RAM, kWh today / month / projected, live power, temperature and network charts, alert banners, pause/resume polling |
| Hardware & Storage | CPU model and per-core load (from `/api/stats`), thermals, GPU, battery health, network rx/tx, disk I/O, per-disk SMART with non-waking refresh and HDD park |
| Processes & Services | top processes by CPU, service table with live state, start/stop/restart for manageable units, journal tail popup, two-step confirmation for reboot/poweroff |
| Energy & Billing | daily kWh bars, EVN six-tier and fixed-rate tariff calculator, adapter efficiency and `platform_base_w` editing, CSV export |

Keyboard: `1`-`4` switch tabs, `p` pauses polling, `r` refreshes immediately.
Long or destructive actions go through an explicit confirmation dialog, and a
missing `G7_API_TOKEN` on a token-gated endpoint is surfaced as a toast instead
of silently failing.

### Terminal UI (`g7-tui`)

`ratatui` + `crossterm`, drawn entirely from `/api/stats`, so it never contains
host-specific values. Four tabs with the same data as the web UI:

| Key | Action |
| --- | --- |
| `Tab` / `Shift+Tab`, `1`-`4` | cycle / jump between tabs |
| `?` | full key map help overlay |
| `/` | filter the process and service tables (live, incremental) |
| `l` | open the journal log popup for the selected unit (`j`/`k` scroll, `Esc` closes) |
| `b` / `B` | decrease / increase `platform_base_w` (PUT `/api/settings`) |
| `s`, `x`, `r` | start, stop / restart the selected unit |
| `h` | HDD spin-down (two-step confirm) |
| `p`, `q` | pause polling, quit |

Mouse capture is on: clicking a tab title switches to it and the wheel scrolls
the focused table. Raw mode, the alternate screen and mouse capture are
restored on quit, error, `Ctrl+C` and panic. `g7-tui --once` prints a one-shot
text report (useful over a slow link or from cron) and `--logs UNIT --lines N`
tails a service journal without opening the UI.

### `g7-stats` CLI

`scripts/g7-stats` is a dependency-free `curl` + `jq` snapshot for scripts,
`systemd` timers and status bars: plain text by default, `--csv` for the energy
export, `--json` for the raw payload. It honours `G7_MONITOR_URL` and, when
`G7_API_TOKEN` is exported, sends the bearer header automatically.

## Build

Requirements: Rust 1.75+ (edition 2021), Node 20+ for the dashboard, and on the
target host: `smartctl` (smartmontools), `nvidia-smi` (optional), `hdparm`
(optional) and `systemctl`.

```sh
cargo build --release --workspace   # crates/g7-monitor + crates/g7-tui (+ g7-stats)
cargo test --release --workspace    # 81 tests, no root and no hardware needed

cd web && npm ci && npm run build   # static SPA bundle in web/dist
npx tsc -b                          # type-check only (part of npm run build)
```

`cargo build --release --workspace` and `cargo test --release --workspace` are
the canonical commands; both must finish with zero warnings.

## Install

```sh
sudo install -Dm0755 target/release/g7-monitor /usr/local/bin/g7-monitor
sudo install -Dm0755 target/release/g7-tui     /usr/local/bin/g7-tui
sudo install -Dm0755 scripts/g7-stats          /usr/local/bin/g7-stats

sudo mkdir -p /var/lib/g7-monitor /usr/local/share/g7-monitor /etc/g7-monitor
sudo cp -r web/dist /usr/local/share/g7-monitor/web

sudo install -Dm0644 deploy/config.example.toml /etc/g7-monitor/config.toml
sudo install -Dm0644 deploy/g7-monitor.service.example /etc/systemd/system/g7-monitor.service

sudo systemctl daemon-reload
sudo systemctl enable --now g7-monitor
```

The service runs as root because it reads RAPL counters under
`/sys/class/powercap`, reads raw disk SMART data, and restarts systemd units.
If you prefer an unprivileged user, grant it read access to those paths and
strip the `User=` line.

## Configuration

Every setting has three sources, later ones win: built-in default →
`/etc/g7-monitor/config.toml` (or `$G7_CONFIG`) → `G7_*` environment variable.

| Key | Env | Default | Meaning |
| --- | --- | --- | --- |
| `bind` | `G7_BIND` | `127.0.0.1:8080` | HTTP listen address (loopback by default) |
| `db_path` | `G7_DB_PATH` | `/var/lib/g7-monitor/metrics.db` | SQLite database |
| `web_dir` | `G7_WEB_DIR` | `/usr/local/share/g7-monitor/web` | compiled dashboard |
| `nas_mount` | `G7_NAS_MOUNT` | `/srv/nas/share` | share on the spinning disk |
| `hdd_device` | `G7_HDD_DEVICE` | auto | block device of the spinning disk |
| `ssd_device` | `G7_SSD_DEVICE` | auto | block device of the system SSD |
| `managed_services` | `G7_MANAGED_SERVICES` | `smbd,hd-idle,cockpit.socket,gnome-remote-desktop.service` | units the API may control |
| `monitored_only_services` | `G7_MONITORED_ONLY_SERVICES` | `ssh.socket,tailscaled` | observed but never controlled |
| `host_label` | `G7_HOST_LABEL` | kernel hostname | name in the dashboard header |
| `api_token` | `G7_API_TOKEN` | unset | shared secret for `/api/action`, `POST /api/settings`, `/api/logs` |

Disks are auto-detected by following `nas_mount` to its backing device and by
reading the `rotational` flag for the rest; see `crates/g7-monitor/src/detect.rs`.
Tariff and adapter settings live in the `settings` table and are edited from the
dashboard or `POST /api/settings` (`platform_base_w` is part of that payload).

### Exposure and authentication

`G7_BIND` decides who can reach the API. The default, `127.0.0.1:8080`, is only
reachable from the machine itself, so use an SSH tunnel, a TLS reverse proxy or
`tailscale serve`. To expose it:

```sh
# tailnet only: bind this machine's tailnet address (`tailscale ip -4`)
G7_BIND=100.101.102.103:8080

# LAN / all interfaces: firewall it and add a token
G7_BIND=0.0.0.0:8080
G7_API_TOKEN="$(head -c 32 /dev/urandom | base64)"   # set in the systemd unit
sudo ufw allow from 192.168.1.0/24 to any port 8080 proto tcp && sudo ufw enable
```

With `G7_API_TOKEN` set (non-empty), `POST /api/action`, `POST /api/settings`
and `GET /api/logs` require `Authorization: Bearer <token>` or
`X-API-Token: <token>` and answer `401` otherwise. When it is unset, those
endpoints stay open to whoever can connect, which is fine on loopback or a
trusted tailnet.

Independently of the token, both POST endpoints reject a request whose `Origin`
header names a different host than the `Host` header (`403`); that stops a
browser tab on some other site from driving your server. Requests without an
`Origin` header (curl, scripts, the TUI) always pass. `GET /api/stats`,
`/api/history`, `/api/processes` and `/api/export.csv` stay unauthenticated
read-only endpoints. `g7-stats` sends the token automatically when
`G7_API_TOKEN` is exported.

## API

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/stats` | full live snapshot (power, thermals, disks, net, io, alerts, settings) |
| GET | `/api/history?hours=N` | bucketed series + daily kWh/cost |
| GET | `/api/processes` | top 15 processes by CPU |
| GET | `/api/logs?service=UNIT&lines=N` | journal tail of an allowlisted unit (1-200 lines); token-gated |
| GET | `/api/export.csv` | daily kWh and cost history as CSV (`date,kwh,cost_vnd,pricing_mode`) |
| GET | `/api/settings` | current tariff / adapter settings + cost estimate |
| POST | `/api/settings` | patch pricing mode, fixed rate, EVN tier, adapter factor, `platform_base_w`; token-gated |
| POST | `/api/action` | `{"action": "...", "target": "...", "force": false}`; token-gated |
| GET | `/` | dashboard (falls back to `index.html` for client routes) |

Actions: `hdd_spindown`, `refresh_smart`, `service_start`, `service_stop`,
`service_restart`, `reboot`, `poweroff`. Responses are always JSON; protected
units return `403`, unknown units `400`, a missing or wrong token `401`.

`refresh_smart` never spins up a sleeping disk: it probes with
`smartctl -n standby`, and when the drive answers `STANDBY` it keeps the cached
SMART values and returns
`"HDD is in STANDBY - skipped SMART probe to avoid waking drive (cached SMART retained)"`.
Pass `{"action":"refresh_smart","force":true}` to deliberately wake the drive.

### `/api/stats` host metadata

Everything a client would otherwise hardcode comes from the server:

| Field | Meaning |
| --- | --- |
| `cpu.model` | CPU model parsed from `/proc/cpuinfo` (`"Unknown CPU"` as fallback) |
| `services[].manageable` | unit is in the backend `managed_services` allowlist |
| `services[].protected` | unit is protected (SSH, Tailscale, g7-monitor, monitored-only) and can never be acted on |
| `services[].active`, `.state`, `.label`, `.unit` | live unit state |
| `meta.retention_days` | history retention in days (7) |
| `meta.sample_interval_sec` | history sample interval in seconds (30) |
| `meta.history_keep_secs`, `meta.max_log_lines` | raw retention / log limits |
| `meta.bind`, `meta.auth_required` | effective listen address, and whether a token is demanded |
| `meta.managed_services`, `meta.monitored_only_services`, `meta.protected_units` | effective allowlists |
| `meta.platform_base_w` | modelled platform overhead in watts |
| `host`, `addr`, `ts`, `today_vn`, `uptime_sec`, `energy`, `settings`, `alerts`, `alerts_summary` | host and telemetry context |

Example:

```sh
curl -s localhost:8080/api/stats | jq '.cpu.model, .meta, .power.wall_w, .alerts'
curl -s "localhost:8080/api/logs?service=smbd&lines=20"
curl -s localhost:8080/api/export.csv > energy.csv
curl -sX POST -H 'Content-Type: application/json' \
     -d '{"action":"hdd_spindown"}' localhost:8080/api/action
curl -sX POST -H 'Content-Type: application/json' \
     -d '{"platform_base_w":8.5}' localhost:8080/api/settings
# with G7_API_TOKEN set, add the bearer header:
curl -s -H "Authorization: Bearer $G7_API_TOKEN" \
     "localhost:8080/api/logs?service=smbd&lines=20"
g7-stats --csv > energy.csv
g7-tui --once
```

## Database

```sql
samples(ts, cpu_pct, ram_pct, cpu_temp, gpu_temp, psys_w, wall_w, net_rx_mbps, net_tx_mbps)
energy_daily(day, kwh)
settings(key, value)
```

Migration is idempotent and additive: missing columns and indexes are created on
start, so an older database keeps working and no data is dropped. Samples older
than 7 days are pruned every minute. Rows written before `net_rx_mbps` /
`net_tx_mbps` existed keep them `NULL`, and clients render those points as gaps
rather than zeros.

## Safety notes

- SMART polling always passes `-n standby`, so the spinning disk is only
  touched when it is already awake - including the dashboard's "Refresh SMART"
  button, which needs an explicit `"force": true` to wake a parked drive.
- The action allowlist is enforced server-side; `ssh`, `tailscaled`,
  `g7-monitor` and any unit listed in `monitored_only_services` always return
  `403`, which prevents locking yourself out of the box.
- The server binds `127.0.0.1:8080` by default. Exposing it is an explicit
  choice: set `G7_BIND` to a Tailscale/LAN address, add `G7_API_TOKEN`, and
  firewall the port (see "Exposure and authentication" above). Read-only
  endpoints stay open; `/api/action`, `POST /api/settings` and `/api/logs` are
  the gated ones.
- Cross-origin browser POSTs are refused with `403` unless the `Origin` host
  matches the request `Host`.
- The repository is LF-normalised through `.gitattributes`; `*.cmd` / `*.bat`
  keep CRLF.

## License

MIT — see [LICENSE](LICENSE).
