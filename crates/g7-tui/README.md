# g7-tui

English interactive terminal dashboard for the g7-monitor API, built with ratatui and crossterm.

```sh
g7-tui                         # four-tab interactive dashboard
g7-tui --once                  # one-shot text report
g7-tui --logs smbd --lines 80  # service journal tail
g7-tui --csv                   # print the CSV export URL
g7-tui --url http://host:8080 --interval 2 --token TOKEN
```

Tabs: **Overview** (power, alerts, live throughput, power/temperature/network sparklines),
**Hardware** (dynamic CPU/GPU, RAM, thermals, battery, SMART, HDD spin-down),
**Processes & Services** (live filter, sorting, dynamic service permissions, and a scrollable log popup),
and **Energy & Billing** (daily bars, EVN six-tier costs, platform-base and extra-load controls).

Use `?` for the complete key map. Both `G7_MONITOR_URL` and `G7_API_TOKEN` are supported; `--url` and
`--token` override them. Raw mode, alternate-screen mode, and mouse capture are restored on quit, error,
Ctrl+C, and panic.
