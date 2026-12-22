// Small UI primitives in the SnAgentsOS look: Midnight tokens, gradient only on the primary
// button, color only for state.
import { useEffect, useId, useRef, type ButtonHTMLAttributes, type ReactNode } from "react";
import { X } from "lucide-react";
import { cn } from "../lib/cn";

type Variant = "primary" | "ghost" | "danger";

const base =
  "inline-flex items-center justify-center gap-2 rounded-btn font-medium transition-[transform,filter,background-color,border-color] duration-200 ease-out focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-violet focus-visible:ring-offset-2 focus-visible:ring-offset-bg-primary active:scale-[0.98] disabled:pointer-events-none disabled:opacity-50";

const variants: Record<Variant, string> = {
  primary:
    "text-white bg-[linear-gradient(135deg,var(--color-accent-violet),var(--color-accent-blue))] shadow-[0_8px_24px_-12px_rgba(99,102,241,0.6)] hover:brightness-110",
  ghost: "text-text-primary border border-border bg-transparent hover:bg-card hover:border-accent-violet/40",
  danger: "text-state-critical border border-border bg-transparent hover:bg-state-critical/10 hover:border-state-critical/50",
};

export function Button({
  variant = "primary",
  size = "md",
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant; size?: "sm" | "md" }) {
  return (
    <button
      type="button"
      className={cn(base, size === "sm" ? "h-9 px-3 text-sm" : "h-11 px-5 text-sm", variants[variant], className)}
      {...rest}
    />
  );
}

/** Icon-only button; `label` names it for screen readers and in its tooltip. */
export function IconButton({
  label,
  children,
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; children: ReactNode }) {
  return (
    <span className="group relative inline-flex">
      <button
        type="button"
        aria-label={label}
        className={cn(
          "inline-flex h-8 w-8 items-center justify-center rounded-btn text-text-secondary transition-colors hover:bg-bg-secondary hover:text-text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-violet disabled:pointer-events-none disabled:opacity-40",
          className,
        )}
        {...rest}
      >
        {children}
      </button>
      <span
        role="tooltip"
        className="pointer-events-none absolute top-full right-0 z-20 mt-1 whitespace-nowrap rounded-btn border border-border bg-bg-secondary px-2 py-1 text-xs text-text-primary opacity-0 transition-opacity delay-0 group-hover:opacity-100 group-hover:delay-[350ms]"
      >
        {label}
      </span>
    </span>
  );
}

export function Modal({
  open,
  onClose,
  title,
  children,
  footer,
  wide = false,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  wide?: boolean;
}) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);
  // The keyboard starts inside and goes back to where it was. What is behind is `inert` (see
  // App): a native modal <dialog> would block the window's own bar too.
  const box = useRef<HTMLDivElement>(null);
  const opener = useRef<Element | null>(null);
  const wasOpen = useRef(false);
  // Read while rendering: once this is on screen the focus has moved already.
  if (open && !wasOpen.current) opener.current = document.activeElement;
  wasOpen.current = open;
  useEffect(() => {
    if (!open) return;
    if (!box.current?.contains(document.activeElement)) box.current?.focus();
    return () => {
      const back = opener.current;
      if (back instanceof HTMLElement && back.isConnected) back.focus();
    };
  }, [open]);
  if (!open) return null;
  return (
    // Below the window's title bar (top-12): its drag and window buttons keep working.
    <div className="fixed inset-x-0 bottom-0 top-12 z-50 flex items-center justify-center p-6">
      <div className="absolute inset-0 bg-black/60" onClick={onClose} />
      <div
        ref={box}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className={cn(
          "outline-none relative z-10 flex max-h-[86vh] w-full flex-col overflow-hidden rounded-modal border border-border bg-card shadow-[0_20px_48px_-12px_rgba(0,0,0,0.6)]",
          wide ? "max-w-xl" : "max-w-md",
        )}
      >
        <div className="flex shrink-0 items-center justify-between border-b border-border px-5 py-3">
          <h2 className="text-sm font-semibold">{title}</h2>
          <button
            type="button"
            aria-label="Cerrar"
            onClick={onClose}
            className="text-text-secondary transition-colors hover:text-text-primary"
          >
            <X size={18} />
          </button>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">{children}</div>
        {footer && <div className="flex shrink-0 items-center gap-2 border-t border-border px-5 py-3">{footer}</div>}
      </div>
    </div>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-xs font-medium text-text-secondary">
        {label}
      </label>
      {children(id)}
      {hint && <p className="text-xs text-text-secondary">{hint}</p>}
    </div>
  );
}

export const inputClass =
  "h-9 w-full rounded-btn border border-border bg-bg-secondary px-3 text-sm text-text-primary outline-none transition-colors focus:border-accent-violet/60 disabled:opacity-50";

export function Toggle({
  checked,
  onChange,
  label,
  description,
  disabled = false,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
  description?: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className="flex w-full items-start gap-3 rounded-btn text-left disabled:opacity-60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-violet"
    >
      <span
        className={cn(
          "mt-0.5 inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
          checked ? "border-accent-violet bg-accent-violet/80" : "border-border bg-bg-secondary",
        )}
      >
        <span
          className={cn(
            "h-3.5 w-3.5 rounded-full bg-white transition-transform",
            checked ? "translate-x-[18px]" : "translate-x-[2px]",
          )}
        />
      </span>
      <span className="flex flex-col gap-0.5">
        <span className="text-sm text-text-primary">{label}</span>
        {description && <span className="text-xs text-text-secondary">{description}</span>}
      </span>
    </button>
  );
}

/** State dot: color plus a text label, never color alone. */
export function StatusDot({ tone }: { tone: "running" | "warn" | "critical" | "idle" }) {
  const color = {
    running: "bg-state-running",
    warn: "bg-state-warn",
    critical: "bg-state-critical",
    idle: "bg-state-idle",
  }[tone];
  return <span aria-hidden className={cn("inline-block h-2 w-2 shrink-0 rounded-full", color)} />;
}

/** A small line of a client's RAM over the last minutes (values in MB, oldest first). */
export function Sparkline({
  values,
  tone = "running",
  width = 72,
  height = 18,
}: {
  values: number[];
  tone?: "running" | "warn" | "critical";
  width?: number;
  height?: number;
}) {
  if (values.length < 2) return null;
  const max = Math.max(...values);
  const min = Math.min(...values);
  const span = Math.max(1, max - min);
  const step = width / (values.length - 1);
  const points = values
    .map((v, i) => `${(i * step).toFixed(1)},${(height - 1 - ((v - min) / span) * (height - 2)).toFixed(1)}`)
    .join(" ");
  const color = {
    running: "var(--color-accent-blue)",
    warn: "var(--color-state-warn)",
    critical: "var(--color-state-critical)",
  }[tone];
  return (
    <svg width={width} height={height} viewBox={`0 0 ${width} ${height}`} aria-hidden className="shrink-0">
      <polyline points={points} fill="none" stroke={color} strokeWidth={1.5} strokeLinejoin="round" />
    </svg>
  );
}
