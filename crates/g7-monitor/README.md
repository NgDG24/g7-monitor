# g7-monitor (binary crate)

Telemetry sampler and HTTP API.

| Module | Responsibility |
| --- | --- |
| `config` | defaults, TOML/env resolution, service allowlists |
| `detect` | host identity, default interface, SSD/HDD device resolution |
| `sysfs` | `/proc` + `/sys` readers, `nvidia-smi`, `smartctl`, `df`, `systemctl` |
| `ioinfo` | network and disk throughput deltas |
| `pricing` | EVN 6-tier / fixed tariff maths, VAT, date helpers |
| `settings` | persisted settings (`settings` table) and their JSON shape |
| `db` | SQLite open + idempotent migration |
| `alerts` | pure threshold engine (`AlertInput` → `Alert`) |
| `state` | shared `App` state: config, DB, settings, live snapshot snapshots |
| `api` | axum handlers, static file serving, CSV export, action validation |
| `main` | collector threads and the HTTP server |

Collector threads all write into one `RwLock<serde_json::Value>` snapshot, so
`/api/stats` is a single read and never blocks on hardware access. `/api/history`
and `/api/export.csv` read SQLite directly with a separate connection guard.

Run the tests with `cargo test -p g7-monitor`; they use an in-memory database and
pure functions only, so no root, no hardware and no running service is needed.
