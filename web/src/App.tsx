import { useCallback, useEffect, useRef, useState } from "react";
import {
  Button,
  Callout,
  Input,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Tag,
} from "@openuidev/react-ui";
import { Activity, Cpu, Gauge, KeyRound, RefreshCw, Zap } from "lucide-react";
import { ApiError, fmtClock, getStats, readToken, runAction, writeToken, type Stats } from "./api";
import { isTypingTarget } from "./widgets";
import Overview from "./Overview";
import Hardware from "./Hardware";
import Processes from "./Processes";
import Energy from "./Energy";

export type TabKey = "overview" | "hardware" | "processes" | "energy";

export type Notify = (kind: "success" | "danger" | "info" | "warning", text: string) => void;

export type ActionRunner = (action: string, target?: string, extra?: Record<string, unknown>) => Promise<string | null>;

export default function App() {
  const [stats, setStats] = useState<Stats | null>(null);
  const [error, setError] = useState<{ status: number; message: string } | null>(null);
  const [authRequired, setAuthRequired] = useState(false);
  const [tokenDraft, setTokenDraft] = useState("");
  const [tokenActive, setTokenActive] = useState(() => readToken().length > 0);
  const [paused, setPaused] = useState(false);
  const [rateMs, setRateMs] = useState(5000);
  const [tab, setTab] = useState<TabKey>("overview");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ kind: "success" | "danger" | "info" | "warning"; text: string } | null>(null);
  const inflight = useRef(false);

  const notify = useCallback<Notify>((kind, text) => {
    setNotice({ kind, text });
    window.setTimeout(() => setNotice((n) => (n && n.text === text ? null : n)), 6000);
  }, []);

  const refresh = useCallback(async () => {
    if (inflight.current) return;
    inflight.current = true;
    try {
      const s = await getStats();
      setStats(s);
      setError(null);
      if (s.meta?.auth_required) setAuthRequired(true);
    } catch (e) {
      const status = e instanceof ApiError ? e.status : 0;
      setError({ status, message: e instanceof Error ? e.message : String(e) });
      if (status === 401) setAuthRequired(true);
    } finally {
      inflight.current = false;
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    if (paused) return;
    const id = window.setInterval(() => void refresh(), rateMs);
    return () => window.clearInterval(id);
  }, [paused, rateMs, refresh]);

  // Global keyboard shortcuts: 1-4 switch tabs, p pause/resume, r refresh.
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.metaKey || ev.ctrlKey || ev.altKey) return;
      if (document.body.dataset.modalOpen === "1") return;
      if (document.querySelector('[role="dialog"]')) return;
      if (isTypingTarget(ev.target)) return;
      const key = ev.key.toLowerCase();
      if (key === "1") setTab("overview");
      else if (key === "2") setTab("hardware");
      else if (key === "3") setTab("processes");
      else if (key === "4") setTab("energy");
      else if (key === "p") setPaused((v) => !v);
      else if (key === "r") void refresh();
      else return;
      ev.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [refresh]);

  const onAction = useCallback<ActionRunner>(
    async (action, target, extra) => {
      setBusy(true);
      try {
        const res = await runAction(action, target, extra);
        if (!res.ok) {
          const msg = res.error ?? "The backend rejected the request.";
          notify("danger", msg);
          return msg;
        }
        notify("success", res.message ?? `${action} completed.`);
        void refresh();
        return null;
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        notify("danger", msg);
        return msg;
      } finally {
        setBusy(false);
      }
    },
    [notify, refresh],
  );

  const saveToken = () => {
    const token = tokenDraft.trim();
    writeToken(token);
    setTokenActive(token.length > 0);
    setTokenDraft("");
    notify("info", token ? "API token stored for this browser session." : "API token cleared.");
    void refresh();
  };

  const online = error == null && stats != null;
  const alerts = stats?.alerts ?? [];
  const meta = stats?.meta;
  const lan = stats?.addrs?.lan_ip ?? stats?.net?.lan_ip ?? stats?.addr;
  const tailscale = stats?.addrs?.tailscale_ip ?? stats?.net?.tailscale_ip;

  return (
    <div className="shell">
      <header className="topbar">
        <div className="brand">
          <img src="./logo.png" alt="g7-monitor" className="brand-logo" />
          <div>
            <h1>{stats?.host ?? "Home Lab Monitor"}</h1>
            <p>g7-monitor · power, thermal &amp; service telemetry</p>
          </div>
        </div>
        <div className="topbar-tools">
          <Tag variant={online ? "success" : "danger"} size="sm" text={online ? "Backend online" : "Disconnected"} />
          <Tag variant={paused ? "warning" : "info"} size="sm" text={paused ? "Polling paused" : `Polling ${rateMs / 1000}s`} />
          {stats?.wall_w != null ? <Tag variant="neutral" size="sm" text={`${stats.wall_w.toFixed(1)} W wall`} /> : null}
          {authRequired ? <Tag variant="warning" size="sm" text="API token mode" /> : null}
        </div>
      </header>

      {error ? (
        <div className="stack-tight banners">
          <Callout
            variant="danger"
            title={
              error.status === 401
                ? "API token required (HTTP 401)"
                : error.status === 0
                  ? "Connection lost"
                  : `Backend error (HTTP ${error.status})`
            }
            description={
              <>
                {error.message} — retrying every {rateMs / 1000}s while the g7-monitor service restarts.
                {stats ? ` Last good sample ${fmtClock(stats.ts)}.` : ""}
              </>
            }
          />
        </div>
      ) : null}

      {authRequired ? (
        <div className="stack-tight banners">
          <div className="card-body token-card">
            <div className="row-tight">
              <KeyRound size={16} />
              <strong>API token</strong>
              <span className="small muted">
                This server requires authentication. The token is kept in <span className="mono">sessionStorage</span> only
                and sent as <span className="mono">X-API-Token</span>.
              </span>
            </div>
            <div className="row">
              <Input
                type="password"
                placeholder="Paste API token"
                value={tokenDraft}
                onChange={(e) => setTokenDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") saveToken();
                }}
                aria-label="API token"
              />
              <Button size="small" variant="primary" onClick={saveToken}>
                Save token
              </Button>
              {tokenActive ? (
                <Button
                  size="small"
                  variant="secondary"
                  onClick={() => {
                    writeToken("");
                    setTokenActive(false);
                    notify("info", "API token cleared.");
                  }}
                >
                  Clear
                </Button>
              ) : null}
              <Tag variant={tokenActive ? "success" : "warning"} size="sm" text={tokenActive ? "Token in use" : "No token"} />
            </div>
          </div>
        </div>
      ) : null}

      {alerts.length > 0 ? (
        <div className="stack-tight banners">
          {alerts.map((al) => (
            <Callout
              key={al.id}
              variant={al.severity === "critical" ? "danger" : al.severity === "warning" ? "warning" : "info"}
              title={al.title}
              description={al.detail}
            />
          ))}
        </div>
      ) : null}

      <Tabs value={tab} onValueChange={(v: string) => setTab(v as TabKey)}>
        <TabsList variant="title">
          <TabsTrigger value="overview" icon={<Gauge size={16} />} text="Overview" />
          <TabsTrigger value="hardware" icon={<Cpu size={16} />} text="Hardware & Storage" />
          <TabsTrigger value="processes" icon={<Activity size={16} />} text="Processes & Services" />
          <TabsTrigger value="energy" icon={<Zap size={16} />} text="Energy & Billing" />
        </TabsList>

        <TabsContent value="overview">
          <Overview
            stats={stats}
            error={error}
            alerts={alerts}
            paused={paused}
            setPaused={setPaused}
            rateMs={rateMs}
            setRateMs={setRateMs}
            onRefresh={() => void refresh()}
            lan={lan}
            tailscale={tailscale}
          />
        </TabsContent>

        <TabsContent value="hardware">
          <Hardware stats={stats} onAction={onAction} busy={busy} />
        </TabsContent>

        <TabsContent value="processes">
          <Processes
            stats={stats}
            onAction={onAction}
            busy={busy}
            notify={notify}
            rateMs={rateMs}
            paused={paused}
            onRefresh={() => void refresh()}
          />
        </TabsContent>

        <TabsContent value="energy">
          <Energy stats={stats} onRefresh={() => void refresh()} notify={notify} />
        </TabsContent>
      </Tabs>

      {notice ? (
        <div className="toast" role="status">
          <Callout
            variant={notice.kind === "danger" ? "danger" : notice.kind === "warning" ? "warning" : notice.kind === "info" ? "info" : "success"}
            title={notice.text}
          />
        </div>
      ) : null}

      <footer className="footer">
        g7-monitor {meta?.version ? `v${meta.version}` : ""} · Rust/axum + SQLite · UI @openuidev/react-ui ·{" "}
        {meta?.retention_days != null ? `${meta.retention_days}-day retention` : "retention unknown"} ·{" "}
        {meta?.sample_interval_sec != null ? `${meta.sample_interval_sec}s sampling` : "interval unknown"} ·{" "}
        {meta?.max_log_lines != null ? `${meta.max_log_lines} log lines max` : ""} ·{" "}
        <RefreshCw size={11} className="footer-icon" /> shortcuts: 1–4 tabs, p pause, r refresh
      </footer>
    </div>
  );
}
