import { useEffect, type ReactNode } from "react";

export function Metric({
  label,
  value,
  sub,
  accent,
}: {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  accent?: "primary" | "success" | "warning" | "danger";
}) {
  return (
    <div className="metric">
      <div className="metric-label">{label}</div>
      <div className={accent ? `metric-value metric-${accent}` : "metric-value"}>{value}</div>
      {sub ? <div className="metric-sub">{sub}</div> : null}
    </div>
  );
}

export function Bar({ pct, tone }: { pct: number | null | undefined; tone?: "success" | "warning" | "danger" }) {
  const value = pct == null || !isFinite(pct) ? 0 : Math.max(0, Math.min(100, pct));
  const auto = value >= 90 ? "danger" : value >= 75 ? "warning" : "success";
  return (
    <div className="bar" role="progressbar" aria-valuenow={Math.round(value)} aria-valuemin={0} aria-valuemax={100}>
      <div className={`bar-fill bar-${tone ?? auto}`} style={{ width: `${value}%` }} />
    </div>
  );
}

export function KeyValue({ k, v, title }: { k: string; v: ReactNode; title?: string }) {
  return (
    <div className="kv">
      <span className="kv-key">{k}</span>
      <span className="kv-val" title={title}>
        {v}
      </span>
    </div>
  );
}

/// Marks the document while a dialog is open so global shortcuts stay quiet.
export function useModalGuard(open: boolean): void {
  useEffect(() => {
    if (!open) return;
    const root = document.body;
    const had = root.dataset.modalOpen;
    root.dataset.modalOpen = "1";
    return () => {
      if (had === undefined) delete root.dataset.modalOpen;
      else root.dataset.modalOpen = had;
    };
  }, [open]);
}

export function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName.toLowerCase();
  return tag === "input" || tag === "textarea" || tag === "select" || tag === "option";
}
