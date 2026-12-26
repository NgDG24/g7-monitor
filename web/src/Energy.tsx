import { useEffect, useMemo, useState } from "react";
import {
  BarChart,
  Button,
  Callout,
  Card,
  CardHeader,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  Slider,
  SwitchGroup,
  SwitchItem,
  Tag,
} from "@openuidev/react-ui";
import { Download, Gauge, PlugZap, Save, Zap } from "lucide-react";
import {
  DEFAULT_TIERS,
  TIER_LABELS,
  calcVnd,
  downloadCsv,
  fmtKwh,
  fmtNum,
  fmtVnd,
  getHistory,
  saveSettings,
  type History,
  type Settings,
  type Stats,
} from "./api";
import { Metric } from "./widgets";

type Props = {
  stats: Stats | null;
  onRefresh: () => void;
  notify: (kind: "success" | "danger" | "info" | "warning", text: string) => void;
};

export default function Energy({ stats, onRefresh, notify }: Props) {
  const server = stats?.settings ?? null;
  const [draft, setDraft] = useState<Settings | null>(server);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [extraW, setExtraW] = useState(0);
  const [hist, setHist] = useState<History | null>(null);
  const [histErr, setHistErr] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);

  useEffect(() => {
    if (server && !dirty) setDraft(server);
  }, [server, dirty]);

  useEffect(() => {
    let alive = true;
    const load = () => {
      getHistory(168)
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
  }, []);

  const patch = (p: Partial<Settings>) => {
    setDraft((d) => (d ? { ...d, ...p } : d));
    setDirty(true);
  };

  const patchTier = (index: number, value: number) => {
    setDraft((d) => {
      if (!d) return d;
      const tiers = [...(d.evn_tiers_vnd ?? DEFAULT_TIERS)];
      tiers[index] = value;
      return { ...d, evn_tiers_vnd: tiers };
    });
    setDirty(true);
  };

  const onSave = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      const res = await saveSettings({
        pricing_mode: draft.pricing_mode,
        evn_mode: draft.evn_mode,
        evn_marginal_tier: draft.evn_marginal_tier,
        evn_tiers_vnd: draft.evn_tiers_vnd,
        evn_vat_pct: draft.evn_vat_pct,
        fixed_rate_vnd: draft.fixed_rate_vnd,
        adapter_factor: draft.adapter_factor,
        platform_base_w: draft.platform_base_w,
      });
      setDraft(res.settings);
      setDirty(false);
      notify("success", "Tariff, adapter factor and platform base saved to SQLite.");
      onRefresh();
    } catch (e) {
      notify("danger", `Save failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const onExport = async () => {
    setExporting(true);
    try {
      await downloadCsv();
      notify("success", "Daily energy CSV downloaded.");
    } catch (e) {
      notify("danger", `CSV export failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setExporting(false);
    }
  };

  const energy = stats?.energy;
  const wall = stats?.wall_w ?? stats?.power?.wall_w ?? 0;

  const sim = useMemo(() => {
    if (!draft) return { baseKwh: 0, baseVnd: 0, extraKwh: 0, extraVnd: 0 };
    const avgDaily = energy?.avg_daily_kwh && energy.avg_daily_kwh > 0 ? energy.avg_daily_kwh : (wall * 24) / 1000;
    const baseKwh = avgDaily * 30;
    const extraKwh = (extraW * 24 * 30) / 1000;
    return {
      baseKwh,
      baseVnd: calcVnd(draft, baseKwh),
      extraKwh,
      extraVnd: calcVnd(draft, baseKwh + extraKwh) - calcVnd(draft, baseKwh),
    };
  }, [draft, energy, wall, extraW]);

  const daily = hist?.daily ?? [];

  const kwhRows = useMemo(
    () => daily.map((d) => ({ day: d.day.slice(5), kWh: Number(d.kwh.toFixed(4)) })),
    [daily],
  );
  const vndRows = useMemo(
    () => daily.map((d) => ({ day: d.day.slice(5), VND: Math.round(d.vnd) })),
    [daily],
  );

  return (
    <div className="stack">
      <div className="grid grid-3">
        <Metric
          label="Today"
          value={fmtKwh(energy?.today_kwh)}
          sub={`${fmtVnd(energy?.today_vnd)}${energy?.today_scale ? ` · scaled ×${fmtNum(energy.today_scale, 1)}` : ""}`}
          accent="primary"
        />
        <Metric
          label="This month"
          value={fmtKwh(energy?.month_kwh)}
          sub={`${fmtVnd(energy?.month_vnd)} · ${energy?.month ?? "—"}`}
        />
        <Metric
          label="30-day projection"
          value={fmtKwh(energy?.proj30_kwh)}
          sub={`${fmtVnd(energy?.proj30_vnd)} · ${fmtNum(energy?.avg_daily_kwh, 3)} kWh/day average`}
        />
      </div>

      <Card variant="card" width="full">
        <CardHeader
          icon={<Gauge size={18} />}
          title="Daily energy & cost"
          subtitle={`hist.daily · ${daily.length} day(s) stored · active tariff: ${energy?.rate_desc ?? "—"}`}
          actions={
            <Button
              size="small"
              variant="secondary"
              iconLeft={<Download size={14} />}
              disabled={exporting}
              onClick={() => void onExport()}
            >
              {exporting ? "Exporting…" : "Export CSV"}
            </Button>
          }
        />
        <div className="card-body">
          {histErr ? <Callout variant="warning" title="Daily history unavailable" description={histErr} /> : null}
          {daily.length === 0 ? (
            <div className="hint-box">
              No completed days stored yet. The collector rolls a day into <span className="mono">hist.daily</span> at
              midnight Vietnam time.
            </div>
          ) : (
            <div className="grid grid-2">
              <div className="chart-block">
                <div className="chart-title">
                  <Zap size={14} /> Energy per day (kWh)
                </div>
                <div className="chart-wrap">
                  <BarChart data={kwhRows} categoryKey="day" height={240} yAxisLabel="kWh" grid isAnimationActive={false} />
                </div>
              </div>
              <div className="chart-block">
                <div className="chart-title">
                  <PlugZap size={14} /> Cost per day (VND)
                </div>
                <div className="chart-wrap">
                  <BarChart data={vndRows} categoryKey="day" height={240} yAxisLabel="VND" grid isAnimationActive={false} />
                </div>
              </div>
            </div>
          )}
          <div className="table-wrap">
            <table className="mini-table">
              <thead>
                <tr>
                  <th>Date</th>
                  <th>kWh</th>
                  <th>Estimated cost</th>
                  <th>Tariff</th>
                </tr>
              </thead>
              <tbody>
                {daily.map((d) => (
                  <tr key={d.day}>
                    <td className="mono">{d.day}</td>
                    <td className="mono">{d.kwh.toFixed(4)}</td>
                    <td className="mono">{fmtVnd(d.vnd)}</td>
                    <td className="mono small">{d.pricing_mode ?? "—"}</td>
                  </tr>
                ))}
                {daily.length === 0 ? (
                  <tr>
                    <td colSpan={4} className="muted small">
                      Nothing to show yet.
                    </td>
                  </tr>
                ) : null}
              </tbody>
            </table>
          </div>
        </div>
      </Card>

      <Card variant="card" width="full">
        <CardHeader
          icon={<PlugZap size={18} />}
          title="Vietnam electricity calculator"
          subtitle="EVN 6-tier progressive or marginal pricing, or a flat rate — persisted through POST /api/settings"
          actions={
            <Button
              size="small"
              variant="primary"
              iconLeft={<Save size={14} />}
              disabled={!draft || saving || !dirty}
              onClick={() => void onSave()}
            >
              {saving ? "Saving…" : dirty ? "Save settings" : "Saved"}
            </Button>
          }
        />
        <div className="card-body">
          {!draft ? (
            <div className="hint-box">Waiting for tariff settings from /api/stats.</div>
          ) : (
            <>
              <div className="grid grid-3">
                <label className="field">
                  <span>Pricing mode</span>
                  <Select value={draft.pricing_mode} onValueChange={(v: string) => patch({ pricing_mode: v as Settings["pricing_mode"] })}>
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="evn">EVN tariff (6 tiers)</SelectItem>
                      <SelectItem value="fixed">Fixed rate</SelectItem>
                    </SelectContent>
                  </Select>
                </label>
                <label className="field">
                  <span>EVN tier mode</span>
                  <Select
                    value={draft.evn_mode}
                    onValueChange={(v: string) => patch({ evn_mode: v as Settings["evn_mode"] })}
                    disabled={draft.pricing_mode !== "evn"}
                  >
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="progressive">Progressive (block tiers)</SelectItem>
                      <SelectItem value="marginal">Marginal (single tier)</SelectItem>
                    </SelectContent>
                  </Select>
                </label>
                <label className="field">
                  <span>{draft.pricing_mode === "fixed" ? "Fixed rate (VND/kWh)" : "Marginal tier"}</span>
                  {draft.pricing_mode === "fixed" ? (
                    <Input
                      type="number"
                      min={0}
                      step={50}
                      value={draft.fixed_rate_vnd}
                      onChange={(e) => patch({ fixed_rate_vnd: Number(e.target.value) })}
                    />
                  ) : (
                    <Select
                      value={String(draft.evn_marginal_tier)}
                      onValueChange={(v: string) => patch({ evn_marginal_tier: Number(v) })}
                      disabled={draft.evn_mode !== "marginal"}
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {TIER_LABELS.map((label, i) => (
                          <SelectItem key={label} value={String(i + 1)}>
                            Tier {i + 1} · {label} kWh
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </label>
              </div>

              <div className="tier-grid">
                {(draft.evn_tiers_vnd ?? DEFAULT_TIERS).map((rate, i) => (
                  <label className="field" key={TIER_LABELS[i]}>
                    <span>
                      Tier {i + 1} · {TIER_LABELS[i]} kWh
                    </span>
                    <Input
                      type="number"
                      min={0}
                      step={10}
                      value={rate}
                      disabled={draft.pricing_mode !== "evn"}
                      onChange={(e) => patchTier(i, Number(e.target.value))}
                    />
                  </label>
                ))}
              </div>

              <div className="grid grid-3">
                <label className="field">
                  <span>VAT (%)</span>
                  <Input
                    type="number"
                    min={0}
                    max={100}
                    step={0.5}
                    value={draft.evn_vat_pct}
                    disabled={draft.pricing_mode !== "evn"}
                    onChange={(e) => patch({ evn_vat_pct: Number(e.target.value) })}
                  />
                </label>
                <label className="field">
                  <span>Adapter efficiency factor</span>
                  <Input
                    type="number"
                    min={1}
                    max={2}
                    step={0.01}
                    value={draft.adapter_factor}
                    onChange={(e) => patch({ adapter_factor: Number(e.target.value) })}
                  />
                </label>
                <label className="field">
                  <span>Platform base (W) calibration</span>
                  <Input
                    type="number"
                    min={0}
                    max={60}
                    step={0.5}
                    value={draft.platform_base_w}
                    onChange={(e) => patch({ platform_base_w: Number(e.target.value) })}
                  />
                </label>
              </div>

              <div className="hint-box">
                Platform base adds a fixed wattage (mainboard, NIC, fans, drive idle) to the CPU + DRAM model. Current backend
                value: <span className="mono">{fmtNum(stats?.power?.platform_base_w ?? stats?.meta?.platform_base_w, 1)} W</span>{" "}
                · adapter factor multiplies rail power before it becomes wall power.
              </div>

              <Separator />

              <div className="row-tight spread">
                <strong>+W extra load simulator</strong>
                <Tag variant="info" size="sm" text={`+${extraW} W`} />
              </div>
              <Slider
                variant="continuous"
                min={0}
                max={100}
                step={1}
                value={[extraW]}
                onValueChange={(v: number[]) => setExtraW(v[0] ?? 0)}
                leftContent="0 W"
                rightContent="100 W"
              />
              <div className="grid grid-4">
                <Metric label="Baseline 30d" value={fmtKwh(sim.baseKwh)} sub={fmtVnd(sim.baseVnd)} />
                <Metric
                  label={`With +${extraW} W`}
                  value={fmtKwh(sim.baseKwh + sim.extraKwh)}
                  sub={fmtVnd(sim.baseVnd + sim.extraVnd)}
                />
                <Metric label="Extra per month" value={fmtKwh(sim.extraKwh)} sub="kWh added" />
                <Metric label="Extra cost" value={fmtVnd(sim.extraVnd)} sub="per month, all-in" accent="warning" />
              </div>

              <SwitchGroup variant="card">
                <SwitchItem
                  label="Tariff changes are not saved yet"
                  description={dirty ? "Press Save settings to persist to SQLite" : "Everything is in sync with the backend"}
                  checked={!dirty}
                  onChange={() => undefined}
                  disabled
                />
              </SwitchGroup>
            </>
          )}
        </div>
      </Card>
    </div>
  );
}
