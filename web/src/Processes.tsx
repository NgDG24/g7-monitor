import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Button,
  Callout,
  Card,
  CardHeader,
  Input,
  Separator,
  SwitchGroup,
  SwitchItem,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tag,
} from "@openuidev/react-ui";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Boxes,
  ClipboardCopy,
  FileText,
  Play,
  Power,
  RotateCcw,
  RefreshCw,
  RotateCw,
  Search,
  Shield,
  Square,
} from "lucide-react";
import { getLogs, getProcesses, type DockerContainer, type Logs, type Proc, type Service, type Stats } from "./api";
import { useModalGuard } from "./widgets";
import ConfirmDialog from "./Confirm";
import AlertSettings from "./AlertSettings";
import { Modal } from "@openuidev/react-ui/Modal";

type Props = {
  stats: Stats | null;
  onAction: (action: string, target?: string, extra?: Record<string, unknown>) => Promise<string | null>;
  busy: boolean;
  notify: (kind: "success" | "danger" | "info" | "warning", text: string) => void;
  rateMs: number;
  paused: boolean;
  onRefresh: () => void;
};

type SortKey = "cpu" | "mem";

type Pending =
  | { kind: "service"; verb: "service_start" | "service_stop" | "service_restart"; unit: string; label: string }
  | { kind: "process"; pid: number; name: string; user: string }
  | { kind: "docker"; verb: "docker_start" | "docker_stop" | "docker_restart"; id: string; name: string }
  | null;

const LOG_LINES = [50, 100, 200];

/// Confirmation copy for the three destructive kinds of pending action.
function pendingTitle(p: Pending): string {
  if (!p) return "";
  if (p.kind === "process") return `Send SIGTERM to ${p.name} (PID ${p.pid})?`;
  if (p.kind === "docker") {
    const verb = p.verb === "docker_start" ? "Start" : p.verb === "docker_stop" ? "Stop" : "Restart";
    return `${verb} container ${p.name}?`;
  }
  const verb = p.verb === "service_start" ? "Start" : p.verb === "service_stop" ? "Stop" : "Restart";
  return `${verb} ${p.label}?`;
}

function pendingBody(p: Pending) {
  if (!p) return null;
  if (p.kind === "process") {
    return (
      <>
        The backend sends <span className="mono">SIGTERM</span> to PID <span className="mono">{p.pid}</span> (
        <span className="mono">{p.name}</span>, user <span className="mono">{p.user}</span>). Protected system processes
        are refused with a 403.
      </>
    );
  }
  if (p.kind === "docker") {
    return (
      <>
        Action <span className="mono">{p.verb}</span> on container <span className="mono">{p.name}</span> (
        <span className="mono">{p.id.slice(0, 12)}</span>). Dependent services inside the container stop responding
        while it restarts.
      </>
    );
  }
  return (
    <>
      Action <span className="mono">{p.verb}</span> on unit <span className="mono">{p.unit}</span>. The service is
      unavailable for a few seconds and dependent clients may need to retry.
    </>
  );
}

function pendingConfirmLabel(p: Pending): string {
  if (!p) return "Confirm";
  if (p.kind === "process") return "Send SIGTERM";
  if (p.kind === "docker") {
    return p.verb === "docker_start" ? "Start container" : p.verb === "docker_stop" ? "Stop container" : "Restart container";
  }
  return p.verb === "service_start" ? "Start service" : p.verb === "service_stop" ? "Stop service" : "Restart service";
}

function pendingDanger(p: Pending): boolean {
  if (!p) return false;
  if (p.kind === "process") return true;
  if (p.kind === "docker") return p.verb !== "docker_start";
  return p.verb === "service_stop";
}

function LogsDrawer({
  unit,
  label,
  onClose,
  notify,
  maxLines,
}: {
  unit: string;
  label: string;
  onClose: () => void;
  notify: Props["notify"];
  maxLines: number;
}) {
  const [lines, setLines] = useState(Math.min(80, maxLines));
  const [data, setData] = useState<Logs | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const boxRef = useRef<HTMLPreElement | null>(null);
  useModalGuard(true);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const res = await getLogs(unit, lines);
      setData(res);
      setErr(res.ok === false ? (res.error ?? "The backend refused to read this journal.") : null);
    } catch (e) {
      setData(null);
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, [unit, lines]);

  useEffect(() => {
    void load();
  }, [load]);

  /** Effective log target: the backend echoes `unit`, fall back to the request. */
  const target = data?.unit ?? unit;
  const isDocker = target.startsWith("docker:") || unit.startsWith("docker:");

  const copy = async () => {
    const text = (data?.lines ?? []).join("\n");
    try {
      await navigator.clipboard.writeText(text);
      notify("success", `${data?.lines.length ?? 0} log lines copied to the clipboard.`);
    } catch {
      notify("danger", "Clipboard access was blocked by the browser.");
    }
  };

  return (
    <Modal title={`Logs — ${label} (${unit})`} open onOpenChange={(o: boolean) => (o ? undefined : onClose())} size="lg">
      <div className="logs-body">
        <div className="row">
          <div className="segmented" role="group" aria-label="Log line count">
            {LOG_LINES.filter((n) => n <= maxLines).map((n) => (
              <button key={n} type="button" className={lines === n ? "seg active" : "seg"} onClick={() => setLines(n)}>
                {n}
              </button>
            ))}
          </div>
          <Button size="small" variant="secondary" iconLeft={<RefreshCw size={14} />} onClick={() => void load()} disabled={loading}>
            {loading ? "Loading…" : "Refresh"}
          </Button>
          <Button size="small" variant="secondary" iconLeft={<ClipboardCopy size={14} />} onClick={() => void copy()}>
            Copy
          </Button>
          <div className="spacer" />
          <span className="small muted">{data?.lines.length ?? 0} lines</span>
        </div>
        {err ? <Callout variant="danger" title="Journal read failed" description={err} /> : null}
        <pre className="log-view" ref={boxRef}>
          {data?.lines?.length ? data.lines.join("\n") : loading ? "Loading…" : "No log lines returned."}
        </pre>
        <div className="small muted">
          {isDocker ? (
            <>
              docker logs --tail {data?.requested_lines ?? lines} <span className="mono">{target.replace(/^docker:/, "").slice(0, 12)}</span>
            </>
          ) : (
            <>
              journalctl -u <span className="mono">{data?.unit ?? unit}</span> -n {data?.requested_lines ?? lines} --no-pager
            </>
          )}
        </div>
      </div>
    </Modal>
  );
}

export default function Processes({ stats, onAction, busy, notify, rateMs, paused, onRefresh }: Props) {
  const [procs, setProcs] = useState<Proc[]>([]);
  const [procErr, setProcErr] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("cpu");
  const [pending, setPending] = useState<Pending>(null);
  const [logsFor, setLogsFor] = useState<{ unit: string; label: string } | null>(null);
  const [powerAsk, setPowerAsk] = useState<"reboot" | "poweroff" | null>(null);
  const [ack, setAck] = useState(false);
  useModalGuard(pending !== null || powerAsk !== null);

  useEffect(() => {
    if (paused) return;
    let alive = true;
    const load = () => {
      getProcesses()
        .then((r) => {
          if (!alive) return;
          setProcs(r.processes ?? []);
          setProcErr(null);
        })
        .catch((e: unknown) => {
          if (alive) setProcErr(e instanceof Error ? e.message : String(e));
        });
    };
    load();
    const id = window.setInterval(load, Math.max(2000, rateMs));
    return () => {
      alive = false;
      window.clearInterval(id);
    };
  }, [paused, rateMs]);

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase();
    const filtered = q
      ? procs.filter((p) => p.name.toLowerCase().includes(q) || p.user.toLowerCase().includes(q) || String(p.pid).includes(q))
      : procs;
    return [...filtered].sort((a, b) => (sort === "cpu" ? b.cpu_pct - a.cpu_pct : b.mem_mb - a.mem_mb)).slice(0, 15);
  }, [procs, query, sort]);

  const services: Service[] = stats?.services ?? [];
  const monitor = "g7-monitor";
  const maxLines = stats?.meta?.max_log_lines ?? 200;
  const docker = stats?.docker ?? null;
  const containers: DockerContainer[] = docker?.containers ?? [];

  return (
    <div className="stack">
      <Card variant="card" width="full">
        <CardHeader
          icon={<Activity size={18} />}
          title="Top processes"
          subtitle={`Live from /api/processes · showing ${rows.length} of ${procs.length} · snapshot every ${Math.round(
            Math.max(2000, rateMs) / 1000,
          )}s`}
          actions={
            <div className="segmented" role="group" aria-label="Sort">
              <button type="button" className={sort === "cpu" ? "seg active" : "seg"} onClick={() => setSort("cpu")}>
                <ArrowDown size={12} /> CPU %
              </button>
              <button type="button" className={sort === "mem" ? "seg active" : "seg"} onClick={() => setSort("mem")}>
                <ArrowUp size={12} /> RAM MB
              </button>
            </div>
          }
        />
        <div className="card-body">
          <div className="search-field">
            <Search size={15} />
            <Input
              placeholder="Filter by process name, user or PID…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filter processes"
            />
          </div>
          {procErr ? <Callout variant="warning" title="Process list unavailable" description={procErr} /> : null}
          <div className="table-wrap">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>PID</TableHead>
                  <TableHead>Process</TableHead>
                  <TableHead>User</TableHead>
                  <TableHead align="right">CPU %</TableHead>
                  <TableHead align="right">RAM MB</TableHead>
                  <TableHead align="right">Control</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {rows.map((p) => (
                  <TableRow key={`${p.pid}-${p.name}`}>
                    <TableCell className="mono">{p.pid}</TableCell>
                    <TableCell className="mono">{p.name}</TableCell>
                    <TableCell className="mono">{p.user}</TableCell>
                    <TableCell align="right" className="mono">
                      {p.cpu_pct.toFixed(1)}
                    </TableCell>
                    <TableCell align="right" className="mono">
                      {p.mem_mb.toFixed(1)}
                    </TableCell>
                    <TableCell align="right">
                      <Button
                        size="extra-small"
                        variant="secondary"
                        buttonType="destructive"
                        iconLeft={<Square size={12} />}
                        disabled={busy}
                        onClick={() => setPending({ kind: "process", pid: p.pid, name: p.name, user: p.user })}
                      >
                        Stop
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
                {rows.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={6} className="muted small">
                      No process matches this filter.
                    </TableCell>
                  </TableRow>
                ) : null}
              </TableBody>
            </Table>
          </div>
        </div>
      </Card>

      <Card variant="card" width="full">
        <CardHeader
          icon={<Play size={18} />}
          title="Service manager"
          subtitle="Manageable and protected flags come straight from /api/stats · protected units are read-only"
          actions={
            <Button
              size="small"
              variant="secondary"
              iconLeft={<FileText size={14} />}
              onClick={() => setLogsFor({ unit: monitor, label: "g7-monitor" })}
            >
              Monitor Logs
            </Button>
          }
        />
        <div className="card-body">
          <div className="table-wrap">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Service</TableHead>
                  <TableHead>Unit</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead align="right">Control</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {services.map((s) => {
                  const canManage = s.manageable === true && s.protected !== true;
                  return (
                    <TableRow key={s.unit}>
                      <TableCell>
                        <div className="stack-tight">
                          <strong>{s.label || s.unit}</strong>
                          {s.protected ? (
                            <span className="small muted">
                              <Shield size={11} /> Protected by the backend (403 on any change)
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                      <TableCell className="mono small">{s.unit}</TableCell>
                      <TableCell>
                        <Tag
                          variant={s.active ? "success" : "danger"}
                          size="sm"
                          text={s.state || (s.active ? "active" : "inactive")}
                        />
                      </TableCell>
                      <TableCell align="right">
                        <div className="row-tight actions-cell">
                          {canManage ? (
                            <>
                              <Button
                                size="extra-small"
                                variant="secondary"
                                iconLeft={<Play size={12} />}
                                disabled={busy || s.active}
                                onClick={() => setPending({ kind: "service", verb: "service_start", unit: s.unit, label: s.label })}
                              >
                                Start
                              </Button>
                              <Button
                                size="extra-small"
                                variant="secondary"
                                buttonType="destructive"
                                iconLeft={<Square size={12} />}
                                disabled={busy || !s.active}
                                onClick={() => setPending({ kind: "service", verb: "service_stop", unit: s.unit, label: s.label })}
                              >
                                Stop
                              </Button>
                              <Button
                                size="extra-small"
                                variant="secondary"
                                iconLeft={<RotateCw size={12} />}
                                disabled={busy}
                                onClick={() => setPending({ kind: "service", verb: "service_restart", unit: s.unit, label: s.label })}
                              >
                                Restart
                              </Button>
                            </>
                          ) : (
                            <Tag variant="neutral" size="sm" icon={<Shield size={12} />} text="read-only" />
                          )}
                          <Button
                            size="extra-small"
                            variant="tertiary"
                            iconLeft={<FileText size={12} />}
                            onClick={() => setLogsFor({ unit: s.unit, label: s.label || s.unit })}
                          >
                            Logs
                          </Button>
                        </div>
                      </TableCell>
                    </TableRow>
                  );
                })}
                {services.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={4} className="muted small">
                      No services reported by the backend.
                    </TableCell>
                  </TableRow>
                ) : null}
              </TableBody>
            </Table>
          </div>
          <div className="hint-box">
            Log reads are limited by the backend to allowlisted units and{" "}
            <span className="mono">{stats?.meta?.max_log_lines ?? 200}</span> lines per request.
          </div>
        </div>
      </Card>

      <Card variant="card" width="full">
        <CardHeader
          icon={<Boxes size={18} />}
          title="Docker containers"
          subtitle={
            docker?.available
              ? `${containers.length} container(s) · ${docker.running ?? containers.filter((c) => (c.state || "").toLowerCase() === "running").length} running · ${(docker.cpu_pct ?? containers.reduce((s, c) => s + (c.cpu_pct ?? 0), 0)).toFixed(1)}% CPU · ${(docker.mem_mb ?? containers.reduce((s, c) => s + (c.mem_mb ?? 0), 0)).toFixed(0)} MB RAM`
              : docker?.reason ?? docker?.error ?? "Optional: enable /var/run/docker.sock to manage containers from here"
          }
          actions={
            docker?.available ? (
              <Tag variant="success" size="sm" text="Docker reachable" />
            ) : (
              <Tag variant="neutral" size="sm" text="Docker unavailable" />
            )
          }
        />
        <div className="card-body">
          {docker?.available ? (
            <div className="table-wrap">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Container</TableHead>
                    <TableHead>Image</TableHead>
                    <TableHead>Status</TableHead>
                    <TableHead align="right">CPU %</TableHead>
                    <TableHead align="right">RAM MB</TableHead>
                    <TableHead align="right">Control</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {containers.map((c) => {
                    const running = (c.state || "").toLowerCase() === "running";
                    return (
                      <TableRow key={c.id}>
                        <TableCell>
                          <div className="stack-tight">
                            <strong className="mono">{c.name}</strong>
                            <span className="small muted mono">{c.id.slice(0, 12)}</span>
                          </div>
                        </TableCell>
                        <TableCell className="mono small">{c.image}</TableCell>
                        <TableCell>
                          <div className="stack-tight">
                            <Tag
                              variant={running ? "success" : "neutral"}
                              size="sm"
                              text={c.state || "unknown"}
                            />
                            <span className="small muted">{c.status}</span>
                          </div>
                        </TableCell>
                        <TableCell align="right" className="mono">
                          {c.cpu_pct == null ? "—" : c.cpu_pct.toFixed(1)}
                        </TableCell>
                        <TableCell align="right" className="mono">
                          {c.mem_mb == null ? "—" : c.mem_mb.toFixed(1)}
                        </TableCell>
                        <TableCell align="right">
                          <div className="row-tight actions-cell">
                            <Button
                              size="extra-small"
                              variant="secondary"
                              iconLeft={<Play size={12} />}
                              disabled={busy || running}
                              onClick={() =>
                                setPending({ kind: "docker", verb: "docker_start", id: c.id, name: c.name })
                              }
                            >
                              Start
                            </Button>
                            <Button
                              size="extra-small"
                              variant="secondary"
                              buttonType="destructive"
                              iconLeft={<Square size={12} />}
                              disabled={busy || !running}
                              onClick={() =>
                                setPending({ kind: "docker", verb: "docker_stop", id: c.id, name: c.name })
                              }
                            >
                              Stop
                            </Button>
                            <Button
                              size="extra-small"
                              variant="secondary"
                              iconLeft={<RotateCw size={12} />}
                              disabled={busy || !running}
                              onClick={() =>
                                setPending({ kind: "docker", verb: "docker_restart", id: c.id, name: c.name })
                              }
                            >
                              Restart
                            </Button>
                            <Button
                              size="extra-small"
                              variant="tertiary"
                              iconLeft={<FileText size={12} />}
                              onClick={() => setLogsFor({ unit: `docker:${c.id}`, label: c.name })}
                            >
                              Logs
                            </Button>
                          </div>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                  {containers.length === 0 ? (
                    <TableRow>
                      <TableCell colSpan={6} className="muted small">
                        The Docker socket is reachable but reports no containers.
                      </TableCell>
                    </TableRow>
                  ) : null}
                </TableBody>
              </Table>
            </div>
          ) : (
            <div className="hint-inline">
              <Boxes size={13} />{" "}
              {docker?.reason ?? docker?.error ? (
                <>Docker reported: <span className="mono">{docker.reason ?? docker.error}</span></>
              ) : (
                <>
                  Docker socket not detected — mount <span className="mono">/var/run/docker.sock</span> into the g7-monitor
                  service to manage containers here.
                </>
              )}
            </div>
          )}
        </div>
      </Card>

      <AlertSettings
        settings={stats?.settings ?? null}
        lastNotification={stats?.last_notification ?? null}
        notify={notify}
        onRefresh={onRefresh}
      />

      <Card variant="card" width="full">
        <CardHeader
          icon={<Power size={18} />}
          title="System power"
          subtitle="Reboot / shutdown is delayed by one second so this HTTP response reaches the browser first"
        />
        <div className="card-body">
          <div className="row">
            <Button
              size="small"
              variant="secondary"
              iconLeft={<RotateCcw size={14} />}
              disabled={busy}
              onClick={() => {
                setAck(false);
                setPowerAsk("reboot");
              }}
            >
              Reboot
            </Button>
            <Button
              size="small"
              variant="secondary"
              buttonType="destructive"
              iconLeft={<Power size={14} />}
              disabled={busy}
              onClick={() => {
                setAck(false);
                setPowerAsk("poweroff");
              }}
            >
              Shut down
            </Button>
            <div className="spacer" />
            <span className="small muted">Double confirmation required: open the dialog, then tick the acknowledgement.</span>
          </div>
          <Separator />
          <div className="small muted">The dashboard reconnects automatically once g7-monitor.service is back up.</div>
        </div>
      </Card>

      <ConfirmDialog
        open={pending !== null}
        title={pendingTitle(pending)}
        body={pendingBody(pending)}
        confirmLabel={pendingConfirmLabel(pending)}
        danger={pendingDanger(pending)}
        busy={busy}
        onConfirm={() => {
          if (pending?.kind === "service") void onAction(pending.verb, pending.unit);
          else if (pending?.kind === "process") void onAction("process_kill", String(pending.pid));
          else if (pending?.kind === "docker") void onAction(pending.verb, pending.id);
          setPending(null);
        }}
        onCancel={() => setPending(null)}
      />

      <ConfirmDialog
        open={powerAsk !== null}
        title={powerAsk === "reboot" ? "Reboot this machine?" : "Power off this machine?"}
        body={
          <div className="stack-tight">
            <div>
              <span className="mono">systemctl {powerAsk}</span> runs one second from now. Every SSH session, Samba share and
              this dashboard will drop.
            </div>
            <SwitchGroup variant="card">
              <SwitchItem
                label="I understand, this disconnects everything"
                description="Second confirmation step"
                checked={ack}
                onChange={(v) => setAck(v)}
              />
            </SwitchGroup>
          </div>
        }
        confirmLabel={powerAsk === "reboot" ? "Restart now" : "Power off now"}
        danger
        busy={busy}
        disabled={!ack}
        onConfirm={() => {
          if (powerAsk) void onAction(powerAsk);
          setPowerAsk(null);
          setAck(false);
        }}
        onCancel={() => {
          setPowerAsk(null);
          setAck(false);
        }}
      />

      {logsFor ? (
        <LogsDrawer
          unit={logsFor.unit}
          label={logsFor.label}
          maxLines={maxLines}
          notify={notify}
          onClose={() => setLogsFor(null)}
        />
      ) : null}
    </div>
  );
}
