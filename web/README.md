# g7-monitor dashboard

React 19 + OpenUI (`@openuidev/react-ui`) + TypeScript + Vite SPA for the g7-monitor API. It is served by
the monitor itself from `web_dir`, so `base` is `./` and every request goes to
the same origin (`/api/*`).

```sh
npm ci
npm run dev     # http://localhost:5173, proxies /api to 127.0.0.1:8080
npm run build   # static bundle in dist/, copy to /usr/local/share/g7-monitor/web
```

Source map:

- `src/api.ts` — typed API client, formatters and the VN tariff maths
- `src/App.tsx` — shell, OpenUI tab bar, alert banners, polling, shortcuts
- `src/widgets.tsx` — shared cards, metric tiles, sparkline/bar widgets
- `src/Overview.tsx` — power, energy and live charts
- `src/Hardware.tsx` — thermals, GPU, battery, network/I/O, disks
- `src/Processes.tsx` — process table, services, log popup, power actions
- `src/Energy.tsx` — daily kWh bars and the tariff calculator
- `src/Confirm.tsx` — two-step confirmation dialog

The UI contains no host-specific values: the hostname, addresses and device
names all come from `/api/stats`.
