import { useRef, useState } from "react";
import { Square } from "lucide-react";
import { api, asUiError, type ClientView, type UiError, type VersionView } from "../lib/api";
import { FORCE_AFTER_MS } from "../lib/client";
import { formatBytes, formatUptime } from "../lib/format";
import { useStore } from "../store";
import { Button, Sparkline, StatusDot } from "./ui";
import { blockFor } from "../lib/blocks";
import { BlockIcon } from "./BlockIcon";

/** Lunar clients the official launcher opened: SnLauncher shows their RAM and can close them. */
export function OfficialClients({
  clients,
  versions,
  now,
}: {
  clients: ClientView[];
  versions: VersionView[];
  now: number;
}) {
  if (clients.length === 0) return null;
  return (
    <section className="mt-8 flex flex-col gap-3" aria-label="Lunar oficial">
      <div>
        <h2 className="text-sm font-semibold">Abiertos desde Lunar Client</h2>
        <p className="text-xs text-text-secondary">
          Los abrió el launcher oficial: SnLauncher vigila su RAM y avisa, pero no les pone tope ni los reinicia.
        </p>
      </div>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(320px,1fr))] gap-4">
        {clients.map((c) => (
          <OfficialCard key={`${c.pid}-${c.started_at}`} client={c} now={now} loader={c.loader ?? versions.find((v) => v.id === c.version)?.loader} />
        ))}
      </div>
    </section>
  );
}

function OfficialCard({ client, now, loader }: { client: ClientView; now: number; loader?: string }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<UiError | null>(null);
  /** The last close found no window to ask, or Windows refused it. */
  const [unclosable, setUnclosable] = useState<"no_window" | "refused" | null>(null);
  /** When a close request was accepted: a client still open long after needs a forced close. */
  const asked = useRef<number | null>(null);
  const tone = client.level === "critical" ? "critical" : client.level === "warn" ? "warn" : "running";
  const ram = client.level === "critical" ? "RAM crítica" : client.level === "warn" ? "RAM alta" : null;

  const close = async (force: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const outcome = await api.stopOfficial(client.pid, client.started_at, force);
      setUnclosable(outcome === "no_window" || outcome === "refused" ? outcome : null);
      if (outcome === "closing") asked.current = Date.now();
    } catch (e) {
      setError(asUiError(e));
    } finally {
      setBusy(false);
      void useStore.getState().refresh();
    }
  };

  // Its window showed up since: closing it the normal way works now.
  const force =
    unclosable === "refused" ||
    (unclosable === "no_window" && !client.window) ||
    (asked.current !== null && now - asked.current > FORCE_AFTER_MS);

  return (
    <article className="flex flex-col gap-3 rounded-card border border-border bg-card/70 p-4 backdrop-blur-md">
      <header className="flex items-start gap-3">
        <BlockIcon src={blockFor(client.version, loader)} />
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-sm font-semibold">Lunar Client</h3>
          <p className="mt-0.5 text-xs text-text-secondary">
            <span className="font-mono">{client.version || "versión desconocida"}</span>
            {client.xmx_mb ? ` · ${Math.round((client.xmx_mb / 1024) * 10) / 10} GB asignados` : ""}
          </p>
        </div>
      </header>
      <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-text-secondary">
        <StatusDot tone={tone} />
        <span className="text-text-primary">Abierto</span>
        <span className={ram ? (tone === "critical" ? "text-state-critical" : "text-state-warn") : undefined}>
          · {formatBytes(client.private_bytes)}
          {ram && ` (${ram})`}
        </span>
        <span>· {formatUptime(now / 1000 - client.started_at)}</span>
        <span className="ml-auto">
          <Sparkline values={client.ram_history} tone={tone} />
        </span>
      </p>
      {error && (
        <p role="alert" className="text-xs text-state-critical">
          {error.message}
        </p>
      )}
      <div className="mt-auto flex gap-2">
        <Button variant="ghost" className="flex-1" disabled={busy} onClick={() => void close(false)}>
          <Square size={16} />
          Cerrar
        </Button>
        {force && (
          <Button variant="danger" disabled={busy} onClick={() => void close(true)}>
            Forzar cierre
          </Button>
        )}
      </div>
    </article>
  );
}
