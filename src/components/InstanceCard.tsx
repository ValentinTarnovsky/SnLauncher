import { FolderOpen, Loader2, Play, Settings2, Square, X } from "lucide-react";
import { api, asUiError, type ClientView, type InstanceView, type VersionView } from "../lib/api";
import { formatBytes, formatRamMb, formatUptime, loaderLabel, progressLabel } from "../lib/format";
import { useStore, type CardState } from "../store";
import { Button, IconButton, StatusDot } from "./ui";

/** A client this long without a window is not just starting any more. */
const NO_WINDOW_AFTER_S = 90;
/** Offer a forced close when Cerrar has not worked after this long. */
const FORCE_AFTER_MS = 20_000;

export function InstanceCard({
  inst,
  versions,
  lunarFound,
  now,
  onEdit,
}: {
  inst: InstanceView;
  versions: VersionView[];
  lunarFound: boolean;
  now: number;
  onEdit: () => void;
}) {
  const state: CardState = useStore((s) => s.cards[inst.id]) ?? { phase: "idle" };
  const { launch, stop, clearError, setError } = useStore.getState();
  const client = inst.clients[0];
  const running = Boolean(client);
  // A running client shows what it runs: an edit made since applies on the next launch.
  const shownVersion = client?.version ?? inst.version;
  const loader = versions.find((v) => v.id === shownVersion)?.loader ?? "";
  const uptime = client ? now / 1000 - client.started_at : 0;
  const stuck =
    running &&
    (state.noWindow ||
      (!client.window && uptime > NO_WINDOW_AFTER_S) ||
      (state.phase === "stopping" && state.stopAt !== undefined && now - state.stopAt > FORCE_AFTER_MS));

  const account = !inst.isolated
    ? "Cuenta activa de Lunar"
    : inst.account
      ? `Cuenta: ${inst.account}`
      : "Cuenta propia (la última que usó)";

  return (
    <article className="flex flex-col gap-3 rounded-card border border-border bg-card p-4">
      <header className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 className="truncate text-sm font-semibold">{inst.name}</h3>
          <p className="mt-0.5 text-xs text-text-secondary">
            <span className="font-mono">{shownVersion}</span> · {loaderLabel(loader)} · {formatRamMb(inst.ram_mb)}
          </p>
        </div>
        <div className="flex shrink-0">
          <IconButton
            label="Abrir carpeta"
            onClick={() => void api.openInstanceFolder(inst.id).catch((e) => setError(inst.id, asUiError(e)))}
          >
            <FolderOpen size={15} />
          </IconButton>
          <IconButton label="Editar instancia" onClick={onEdit}>
            <Settings2 size={15} />
          </IconButton>
        </div>
      </header>

      <div className="flex flex-wrap items-center gap-1.5 text-xs text-text-secondary">
        <span>{account}</span>
        {inst.isolated && (
          <span className="rounded-full border border-border px-2 py-0.5 text-[11px]">Carpeta propia</span>
        )}
      </div>

      <Status state={state} client={client} uptime={uptime} stuck={Boolean(stuck)} />

      {state.error && (
        <div role="alert" className="flex flex-col gap-2 rounded-btn border border-state-critical/40 bg-state-critical/5 p-2.5">
          <div className="flex items-start gap-2">
            <p className="flex-1 text-xs leading-relaxed text-state-critical">{state.error.message}</p>
            <button
              type="button"
              aria-label="Descartar error"
              onClick={() => clearError(inst.id)}
              className="text-text-secondary hover:text-text-primary"
            >
              <X size={13} />
            </button>
          </div>
          {state.error.code === "session_expired" && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => void api.openOfficialLauncher().catch((e) => setError(inst.id, asUiError(e)))}
            >
              Abrir Lunar Client
            </Button>
          )}
        </div>
      )}

      <div className="mt-auto flex gap-2">
        {state.phase === "launching" ? (
          <Button className="flex-1" disabled>
            <Loader2 size={16} className="animate-spin" />
            Preparando...
          </Button>
        ) : running ? (
          <>
            <Button
              variant="ghost"
              className="flex-1"
              disabled={state.phase === "stopping" && !stuck}
              onClick={() => client && void stop(inst.id, false, client.pid)}
            >
              {state.phase === "stopping" ? <Loader2 size={16} className="animate-spin" /> : <Square size={16} />}
              {state.phase === "stopping" ? "Cerrando..." : "Cerrar"}
            </Button>
            {stuck && (
              <Button variant="danger" onClick={() => client && void stop(inst.id, true, client.pid)}>
                Forzar cierre
              </Button>
            )}
          </>
        ) : (
          <Button className="flex-1" disabled={!lunarFound} onClick={() => void launch(inst.id)}>
            <Play size={16} />
            Jugar
          </Button>
        )}
      </div>
    </article>
  );
}

function Status({
  state,
  client,
  uptime,
  stuck,
}: {
  state: CardState;
  client: ClientView | undefined;
  uptime: number;
  stuck: boolean;
}) {
  if (state.phase === "launching") {
    const p = state.progress;
    const pct = p && p.total > 0 ? Math.round((p.done / p.total) * 100) : null;
    return (
      <div className="flex flex-col gap-1.5" aria-live="polite">
        <p className="truncate text-xs text-text-secondary">
          {p ? progressLabel(p.stage, p.done, p.total) : "Consultando a Lunar"}
        </p>
        <div className="h-1 overflow-hidden rounded-full bg-bg-secondary">
          <div
            className="h-full rounded-full bg-accent-violet transition-[width] duration-300"
            style={{ width: pct === null ? "30%" : `${pct}%` }}
          />
        </div>
      </div>
    );
  }
  if (client) {
    return (
      <p className="flex items-center gap-2 text-xs text-text-secondary">
        <StatusDot tone={stuck ? "warn" : "running"} />
        <span className="text-text-primary">{stuck ? "Sin ventana" : "Abierto"}</span>
        <span>· {formatBytes(client.private_bytes)}</span>
        <span>· {formatUptime(uptime)}</span>
      </p>
    );
  }
  return (
    <p className="flex items-center gap-2 text-xs text-text-secondary">
      <StatusDot tone="idle" />
      Cerrado
    </p>
  );
}
