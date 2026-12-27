import { useEffect, useState } from "react";
import {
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
  SwitchGroup,
  SwitchItem,
  Tag,
} from "@openuidev/react-ui";
import { BellRing, Save, Send, Webhook } from "lucide-react";
import {
  fmtClock,
  saveSettings,
  testAlert,
  type LastNotification,
  type Settings,
  type SettingsPatch,
  type WebhookType,
} from "./api";

type Props = {
  settings: Settings | null;
  lastNotification: LastNotification;
  notify: (kind: "success" | "danger" | "info" | "warning", text: string) => void;
  onRefresh: () => void;
};

const PROVIDERS: { value: WebhookType; label: string }[] = [
  { value: "discord", label: "Discord" },
  { value: "telegram", label: "Telegram" },
  { value: "ntfy", label: "ntfy" },
  { value: "generic", label: "Generic JSON" },
];

const num = (raw: string, fallback: number): number => {
  const n = Number(raw);
  return Number.isFinite(n) ? n : fallback;
};

/// Alert thresholds + push-notification webhook, persisted through
/// `POST /api/settings` and testable through `POST /api/alerts/test`.
export default function AlertSettings({ settings, lastNotification, notify, onRefresh }: Props) {
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);

  const [cpuTemp, setCpuTemp] = useState("80");
  const [gpuTemp, setGpuTemp] = useState("80");
  const [diskPct, setDiskPct] = useState("85");
  const [cooldown, setCooldown] = useState("15");
  const [enabled, setEnabled] = useState(false);
  const [provider, setProvider] = useState<WebhookType>("generic");
  const [chatId, setChatId] = useState("");
  const [url, setUrl] = useState("");
  const [clearUrl, setClearUrl] = useState(false);

  // Adopt the server values until the operator starts editing.
  useEffect(() => {
    if (!settings || dirty) return;
    setCpuTemp(String(settings.alert_cpu_temp_c));
    setGpuTemp(String(settings.alert_gpu_temp_c));
    setDiskPct(String(settings.alert_disk_pct));
    setCooldown(String(settings.alert_cooldown_mins));
    setEnabled(settings.webhook_enabled);
    setProvider(settings.webhook_type ?? "generic");
    setChatId(settings.telegram_chat_id ?? "");
    setUrl("");
    setClearUrl(false);
  }, [settings, dirty]);

  const touch = () => setDirty(true);

  const onSave = async () => {
    setSaving(true);
    try {
      const patch: SettingsPatch = {
        alert_cpu_temp_c: num(cpuTemp, 80),
        alert_gpu_temp_c: num(gpuTemp, 80),
        alert_disk_pct: num(diskPct, 85),
        alert_cooldown_mins: Math.round(num(cooldown, 15)),
        webhook_enabled: enabled,
        webhook_type: provider,
        telegram_chat_id: chatId.trim(),
      };
      // Omitted URL keeps the stored secret; an empty string clears it.
      if (clearUrl) patch.webhook_url = "";
      else if (url.trim()) patch.webhook_url = url.trim();
      await saveSettings(patch);
      setDirty(false);
      setUrl("");
      setClearUrl(false);
      notify("success", "Alert thresholds and notification settings saved to SQLite.");
      onRefresh();
    } catch (e) {
      notify("danger", `Save failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const onTest = async () => {
    setTesting(true);
    try {
      const res = await testAlert();
      notify(res.ok ? "success" : "warning", res.message ?? res.error ?? "Test notification sent.");
      onRefresh();
    } catch (e) {
      notify("danger", `Test notification failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setTesting(false);
    }
  };

  const configured = settings?.webhook_configured === true;
  const masked = settings?.webhook_url_masked ?? "";

  return (
    <Card variant="card" width="full">
      <CardHeader
        icon={<BellRing size={18} />}
        title="Alert rules & webhooks"
        subtitle="Thresholds that trigger an alert plus the push endpoint it is delivered to · POST /api/settings"
        actions={
          <Button
            size="small"
            variant="primary"
            iconLeft={<Save size={14} />}
            disabled={saving || !settings || !dirty}
            onClick={() => void onSave()}
          >
            {saving ? "Saving…" : dirty ? "Save alert settings" : "Saved"}
          </Button>
        }
      />
      <div className="card-body">
        {!settings ? (
          <div className="hint-box">Waiting for alert settings from /api/stats.</div>
        ) : (
          <>
            <div className="grid grid-4">
              <label className="field">
                <span>CPU temp (°C)</span>
                <Input
                  type="number"
                  min={40}
                  max={105}
                  step={1}
                  value={cpuTemp}
                  onChange={(e) => {
                    setCpuTemp(e.target.value);
                    touch();
                  }}
                />
              </label>
              <label className="field">
                <span>GPU temp (°C)</span>
                <Input
                  type="number"
                  min={40}
                  max={105}
                  step={1}
                  value={gpuTemp}
                  onChange={(e) => {
                    setGpuTemp(e.target.value);
                    touch();
                  }}
                />
              </label>
              <label className="field">
                <span>Disk usage (%)</span>
                <Input
                  type="number"
                  min={50}
                  max={99}
                  step={1}
                  value={diskPct}
                  onChange={(e) => {
                    setDiskPct(e.target.value);
                    touch();
                  }}
                />
              </label>
              <label className="field">
                <span>Cooldown (mins)</span>
                <Input
                  type="number"
                  min={1}
                  max={1440}
                  step={1}
                  value={cooldown}
                  onChange={(e) => {
                    setCooldown(e.target.value);
                    touch();
                  }}
                />
              </label>
            </div>

            <Separator />

            <div className="row-tight spread">
              <div className="row-tight">
                <Webhook size={15} />
                <strong>Push notifications</strong>
                <Tag
                  variant={configured ? (enabled ? "success" : "info") : "neutral"}
                  size="sm"
                  text={configured ? (enabled ? "Webhook armed" : "Webhook stored, disabled") : "No webhook stored"}
                />
              </div>
              <span className="small muted">Delivered once per alert until the cooldown expires.</span>
            </div>

            <SwitchGroup variant="card">
              <SwitchItem
                label="Webhook enabled"
                description="Deliver alerts to the endpoint below, subject to the cooldown"
                checked={enabled}
                onChange={(v) => {
                  setEnabled(v);
                  touch();
                }}
              />
            </SwitchGroup>

            <div className="grid grid-2">
              <label className="field">
                <span>Provider</span>
                <Select
                  value={provider}
                  onValueChange={(v: string) => {
                    setProvider(v as WebhookType);
                    touch();
                  }}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {PROVIDERS.map((p) => (
                      <SelectItem key={p.value} value={p.value}>
                        {p.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
              <label className="field">
                <span>Webhook URL</span>
                <Input
                  type="password"
                  autoComplete="new-password"
                  placeholder={configured ? masked : "https://discord.com/api/webhooks/…"}
                  value={url}
                  onChange={(e) => {
                    setUrl(e.target.value);
                    setClearUrl(false);
                    touch();
                  }}
                />
              </label>
              {provider === "telegram" ? (
                <label className="field">
                  <span>Telegram chat ID</span>
                  <Input
                    placeholder="-1001234567890"
                    value={chatId}
                    onChange={(e) => {
                      setChatId(e.target.value);
                      touch();
                    }}
                  />
                </label>
              ) : null}
            </div>

            <div className="row">
              <Button
                size="small"
                variant="secondary"
                iconLeft={<Send size={14} />}
                disabled={testing || !configured}
                onClick={() => void onTest()}
              >
                {testing ? "Sending…" : "Send test notification"}
              </Button>
              <Button
                size="small"
                variant="secondary"
                buttonType="destructive"
                disabled={!configured && !url}
                onClick={() => {
                  setUrl("");
                  setClearUrl(true);
                  touch();
                }}
              >
                Clear
              </Button>
              <div className="spacer" />
              <span className="small muted">
                {clearUrl
                  ? "The stored webhook secret is wiped on the next save."
                  : configured
                    ? "Leave the URL empty to keep the stored secret."
                    : "No secret stored yet."}
              </span>
            </div>

            {lastNotification ? (
              <Callout
                variant={lastNotification.ok ? "success" : "danger"}
                title={`Last notification ${lastNotification.ok ? "delivered" : "failed"} · ${fmtClock(lastNotification.ts)}`}
                description={lastNotification.message}
              />
            ) : (
              <div className="hint-box">No notification has been delivered since the backend started.</div>
            )}
          </>
        )}
      </div>
    </Card>
  );
}
