import { useEffect, useMemo, useState } from "react";
import {
  AreaChart,
  Button,
  Callout,
  Card,
  CardHeader,
  IconButton,
  Tag,
} from "@openuidev/react-ui";
import {
  Activity,
  AlertTriangle,
  Clock,
  Gauge,
  Globe,
  HardDrive,
  Network,
  RefreshCw,
  Thermometer,
  Zap,
} from "lucide-react";
import {
  bpsToMbps,
  fmtAxisTime,
  fmtBps,
  fmtClock,
  fmtInt,
  fmtMb,
  fmtMbps,
  fmtNum,
  fmtUptime,
  getHistory,
  type Alert,
  type History,
  type Stats,
} from "./api";
import { Metric } from "./widgets";

type Props = {
  stats: Stats | null;
  error: { status: number; message: string } | null;
  alerts: Alert[];
  paused: boolean;
  setPaused: (v: boolean) => void;
  rateMs: number;
  setRateMs: (v: number) => void;
  onRefresh: () => void;
  lan?: string | null;
  tailscale?: string | null;
};

const RANGES = [
  { label: "1h", hours: 1 },
  { label: "6h", hours: 6 },
  { label: "24h", hours: 24 },
  { label: "7d", hours: 168 },
];

const RATES = [
  { value: "2000", label: "2s" },
  { value: "5000", label: "5s" },
  { value: "10000", label: "10s" },
];

export default function Overview({ stats, error, alerts, paused, setPaused, rateMs, setRateMs, onRefresh, lan, tailscale }: Props) {
  const [hours, setHours] = useState(24);
  const [hist, setHist] = useState<History | null>(null);
  const [histErr, setHistErr] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const load = () => {
      getHistory(hours)
        .then((h) => {
          if (!alive) return;
          setHist(h);
          setHistErr(null);
        })
        .catch((e: unknown) => {
          if (alive) setHistErr(e instanceof Error ? e.message : String(e));
        });
    };
    load();
    const id = window.setInterval(load, 60_000);
    return () => {
      alive = false;
      window.clearInterval(id);
    };
  }, [hours]);

  const cpu = stats?.cpu;
  const gpu = stats?.gpu;
  const power = stats?.power;
  const net = stats?.net ?? stats?.network ?? null;
  const io = stats?.io ?? stats?.disk_io ?? null;
  const wall = stats?.wall_w ?? power?.wall_w ?? null;
  const summary = stats?.alerts_summary;
  const warningCount = summary?.warning ?? alerts.filter((a) => a.severity === "warning").length;
  const criticalCount = summary?.critical ?? alerts.filter((a) => a.severity === "critical").length;
  const unhealthy = warningCount + criticalCount;

  const points = hist?.series ?? hist?.samples ?? [];

  const powerRows = useMemo(
    () =>
      points.map((p) => ({
        t: fmtAxisTime(p.ts, hours),
        "Wall power (W)": p.wall_w == null ? null : Number(p.wall_w.toFixed(2)),
      })),
    [points, hours],
  );

  const tempRows = useMemo(
    () =>
      points.map((p) => ({
        t: fmtAxisTime(p.ts, hours),
        "CPU (°C)": p.cpu_temp == null ? null : Number(p.cpu_temp.toFixed(1)),
        "GPU (°C)": p.gpu_temp == null ? null : Number(p.gpu_temp.toFixed(1)),
      })),
    [points, hours],
  );

  const netRows = useMemo(
    () =>
      points.map((p) => ({
        t: fmtAxisTime(p.ts, hours),
        "Rx (Mbps)": p.net_rx_mbps == null ? null : Number(p.net_rx_mbps.toFixed(3)),
        "Tx (Mbps)": p.net_tx_mbps == null ? null : Number(p.net_tx_mbps.toFixed(3)),
      })),
    [points, hours],
  );

  const rxMbps = bpsToMbps(net?.rx_bytes_per_sec ?? stats?.net_rx_bps);
  const txMbps = bpsToMbps(net?.tx_bytes_per_sec ?? stats?.net_tx_bps);

  return (
    <div className="stack">
      <Card variant="card" width="full">
        <CardHeader
          icon={<Gauge size={18} />}
          title="Live status"
          subtitle={
            stats
              ? `Last sample ${fmtClock(stats.ts)} · uptime ${fmtUptime(stats.uptime_sec)} · ${
                  stats.today_vn ? `date ${stats.today_vn}` : "date unknown"
                }`
              : "Waiting for the first sample from /api/stats"
          }
          actions={
            <IconButton
              icon={<RefreshCw size={16} className={paused ? undefined : "spin-slow"} />}
              size="small"
              variant="secondary"
              aria-label="Refresh now"
              onClick={onRefresh}
            />
          }
        />
        <div className="card-body">
          <div className="row status-row">
            <Tag variant="neutral" size="sm" icon={<Globe size={13} />} text={`LAN ${lan ?? "—"}`} />
            <Tag variant="info" size="sm" icon={<Network size={13} />} text={`Tailscale ${tailscale ?? "—"}`} />
            <Tag variant="neutral" size="sm" icon={<Clock size={13} />} text={`Up ${fmtUptime(stats?.uptime_sec)}`} />
            <Tag
              variant={criticalCount > 0 ? "danger" : unhealthy > 0 ? "warning" : "success"}
              size="sm"
              icon={unhealthy > 0 ? <AlertTriangle size={13} /> : undefined}
              text={
                unhealthy > 0
                  ? `${unhealthy} alert${unhealthy === 1 ? "" : "s"}${
                      criticalCount > 0 ? ` · ${criticalCount} critical` : ""
                    }`
                  : "All Systems Healthy"
              }
            />
          </div>
          <div className="row controls-row">
            <Button size="small" variant={paused ? "primary" : "secondary"} onClick={() => setPaused(!paused)}>
              {paused ? "Resume" : "Pause"}
            </Button>
            <div className="segmented" role="group" aria-label="Polling interval">
              {RATES.map((r) => (
                <button
                  key={r.value}
                  type="button"
                  className={rateMs === Number(r.value) ? "seg active" : "seg"}
                  onClick={() => setRateMs(Number(r.value))}
                >
                  {r.label}
                </button>
              ))}
            </div>
            <Button size="small" variant="secondary" iconLeft={<RefreshCw size={14} />} onClick={onRefresh}>
              Refresh Now
            </Button>
            {error ? <Tag variant="danger" size="sm" text={`Offline · ${error.status || "network"}`} /> : null}
            <div className="spacer" />
            <span className="hint-inline">
              Shortcuts: <kbd>1</kbd>–<kbd>4</kbd> tabs · <kbd>p</kbd> pause · <kbd>r</kbd> refresh
            </span>
          </div>
        </div>
      </Card>

      <div className="grid grid-4">
        <Metric
          label="Wall power"
          value={`${fmtNum(wall, 1)} W`}
          sub={`CPU ${fmtNum(power?.cpu_w, 1)} W · RAM ${fmtNum(power?.dram_w, 1)} W · Platform ${fmtNum(
            power?.platform_base_w,
            1,
          )} W`}
          accent="primary"
        />
        <Metric
          label="CPU"
          value={`${fmtNum(cpu?.pct, 1)}%`}
          sub={`Load ${fmtNum(cpu?.load1, 2)} / ${fmtNum(cpu?.load5, 2)} / ${fmtNum(cpu?.load15, 2)} · ${fmtNum(
            stats?.cpu_temp,
            0,
          )} °C`}
        />
        <Metric
          label="Memory"
          value={`${fmtNum(cpu?.ram_pct, 1)}%`}
          sub={`${fmtMb(cpu?.ram_used_mb)} of ${fmtMb(cpu?.ram_total_mb)} in use`}
        />
        <Metric
          label="GPU"
          value={gpu?.present ? `${fmtNum(gpu.temp, 0)} °C` : "Not present"}
          sub={
            gpu?.present
              ? `${gpu.pstate ?? "—"} · ${fmtNum(gpu.util, 0)}% util · ${fmtMb(gpu.mem_used_mb)}/${fmtMb(gpu.mem_total_mb)} VRAM`
              : "No NVIDIA GPU detected"
          }
        />
        <Metric
          label="Network Rx"
          value={fmtMbps(rxMbps)}
          sub={`${fmtBps(net?.rx_bytes_per_sec ?? stats?.net_rx_bps)} · total ${fmtMb(
            (net?.rx_total_bytes ?? 0) / (1024 * 1024),
          )}`}
        />
        <Metric
          label="Network Tx"
          value={fmtMbps(txMbps)}
          sub={`${fmtBps(net?.tx_bytes_per_sec ?? stats?.net_tx_bps)} · total ${fmtMb(
            (net?.tx_total_bytes ?? 0) / (1024 * 1024),
          )}`}
        />
        <Metric
          label="SSD I/O"
          value={fmtBps((io?.ssd_read_bps ?? 0) + (io?.ssd_write_bps ?? 0))}
          sub={`Read ${fmtBps(io?.ssd_read_bps)} · Write ${fmtBps(io?.ssd_write_bps)} · ${io?.ssd_device ?? "—"}`}
        />
        <Metric
          label="HDD I/O"
          value={fmtBps((io?.hdd_read_bps ?? 0) + (io?.hdd_write_bps ?? 0))}
          sub={`Read ${fmtBps(io?.hdd_read_bps)} · Write ${fmtBps(io?.hdd_write_bps)} · ${io?.hdd_device ?? "—"}`}
        />
      </div>

      <Card variant="card" width="full">
        <CardHeader
          icon={<Activity size={18} />}
          title="Timeframe charts"
          subtitle={`History from SQLite · ${points.length} buckets · bucket ${hist?.bucket_sec ?? "—"}s`}
          actions={
            <div className="segmented" role="group" aria-label="Timeframe">
              {RANGES.map((r) => (
                <button
                  key={r.hours}
                  type="button"
                  className={hours === r.hours ? "seg active" : "seg"}
                  onClick={() => setHours(r.hours)}
                >
                  {r.label}
                </button>
              ))}
            </div>
          }
        />
        <div className="card-body">
          {histErr ? <Callout variant="warning" title="History unavailable" description={histErr} /> : null}
          <div className="chart-block">
            <div className="chart-title">
              <Zap size={14} /> Power draw (W)
            </div>
            <div className="chart-wrap">
              <AreaChart
                data={powerRows}
                categoryKey="t"
                height={220}
                yAxisLabel="W"
                grid
                crosshair
                isAnimationActive={false}
                condensed
              />
            </div>
          </div>
          <div className="chart-block">
            <div className="chart-title">
              <Thermometer size={14} /> Temperatures (°C)
            </div>
            <div className="chart-wrap">
              <AreaChart
                data={tempRows}
                categoryKey="t"
                height={220}
                yAxisLabel="°C"
                grid
                crosshair
                isAnimationActive={false}
                condensed
              />
            </div>
          </div>
          <div className="chart-block">
            <div className="chart-title">
              <Network size={14} /> Network throughput (Mbps)
            </div>
            <div className="chart-wrap">
              <AreaChart
                data={netRows}
                categoryKey="t"
                height={220}
                yAxisLabel="Mbps"
                grid
                crosshair
                isAnimationActive={false}
                condensed
              />
            </div>
          </div>
          {points.length === 0 ? (
            <div className="hint-box">
              <HardDrive size={14} /> No history samples for this timeframe yet — the collector writes one bucket every{" "}
              {stats?.meta?.sample_interval_sec ?? "—"}s and keeps {stats?.meta?.retention_days ?? "—"} days.
              {fmtInt(points.length)} samples received.
            </div>
          ) : null}
        </div>
      </Card>
    </div>
  );
}

