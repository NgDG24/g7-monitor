import { useState } from "react";
import { Button, Card, CardHeader, Separator, Tag } from "@openuidev/react-ui";
import {
  BatteryCharging,
  Cpu,
  Fan,
  HardDrive,
  MonitorSmartphone,
  RotateCw,
  Thermometer,
} from "lucide-react";
import { fmtInt, fmtNum, type Disk, type Stats } from "./api";
import { Bar, KeyValue } from "./widgets";
import ConfirmDialog from "./Confirm";

type Props = {
  stats: Stats | null;
  onAction: (action: string, target?: string, extra?: Record<string, unknown>) => Promise<string | null>;
  busy: boolean;
};

/// Green → amber → red as a core heats up with load.
function coreTone(pct: number): "success" | "warning" | "danger" {
  if (pct >= 85) return "danger";
  if (pct >= 60) return "warning";
  return "success";
}

/// Compact per-core grid: one labelled micro-bar per logical CPU.
function CoreGrid({ cores }: { cores: number[] }) {
  return (
    <div className="core-grid" role="group" aria-label="Per-core utilisation">
      {cores.map((raw, i) => {
        const value = Number.isFinite(raw) ? Math.max(0, Math.min(100, raw)) : 0;
        return (
          <div className="core" key={i} title={`Core ${i}: ${value.toFixed(1)}%`}>
            <div className="core-head">
              <span className="core-label">Core {i}</span>
              <span className="core-val">{value.toFixed(0)}%</span>
            </div>
            <div className="core-bar">
              <div className={`core-fill core-${coreTone(value)}`} style={{ width: `${value}%` }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}

/// A sleeping drive must never look unhealthy: cached PASSED stays green,
/// only UNKNOWN is amber and FAILED is red.
function smartTone(health: string | null | undefined) {
  const h = (health ?? "").toUpperCase();
  if (h.startsWith("PASS")) return "success" as const;
  if (h.startsWith("FAIL")) return "danger" as const;
  if (h) return "warning" as const;
  return "neutral" as const;
}

/// smartctl reports capacity like "1,000,204,886,016 bytes [1.00 TB]".
/// Show the human bracket size, keep the raw string in a tooltip.
function cleanCapacity(raw: string | null | undefined): { text: string; title?: string } {
  if (!raw) return { text: "\u2014" };
  const bracket = /\[([^\]]+)\]/.exec(raw);
  if (bracket && bracket[1].trim()) return { text: bracket[1].trim(), title: raw };
  const bytes = /^\s*([\d.,]+)\s*bytes?\s*$/i.exec(raw);
  if (bytes) {
    const n = Number(bytes[1].replace(/,/g, ""));
    if (Number.isFinite(n) && n > 0) {
      const tb = n / 1e12;
      return { text: tb >= 1 ? `${tb.toFixed(2)} TB` : `${Math.round(n / 1e9)} GB`, title: raw };
    }
  }
  return { text: raw };
}

export default function Hardware({ stats, onAction, busy }: Props) {
  const [spinAsk, setSpinAsk] = useState<Disk | null>(null);
  const cpu = stats?.cpu;
  const gpu = stats?.gpu;
  const temps = stats?.temps;
  const battery = stats?.battery;
  const disks = stats?.disks ?? [];
  const cores = stats?.cpu?.cores ?? [];
  const fanRpm = temps?.fan_rpm ?? null;

  const sensors: { label: string; value: string }[] = [
    { label: "CPU package", value: `${fmtNum(temps?.cpu ?? stats?.cpu_temp, 1)} °C` },
    { label: "CPU maximum", value: `${fmtNum(temps?.cpu_max, 1)} °C` },
    { label: "GPU core", value: `${fmtNum(stats?.gpu_temp ?? gpu?.temp, 1)} °C` },
    { label: "PCH / chipset", value: `${fmtNum(temps?.pch, 1)} °C` },
    { label: "Wi-Fi card", value: `${fmtNum(temps?.wifi, 1)} °C` },
    { label: "Ambient", value: `${fmtNum(temps?.ambient, 1)} °C` },
    { label: "SSD (sysfs)", value: `${fmtNum(temps?.ssd_sysfs, 1)} °C` },
    { label: "Fan", value: fanRpm == null ? "Not exposed" : `${fmtInt(fanRpm)} RPM` },
  ];

  return (
    <div className="stack">
      <div className="grid grid-2">
        <Card variant="card" width="full">
          <CardHeader icon={<Cpu size={18} />} title="CPU" subtitle={cpu?.model ?? "Model not reported by the backend"} />
          <div className="card-body">
            <div className="row-tight spread">
              <span className="big-value">{fmtNum(cpu?.pct, 1)}%</span>
              <span className="small muted">utilisation</span>
            </div>
            <Bar pct={cpu?.pct} />
            {cores.length > 0 ? (
              <>
                <div className="row-tight spread">
                  <span className="small muted">Per-core utilisation</span>
                  <span className="small muted mono">{cores.length} logical cores</span>
                </div>
                <CoreGrid cores={cores} />
              </>
            ) : null}
            <Separator />
            <div className="kv-grid">
              <KeyValue k="Load 1m" v={fmtNum(cpu?.load1, 2)} />
              <KeyValue k="Load 5m" v={fmtNum(cpu?.load5, 2)} />
              <KeyValue k="Load 15m" v={fmtNum(cpu?.load15, 2)} />
              <KeyValue k="Temperature" v={`${fmtNum(stats?.cpu_temp ?? temps?.cpu, 1)} °C`} />
              <KeyValue k="RAM used" v={`${fmtNum(cpu?.ram_used_mb, 0)} MB`} />
              <KeyValue k="RAM total" v={`${fmtNum(cpu?.ram_total_mb, 0)} MB`} />
            </div>
          </div>
        </Card>

        <Card variant="card" width="full">
          <CardHeader
            icon={<MonitorSmartphone size={18} />}
            title="GPU"
            subtitle={gpu?.present ? (gpu.name ?? "GPU present") : "No discrete GPU reported"}
          />
          <div className="card-body">
            {gpu?.present ? (
              <>
                <div className="row-tight spread">
                  <span className="big-value">{fmtNum(gpu.temp, 0)} °C</span>
                  <Tag variant="info" size="sm" text={`P-state ${gpu.pstate ?? "—"}`} />
                </div>
                <Bar pct={gpu.util ?? 0} />
                <Separator />
                <div className="kv-grid">
                  <KeyValue k="Utilisation" v={`${fmtNum(gpu.util, 0)}%`} />
                  <KeyValue k="P-state" v={gpu.pstate ?? "—"} />
                  <KeyValue k="VRAM used" v={`${fmtNum(gpu.mem_used_mb, 0)} MB`} />
                  <KeyValue k="VRAM total" v={`${fmtNum(gpu.mem_total_mb, 0)} MB`} />
                  <KeyValue
                    k="VRAM usage"
                    v={`${fmtNum(
                      gpu.mem_total_mb ? ((gpu.mem_used_mb ?? 0) / gpu.mem_total_mb) * 100 : null,
                      1,
                    )}%`}
                  />
                  <KeyValue k="Name" v={gpu.name ?? "—"} />
                </div>
              </>
            ) : (
              <div className="hint-box">The backend did not detect an NVIDIA GPU (or nvidia-smi is unavailable).</div>
            )}
          </div>
        </Card>

        <Card variant="card" width="full">
          <CardHeader icon={<Thermometer size={18} />} title="Thermal sensors" subtitle="lm-sensors / hwmon readings" />
          <div className="card-body">
            <div className="kv-grid">
              {sensors.map((s) => (
                <KeyValue key={s.label} k={s.label} v={s.value} />
              ))}
            </div>
            {fanRpm == null ? (
              <div className="hint-inline">
                <Fan size={13} /> Fan tachometer is not exposed on this chassis.
              </div>
            ) : null}
          </div>
        </Card>

        <Card variant="card" width="full">
          <CardHeader
            icon={<BatteryCharging size={18} />}
            title="Battery health"
            subtitle={battery?.present ? (battery.status ?? "status unknown") : "No battery reported"}
          />
          <div className="card-body">
            {battery?.present ? (
              <>
                <div className="row-tight spread">
                  <span className="big-value">{fmtNum(battery.capacity, 0)}%</span>
                  <Tag
                    variant={
                      (battery.health_pct ?? 100) >= 90 ? "success" : (battery.health_pct ?? 100) >= 70 ? "warning" : "danger"
                    }
                    size="sm"
                    text={`Health ${fmtNum(battery.health_pct, 1)}%`}
                  />
                </div>
                <Bar pct={battery.capacity} />
                <Separator />
                <div className="kv-grid">
                  <KeyValue k="Status" v={battery.status ?? "—"} />
                  <KeyValue k="Design/full capacity" v={`${fmtNum(battery.full_wh, 1)} Wh`} />
                  <KeyValue k="Wear" v={`${fmtNum(battery.wear_pct, 1)}%`} />
                  <KeyValue k="Voltage" v={`${fmtNum(battery.voltage_v, 2)} V`} />
                  <KeyValue k="Current" v={`${fmtNum(battery.current_a, 3)} A`} />
                  <KeyValue k="Charge limit" v={`${fmtNum(battery.end_threshold, 0)}%`} />
                  <KeyValue k="Cycles" v={fmtNum(battery.cycles, 0)} />
                </div>
              </>
            ) : (
              <div className="hint-box">No battery detected on this host.</div>
            )}
          </div>
        </Card>
      </div>

      <Card variant="card" width="full">
        <CardHeader
          icon={<HardDrive size={18} />}
          title="Storage & SMART"
          subtitle="Refresh SMART uses smartctl -n standby, so a sleeping HDD is never woken by a refresh"
          actions={
            <Button
              size="small"
              variant="secondary"
              iconLeft={<RotateCw size={14} />}
              disabled={busy}
              onClick={() => void onAction("refresh_smart")}
            >
              Refresh SMART
            </Button>
          }
        />
        <div className="card-body">
          <div className="grid grid-2">
            {disks.map((d) => {
              const smart = d.smart;
              const state = (smart?.state ?? "UNKNOWN").toUpperCase();
              const rated = cleanCapacity(smart?.capacity);
              return (
                <div className="disk-card" key={d.key}>
                  <div className="row-tight spread">
                    <div>
                      <div className="disk-title">{d.label}</div>
                      <div className="small muted mono">
                        {d.device} · {d.mount}
                      </div>
                    </div>
                    <div className="row-tight">
                      <Tag
                        variant={state === "ACTIVE" ? "success" : state === "STANDBY" ? "info" : "neutral"}
                        size="sm"
                        text={state}
                      />
                      <span
                        title={
                          smart?.stale
                            ? "Health PASSED (cached while drive is in STANDBY)"
                            : undefined
                        }
                      >
                        <Tag
                          variant={smartTone(smart?.health)}
                          size="sm"
                          text={
                            smart?.health
                              ? smart.stale && smart.health.toUpperCase().startsWith("PASS")
                                ? `${smart.health.toUpperCase()} \u00b7 CACHED`
                                : smart.health
                              : "NO SMART"
                          }
                        />
                      </span>
                    </div>
                  </div>
                  <div className="row-tight spread">
                    <span className="small muted">
                      {fmtNum(d.used_gb, 0)} / {fmtNum(d.total_gb, 0)} GB used
                    </span>
                    <span className="small muted">{fmtNum(d.pct, 1)}%</span>
                  </div>
                  <Bar pct={d.pct} />
                  <div className="kv-grid">
                    <KeyValue k="Model" v={smart?.model ?? "—"} />
                    <KeyValue k="Rated capacity" v={rated.text} title={rated.title} />
                    <KeyValue k="Power-on hours" v={fmtInt(smart?.power_on_hours)} />
                    <KeyValue k="Reallocated sectors" v={fmtInt(smart?.reallocated)} />
                    <KeyValue k="SMART temperature" v={`${fmtNum(smart?.temp_c, 0)} °C`} />
                    <KeyValue k="SMART freshness" v={smart?.stale ? "Cached (drive asleep)" : "Live"} />
                  </div>
                  {d.key === "hdd" ? (
                    <div className="row">
                      <Button
                        size="small"
                        variant="secondary"
                        buttonType="destructive"
                        disabled={busy || state === "STANDBY"}
                        onClick={() => setSpinAsk(d)}
                      >
                        Spin Down HDD
                      </Button>
                      <span className="small muted">hdparm -y after a sync · requires confirmation</span>
                    </div>
                  ) : null}
                </div>
              );
            })}
            {disks.length === 0 ? <div className="hint-box">No disks reported by the backend.</div> : null}
          </div>
        </div>
      </Card>

      <ConfirmDialog
        open={spinAsk !== null}
        title="Spin down the HDD?"
        body={
          <>
            <span className="mono">hdparm -y {spinAsk?.device}</span> parks the drive head immediately. Samba shares on{" "}
            <span className="mono">{spinAsk?.mount}</span> will block for a moment when the next client touches the drive.
            SMART data stays cached until the drive wakes.
          </>
        }
        confirmLabel="Spin down"
        danger
        busy={busy}
        onConfirm={() => {
          void onAction("hdd_spindown");
          setSpinAsk(null);
        }}
        onCancel={() => setSpinAsk(null)}
      />
    </div>
  );
}
