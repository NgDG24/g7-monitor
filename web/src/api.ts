// Typed client for the g7-monitor Rust backend (/api/*) + VN electricity maths.
// Every fetch wrapper tolerates non-JSON bodies (HTML error pages, plain text,
// empty 204s) and never lets JSON.parse blow up the UI.

// ---------------------------------------------------------------- primitives

export class ApiError extends Error {
  readonly status: number;
  readonly body: string;

  constructor(status: number, message: string, body = "") {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.body = body;
  }
}

const TOKEN_KEY = "g7-monitor.api-token";

export function readToken(): string {
  try {
    return window.sessionStorage.getItem(TOKEN_KEY) ?? "";
  } catch {
    return "";
  }
}

export function writeToken(token: string): void {
  try {
    if (token) window.sessionStorage.setItem(TOKEN_KEY, token);
    else window.sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    /* private mode / storage disabled: ignore */
  }
}

type ErrorBody = { error?: unknown; message?: unknown; detail?: unknown; msg?: unknown };

function pickMessage(value: unknown): string {
  if (typeof value === "string") return value;
  if (!value || typeof value !== "object") return "";
  const bag = value as ErrorBody;
  for (const key of ["error", "message", "detail", "msg"] as const) {
    const v = bag[key];
    if (typeof v === "string" && v.trim()) return v.trim();
  }
  return "";
}

/// Turn any response body into readable text without ever throwing.
async function readBody(r: Response): Promise<{ text: string; json: unknown }> {
  let text = "";
  try {
    text = await r.text();
  } catch {
    text = "";
  }
  if (!text) return { text: "", json: undefined };
  try {
    return { text, json: JSON.parse(text) as unknown };
  } catch {
    return { text, json: undefined };
  }
}

function describe(r: Response, text: string, json: unknown): string {
  const fromJson = pickMessage(json);
  if (fromJson) return fromJson;
  const plain = text.replace(/\s+/g, " ").trim();
  if (plain) {
    // An HTML error page: fall back to the status line, not a wall of markup.
    if (/^<(!doctype|html)/i.test(plain)) return r.statusText || `HTTP ${r.status}`;
    return plain.slice(0, 300);
  }
  return r.statusText || `HTTP ${r.status}`;
}

function authHeaders(json: boolean): HeadersInit {
  const h: Record<string, string> = { accept: "application/json" };
  if (json) h["content-type"] = "application/json";
  const token = readToken();
  if (token) h["x-api-token"] = token;
  return h;
}

async function request(path: string, init?: RequestInit): Promise<Response> {
  try {
    return await fetch(path, { cache: "no-store", ...init });
  } catch (e) {
    throw new ApiError(0, `Network unreachable: ${e instanceof Error ? e.message : String(e)}`);
  }
}

async function getJson<T>(path: string): Promise<T> {
  const r = await request(path, { headers: authHeaders(false) });
  const { text, json } = await readBody(r);
  if (!r.ok) throw new ApiError(r.status, describe(r, text, json), text);
  if (json === undefined) {
    throw new ApiError(r.status, `${r.statusText || "HTTP error"}: response was not JSON`, text);
  }
  return json as T;
}

async function postJson<T>(path: string, body: unknown): Promise<T> {
  const r = await request(path, { method: "POST", headers: authHeaders(true), body: JSON.stringify(body) });
  const { text, json } = await readBody(r);
  if (!r.ok) throw new ApiError(r.status, describe(r, text, json), text);
  if (json === undefined) {
    throw new ApiError(r.status, `${r.statusText || "HTTP error"}: response was not JSON`, text);
  }
  return json as T;
}

// --------------------------------------------------------------------- types

export type Settings = {
  pricing_mode: "evn" | "fixed";
  fixed_rate_vnd: number;
  evn_vat_pct: number;
  evn_mode: "progressive" | "marginal";
  evn_marginal_tier: number;
  evn_tiers_vnd: number[];
  adapter_factor: number;
  platform_base_w: number;
};

export type Meta = {
  version?: string;
  retention_days?: number;
  sample_interval_sec?: number;
  max_log_lines?: number;
  auth_required?: boolean;
  platform_base_w?: number;
  bind?: string;
  history_keep_secs?: number;
  managed_services?: string[];
  protected_units?: string[];
  monitored_only_services?: string[];
};

export type Energy = {
  today_kwh: number;
  month_kwh: number;
  proj_month_kwh: number;
  proj30_kwh: number;
  today_vnd: number;
  month_vnd: number;
  proj_month_vnd: number;
  proj30_vnd: number;
  rate_desc: string;
  avg_daily_kwh: number;
  month: string;
  days_of_data?: number;
  today_scale?: number;
  acc_start_ts?: number;
};

export type Power = {
  psys_w?: number;
  psys_raw?: number;
  psys_source?: string;
  cpu_w?: number;
  dram_w?: number;
  wall_w?: number;
  adapter_factor?: number;
  platform_base_w?: number;
  rapl_ok?: boolean;
};

export type CpuInfo = {
  model?: string | null;
  pct?: number;
  load1?: number;
  load5?: number;
  load15?: number;
  ram_pct?: number;
  ram_used_mb?: number;
  ram_total_mb?: number;
};

export type Temps = {
  cpu?: number | null;
  cpu_max?: number | null;
  pch?: number | null;
  wifi?: number | null;
  ambient?: number | null;
  fan_rpm?: number | null;
  ssd_sysfs?: number | null;
};

export type Gpu = {
  present?: boolean;
  name?: string | null;
  temp?: number | null;
  pstate?: string | null;
  util?: number | null;
  mem_used_mb?: number | null;
  mem_total_mb?: number | null;
};

export type Battery = {
  present?: boolean;
  capacity?: number | null;
  status?: string | null;
  health_pct?: number | null;
  wear_pct?: number | null;
  cycles?: number | null;
  full_wh?: number | null;
  voltage_v?: number | null;
  end_threshold?: number | null;
  current_a?: number | null;
};

export type Smart = {
  state?: string | null;
  health?: string | null;
  temp_c?: number | null;
  power_on_hours?: number | null;
  reallocated?: number | null;
  model?: string | null;
  capacity?: string | null;
  stale?: boolean;
};

export type Disk = {
  key: string;
  label: string;
  device: string;
  mount: string;
  used_gb: number;
  total_gb: number;
  pct: number;
  smart: Smart | null;
};

export type Service = {
  unit: string;
  label: string;
  state: string;
  active: boolean;
  manageable?: boolean;
  protected?: boolean;
};

export type NetIface = { name: string; rx_bytes_per_sec?: number | null; tx_bytes_per_sec?: number | null };

export type Net = {
  iface?: string;
  rx_bytes_per_sec?: number | null;
  tx_bytes_per_sec?: number | null;
  rx_total_bytes?: number | null;
  tx_total_bytes?: number | null;
  tailscale_ip?: string | null;
  lan_ip?: string | null;
  interfaces?: NetIface[];
};

export type DiskIo = {
  ssd_device?: string;
  ssd_read_bps?: number | null;
  ssd_write_bps?: number | null;
  hdd_device?: string;
  hdd_read_bps?: number | null;
  hdd_write_bps?: number | null;
};

export type Alert = { id: string; severity: "info" | "warning" | "critical" | string; title: string; detail: string };
export type AlertSummary = { warning: number; critical: number; total: number };

export type Stats = {
  ts: number;
  today_vn?: string;
  host?: string;
  addr?: string;
  uptime_sec?: number;
  addrs?: { default_iface?: string; lan_ip?: string; tailscale_ip?: string; interfaces?: NetIface[] };
  cpu?: CpuInfo;
  temps?: Temps;
  gpu?: Gpu;
  battery?: Battery;
  disks?: Disk[];
  services?: Service[];
  power?: Power;
  energy?: Energy;
  settings?: Settings;
  meta?: Meta;
  wall_w?: number | null;
  cpu_temp?: number | null;
  gpu_temp?: number | null;
  net_rx_bps?: number | null;
  net_tx_bps?: number | null;
  net?: Net | null;
  network?: Net | null;
  io?: DiskIo | null;
  disk_io?: DiskIo | null;
  alerts?: Alert[];
  alerts_summary?: AlertSummary;
};

export type HistoryPoint = {
  ts: number;
  wall_w: number | null;
  cpu_temp: number | null;
  gpu_temp: number | null;
  cpu_pct: number | null;
  net_rx_mbps?: number | null;
  net_tx_mbps?: number | null;
};

export type DailyRow = { day: string; kwh: number; vnd: number; pricing_mode?: string };

export type History = {
  hours: number;
  bucket_sec: number;
  /** Backend key is `series`; `samples` is accepted as an alias. */
  series?: HistoryPoint[];
  samples?: HistoryPoint[];
  daily?: DailyRow[];
};

export type Logs = {
  service: string;
  unit?: string;
  lines: string[];
  count: number;
  requested_lines?: number;
  exit_code?: number | null;
  ok?: boolean;
  error?: string;
  allowed?: string[];
};

export type Proc = { pid: number; name: string; cpu_pct: number; mem_mb: number; user: string };
export type ProcResp = { ts?: number; count?: number; processes: Proc[] };

export type ActionResp = {
  ok: boolean;
  action?: string;
  target?: string | null;
  message?: string;
  error?: string;
  services?: Service[];
  disks?: Disk[];
  detail?: string;
};

export type SettingsResp = { ok?: boolean; settings: Settings; energy?: Energy };

// --------------------------------------------------------------------- calls

export const getStats = (): Promise<Stats> => getJson<Stats>("/api/stats");

export const getHistory = (hours: number): Promise<History> =>
  getJson<History>(`/api/history?hours=${encodeURIComponent(String(hours))}`);

export const getProcesses = (): Promise<ProcResp> => getJson<ProcResp>("/api/processes");

export const getLogs = (service: string, lines = 80): Promise<Logs> =>
  getJson<Logs>(
    `/api/logs?service=${encodeURIComponent(service)}&lines=${Math.min(200, Math.max(1, Math.round(lines)))}`,
  );

export const saveSettings = (patch: Partial<Settings>): Promise<SettingsResp> =>
  postJson<SettingsResp>("/api/settings", patch);

export const runAction = (action: string, target?: string, extra?: Record<string, unknown>): Promise<ActionResp> =>
  postJson<ActionResp>("/api/action", { action, target: target ?? null, ...(extra ?? {}) });

/** Rows of the daily kWh + cost history, fetched with the API token attached. */
export async function downloadCsv(filename = "g7-monitor-energy.csv"): Promise<void> {
  const r = await request("/api/export.csv", { headers: authHeaders(false) });
  if (!r.ok) {
    const { text, json } = await readBody(r);
    throw new ApiError(r.status, describe(r, text, json), text);
  }
  const blob = await r.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 4000);
}

// ------------------------------------------------------- helpers / formatting

export const bpsToMbps = (bps: number | null | undefined): number | null =>
  bps == null || !isFinite(bps) ? null : (bps * 8) / 1_000_000;

export const fmtNum = (n: number | null | undefined, digits = 1): string =>
  n == null || !isFinite(n) ? "—" : n.toFixed(digits);

export const fmtInt = (n: number | null | undefined): string =>
  n == null || !isFinite(n) ? "—" : Math.round(n).toLocaleString("en-US");

export const fmtVnd = (n: number | null | undefined): string =>
  n == null || !isFinite(n) ? "—" : `${Math.round(n).toLocaleString("en-US")} VND`;

export const fmtKwh = (n: number | null | undefined, digits = 3): string =>
  n == null || !isFinite(n) ? "—" : `${n.toFixed(digits)} kWh`;

export const fmtPct = (n: number | null | undefined, digits = 1): string =>
  n == null || !isFinite(n) ? "—" : `${n.toFixed(digits)}%`;

export const fmtBps = (n: number | null | undefined): string => {
  if (n == null || !isFinite(n)) return "—";
  if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB/s`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB/s`;
  return `${n.toFixed(0)} B/s`;
};

export const fmtMbps = (n: number | null | undefined): string =>
  n == null || !isFinite(n) ? "—" : `${n < 10 ? n.toFixed(2) : n.toFixed(1)} Mbps`;

export const fmtMb = (n: number | null | undefined): string => {
  if (n == null || !isFinite(n)) return "—";
  if (n >= 1024) return `${(n / 1024).toFixed(1)} GB`;
  return `${n.toFixed(0)} MB`;
};

export function fmtUptime(sec: number | null | undefined): string {
  if (sec == null || !isFinite(sec)) return "—";
  const d = Math.floor(sec / 86400);
  const h = Math.floor((sec % 86400) / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m} min`;
}

export function fmtClock(ts: number | null | undefined): string {
  if (!ts) return "—";
  return new Date(ts * 1000).toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

export function fmtAxisTime(ts: number, hours: number): string {
  const d = new Date(ts * 1000);
  if (hours >= 168) {
    return d.toLocaleString("en-US", { month: "short", day: "2-digit", hour: "2-digit", hour12: false });
  }
  if (hours >= 24) return d.toLocaleString("en-US", { hour: "2-digit", minute: "2-digit", hour12: false });
  return d.toLocaleString("en-US", { hour: "2-digit", minute: "2-digit", hour12: false });
}

// ---- VN electricity price model (mirrors calc_vnd() in the Rust backend) ----

export const DEFAULT_TIERS = [1984, 2050, 2380, 2998, 3350, 3460];
export const TIER_LABELS = ["1–50", "51–100", "101–200", "201–300", "301–400", "401+"];

export function calcVnd(s: Settings, kwh: number): number {
  if (!(kwh > 0)) return 0;
  if (s.pricing_mode === "fixed") return kwh * (s.fixed_rate_vnd || 0);
  let vat = (s.evn_vat_pct ?? 0) / 100;
  if (!(vat >= 0 && vat <= 1)) vat = 0.08;
  const tiers = s.evn_tiers_vnd?.length ? s.evn_tiers_vnd : DEFAULT_TIERS;
  let raw = 0;
  if (s.evn_mode === "progressive") {
    const bounds = [50, 100, 200, 300, 400, Infinity];
    let rem = kwh;
    let prev = 0;
    for (let i = 0; i < 6; i++) {
      const b = bounds[i];
      const span = b === Infinity ? Infinity : b - prev;
      const take = Math.min(rem, span);
      if (take <= 0) break;
      raw += take * (tiers[i] ?? 0);
      rem -= take;
      prev = b;
      if (rem <= 0) break;
    }
  } else {
    const i = Math.min(5, Math.max(0, Math.round((s.evn_marginal_tier || 1) - 1)));
    raw = kwh * (tiers[i] ?? 0);
  }
  return raw * (1 + vat);
}
