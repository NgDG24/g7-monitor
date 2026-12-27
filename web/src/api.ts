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

/** Webhook flavours the backend knows about (`webhook_type`). */
export type WebhookType = "discord" | "telegram" | "ntfy" | "generic";

/**
 * `settings` object of `GET /api/stats` (mirrors `Settings::to_json()`).
 *
 * The legacy `_vnd` keys stay next to their currency-neutral twins so the UI
 * keeps working against older servers; the currency fields describe what the
 * numbers actually mean.
 */
export type Settings = {
  pricing_mode: "evn" | "fixed";
  fixed_rate_vnd: number;
  fixed_rate?: number;
  evn_vat_pct: number;
  evn_mode: "progressive" | "marginal";
  evn_marginal_tier: number;
  evn_tiers_vnd: number[];
  tiers?: number[];
  adapter_factor: number;
  platform_base_w: number;
  currency_code: string;
  currency_symbol: string;
  currency_decimals: number;
  preset: string;
  alert_cpu_temp_c: number;
  alert_gpu_temp_c: number;
  alert_disk_pct: number;
  alert_cooldown_mins: number;
  webhook_enabled: boolean;
  webhook_type: WebhookType;
  webhook_configured: boolean;
  /** Secret-free rendering of the stored URL, e.g. `https://ntfy.sh/••••`. */
  webhook_url_masked: string;
  telegram_chat_id: string;
};

/**
 * Body of `POST /api/settings`. Every field is optional and omitted values keep
 * the stored setting, which is how the masked webhook URL stays untouched.
 */
export type SettingsPatch = {
  pricing_mode?: "evn" | "fixed";
  fixed_rate?: number;
  evn_vat_pct?: number;
  evn_mode?: "progressive" | "marginal";
  evn_marginal_tier?: number;
  tiers?: number[];
  adapter_factor?: number;
  platform_base_w?: number;
  currency_code?: string;
  currency_symbol?: string;
  currency_decimals?: number;
  preset?: string;
  alert_cpu_temp_c?: number;
  alert_gpu_temp_c?: number;
  alert_disk_pct?: number;
  alert_cooldown_mins?: number;
  webhook_enabled?: boolean;
  webhook_type?: WebhookType;
  /** Omit to keep the stored secret, send `""` to clear it. */
  webhook_url?: string;
  telegram_chat_id?: string;
};

/** `last_notification` of `/api/stats` and `/api/alerts/test`. */
export type LastNotification = { ts: number; ok: boolean; message: string } | null;

export type AlertTestResp = {
  ok: boolean;
  webhook_type?: WebhookType;
  masked_url?: string;
  message?: string;
  error?: string;
  last_notification?: LastNotification;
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

/**
 * `energy` section. Amounts are in the active currency unit: the newer
 * `*_cost` keys are preferred, the legacy `*_vnd` keys stay as a fallback.
 */
export type Energy = {
  today_kwh: number;
  month_kwh: number;
  proj_month_kwh: number;
  proj30_kwh: number;
  today_vnd: number;
  month_vnd: number;
  proj_month_vnd: number;
  proj30_vnd: number;
  today_cost?: number;
  month_cost?: number;
  proj_month_cost?: number;
  projected_30d_cost?: number;
  currency_code?: string;
  currency_symbol?: string;
  currency_decimals?: number;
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
  /** Per-core utilisation percentages, `Core 0 .. Core N-1`. */
  cores?: number[];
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

/** One container of the optional Docker section (`/api/stats` → `docker`). */
export type DockerContainer = {
  id: string;
  name: string;
  image: string;
  state: string;
  status: string;
  cpu_pct?: number | null;
  mem_mb?: number | null;
  mem_limit_mb?: number | null;
};

/** `docker` section: `available: false` and empty on hosts without a socket. */
export type DockerInfo = {
  available: boolean;
  /** Human reason the section is empty (`reason`, or `error` on daemon failures). */
  reason?: string;
  error?: string;
  count?: number;
  running?: number;
  /** Optional: a cold or unreachable daemon omits these, so never deref blindly. */
  cpu_pct?: number | null;
  mem_mb?: number | null;
  containers?: DockerContainer[];
};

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
  docker?: DockerInfo | null;
  currency_code?: string;
  currency_symbol?: string;
  currency_decimals?: number;
  today_cost?: number;
  month_cost?: number;
  projected_30d_cost?: number;
  webhook_enabled?: boolean;
  webhook_type?: WebhookType;
  webhook_configured?: boolean;
  last_notification?: LastNotification;
  notifications_active?: number;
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

/**
 * Daily energy history row. `vnd` is the cost in the *active* currency unit
 * (legacy key name kept by the backend).
 */
export type DailyRow = {
  day: string;
  kwh: number;
  /** Legacy key: the cost rounded to a whole unit, useless below 1.00 (USD/EUR). */
  vnd: number;
  /** Decimal-preserving cost in the active currency - preferred when present. */
  cost?: number | null;
  currency?: string;
  pricing_mode?: string;
};

/** Cost of one daily history row, preferring the unrounded `cost` field. */
export const dailyCost = (row: DailyRow): number => row.cost ?? row.vnd ?? 0;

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

export const saveSettings = (patch: SettingsPatch): Promise<SettingsResp> =>
  postJson<SettingsResp>("/api/settings", patch);

/** `POST /api/alerts/test` - one test notification through the stored webhook. */
export const testAlert = (): Promise<AlertTestResp> => postJson<AlertTestResp>("/api/alerts/test", {});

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

// ---- electricity price model (mirrors `calc_vnd()` in the Rust backend) ----

/** Default 6-tier retail tariff in the backend's currency unit. */
export const DEFAULT_TIERS = [1984, 2050, 2380, 2998, 3350, 3460];
export const TIER_LABELS = ["1–50", "51–100", "101–200", "201–300", "301–400", "401+"];

// ------------------------------------------------------------- currencies

/** Currency of the active tariff (`settings.currency_*`). */
export type Currency = { code: string; symbol: string; decimals: number };

type CurrencySource = {
  currency_code?: string | null;
  currency_symbol?: string | null;
  currency_decimals?: number | null;
};

/** Used until the backend reports a currency (plain numbers, two decimals). */
export const FALLBACK_CURRENCY: Currency = { code: "", symbol: "", decimals: 2 };

/** Pick the currency from any object carrying the three `currency_*` keys. */
export function currencyOf(source: CurrencySource | null | undefined): Currency {
  if (!source) return FALLBACK_CURRENCY;
  const code = (source.currency_code ?? "").trim();
  const symbol = (source.currency_symbol ?? "").trim();
  const decimals = source.currency_decimals;
  if (!code && !symbol) return FALLBACK_CURRENCY;
  const digits = decimals == null || !isFinite(decimals) ? 2 : Math.min(4, Math.max(0, Math.round(decimals)));
  return { code, symbol: symbol || code, decimals: digits };
}

/**
 * Currency-aware money formatter.
 *
 * Alphabetic symbols are currency codes and read best as a suffix
 * (`22,436 VND`), single-character symbols are prefixes (`$1.45`, `€2.10`).
 */
export function formatCost(amount: number | null | undefined, currency_symbol: string, currency_decimals: number): string {
  if (amount == null || !isFinite(amount)) return "—";
  const digits = currency_decimals == null || !isFinite(currency_decimals)
    ? 2
    : Math.min(4, Math.max(0, Math.round(currency_decimals)));
  const text = Math.abs(amount).toLocaleString("en-US", {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });
  const sign = amount < 0 ? "-" : "";
  const unit = (currency_symbol ?? "").trim();
  if (!unit) return `${sign}${text}`;
  return /^[A-Za-z]{2,}$/.test(unit) ? `${sign}${text} ${unit}` : `${sign}${unit}${text}`;
}

/** `formatCost` bound to a currency bundle. */
export const money = (amount: number | null | undefined, currency: Currency): string =>
  formatCost(amount, currency.symbol, currency.decimals);

/** Unrounded amount formatted with the currency's own precision. */
export const moneyExact = (amount: number | null | undefined, currency: Currency): string =>
  formatCost(amount, currency.symbol, Math.max(currency.decimals, 2));

type PresetBundle = {
  currency_code: string;
  currency_symbol: string;
  currency_decimals: number;
  pricing_mode: "evn" | "fixed";
  fixed_rate: number;
  evn_vat_pct: number;
  /** `undefined` keeps the tier list the operator already tuned. */
  tiers?: number[];
};

/** Named tariff + currency bundles offered by the backend preset selector. */
export type CurrencyPreset = { id: string; label: string; note: string; bundle: PresetBundle | null };

/** Mirrors `preset_definition()` in the Rust backend. */
export const CURRENCY_PRESETS: CurrencyPreset[] = [
  {
    id: "evn_vn",
    label: "Vietnam EVN 6-Tier",
    note: "6-tier progressive retail tariff + 8% VAT",
    bundle: {
      currency_code: "VND",
      currency_symbol: "VND",
      currency_decimals: 0,
      pricing_mode: "evn",
      fixed_rate: 3500,
      evn_vat_pct: 8,
      tiers: DEFAULT_TIERS,
    },
  },
  {
    id: "fixed_vn",
    label: "Vietnam Rental (Fixed)",
    note: "Flat per-kWh rate without VAT",
    bundle: {
      currency_code: "VND",
      currency_symbol: "VND",
      currency_decimals: 0,
      pricing_mode: "fixed",
      fixed_rate: 3500,
      evn_vat_pct: 0,
    },
  },
  {
    id: "us_avg",
    label: "US Average ($0.17)",
    note: "Flat $0.17 /kWh, no VAT",
    bundle: {
      currency_code: "USD",
      currency_symbol: "$",
      currency_decimals: 2,
      pricing_mode: "fixed",
      fixed_rate: 0.17,
      evn_vat_pct: 0,
    },
  },
  {
    id: "eu_avg",
    label: "EU Average (€0.30)",
    note: "Flat €0.30 /kWh, no VAT",
    bundle: {
      currency_code: "EUR",
      currency_symbol: "€",
      currency_decimals: 2,
      pricing_mode: "fixed",
      fixed_rate: 0.3,
      evn_vat_pct: 0,
    },
  },
  {
    id: "uk_cap",
    label: "UK Cap (£0.26)",
    note: "Flat £0.26 /kWh, no VAT",
    bundle: {
      currency_code: "GBP",
      currency_symbol: "£",
      currency_decimals: 2,
      pricing_mode: "fixed",
      fixed_rate: 0.26,
      evn_vat_pct: 0,
    },
  },
  { id: "custom", label: "Custom", note: "Keep the numbers you already tuned", bundle: null },
];

export const presetById = (id: string): CurrencyPreset | undefined =>
  CURRENCY_PRESETS.find((p) => p.id === id);

// ---- active-currency cost maths -------------------------------------------

/**
 * Cost of `kwh` under the draft tariff, in the configured currency unit.
 * Mirrors `calc_vnd()`; the field names are legacy, the values are generic.
 */
export function calcCost(s: Settings, kwh: number): number {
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
