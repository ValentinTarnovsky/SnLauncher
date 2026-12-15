import { LayoutGrid, Loader2, Play, Settings2, Square, X } from "lucide-react";
import type { InstanceView, PresetView } from "../lib/api";
import { formatBytes, formatRamMb, progressLabel, slotsSummary } from "../lib/format";
import { useStore, type CardState, type PresetState } from "../store";
import { Button, IconButton, StatusDot } from "./ui";
import { presetBlock } from "../lib/blocks";
import { BlockIcon } from "./BlockIcon";

/** A client this long without a window is not just starting any more. */
const NO_WINDOW_AFTER_S = 90;
/** Offer a forced close when a close has not worked after this long. */
const FORCE_AFTER_MS = 20_000;

/** A multi-open preset: its clients in slot order, and "Abrir todo" / "Cerrar todo". */
export function PresetCard({
  preset,
  instances,
  lunarFound,
  now,
  onEdit,
}: {
  preset: PresetView;
  /** Every instance; the preset's own are picked by id. */
  instances: InstanceView[];
  lunarFound: boolean;
  now: number;
  onEdit: () => void;
}) {
  const state: PresetState = useStore((s) => s.presets[preset.id]) ?? {};
  const cards = useStore((s) => s.cards);
  const { runPreset, stopPreset, arrangePreset, clearPresetError } = useStore.getState();
  const rows = preset.instance_ids.map((id, k) => ({
    id,
    slot: preset.slots[k] as PresetView["slots"][number] | undefined,
    inst: instances.find((i) => i.id === id),
    card: cards[id] ?? ({ phase: "idle" } as CardState),
  }));
  // A client whose slot was removed while it was open stays listed (and closable) until it
  // closes.
  const leftover = instances
    .filter((i) => i.preset === preset.id && i.clients.length > 0 && !preset.instance_ids.includes(i.id))
    .map((i) => ({ id: i.id, slot: undefined, inst: i, card: cards[i.id] ?? ({ phase: "idle" } as CardState) }));
  const open = rows.filter((r) => (r.inst?.clients.length ?? 0) > 0).length + leftover.length;
  const slotsOpen = open - leftover.length;
  const starting = rows.some((r) => r.card.phase === "launching");
  const busy = state.busy !== undefined;

  return (
    <article className="flex flex-col gap-3 rounded-card border border-border bg-card/70 p-4 backdrop-blur-md">
      <header className="flex items-start justify-between gap-3">
        <BlockIcon src={presetBlock} />
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-sm font-semibold">{preset.name}</h3>
          <p className="mt-0.5 text-xs text-text-secondary">
            <span className="font-mono">{slotsSummary(preset.slots.map((s) => s.version))}</span>
            {preset.server && (
              <>
                {" "}
                · entra a <span className="font-mono">{preset.server}</span>
              </>
            )}
          </p>
        </div>
        <div className="flex shrink-0">
          {open >= 2 && (
            <IconButton
              label="Acomodar ventanas en grilla"
              disabled={busy}
              onClick={() => void arrangePreset(preset.id)}
            >
              <LayoutGrid size={15} />
            </IconButton>
          )}
          <IconButton label="Editar preset" onClick={onEdit}>
            <Settings2 size={15} />
          </IconButton>
        </div>
      </header>

      <ul className="flex flex-col gap-1.5">
        {rows.map((r, k) => (
          <SlotRow key={r.id} n={k + 1} row={r} now={now} />
        ))}
        {leftover.map((r) => (
          <SlotRow key={r.id} n={null} row={r} now={now} />
        ))}
      </ul>

      {state.error && (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-btn border border-state-critical/40 bg-state-critical/5 p-2.5"
        >
          <p className="flex-1 text-xs leading-relaxed text-state-critical">{state.error.message}</p>
          <button
            type="button"
            aria-label="Descartar error"
            onClick={() => clearPresetError(preset.id)}
            className="text-text-secondary hover:text-text-primary"
          >
            <X size={13} />
          </button>
        </div>
      )}

      <div className="mt-auto flex gap-2">
        {slotsOpen < rows.length && (
          <Button
            className="flex-1"
            disabled={!lunarFound || busy || starting}
            onClick={() => void runPreset(preset.id)}
          >
            {state.busy === "running" || starting ? <Loader2 size={16} className="animate-spin" /> : <Play size={16} />}
            {state.busy === "running" || starting
              ? "Abriendo..."
              : slotsOpen > 0
                ? "Abrir los que faltan"
                : "Abrir todo"}
          </Button>
        )}
        {open > 0 && (
          <Button
            variant="ghost"
            className={slotsOpen === rows.length ? "flex-1" : undefined}
            disabled={busy}
            onClick={() => void stopPreset(preset.id, false)}
          >
            {state.busy === "stopping" ? <Loader2 size={16} className="animate-spin" /> : <Square size={16} />}
            Cerrar todo
          </Button>
        )}
      </div>
    </article>
  );
}

function SlotRow({
  n,
  row,
  now,
}: {
  /** Its place in the preset; `null` for a client whose slot was removed. */
  n: number | null;
  row: { id: string; slot: PresetView["slots"][number] | undefined; inst: InstanceView | undefined; card: CardState };
  now: number;
}) {
  const { stop, clearError } = useStore.getState();
  const client = row.inst?.clients[0];
  const version = client?.version ?? row.slot?.version ?? row.inst?.version ?? "";
  const account = row.slot?.account ?? row.inst?.account ?? "cuenta propia";
  const uptime = client ? now / 1000 - client.started_at : 0;
  const stuck =
    Boolean(client) &&
    (row.card.noWindow ||
      (!client?.window && uptime > NO_WINDOW_AFTER_S) ||
      (row.card.phase === "stopping" && row.card.stopAt !== undefined && now - row.card.stopAt > FORCE_AFTER_MS));
  let tone: "running" | "warn" | "critical" | "idle" = "idle";
  let status: string;
  if (row.card.phase === "launching" || row.card.phase === "restarting") {
    const p = row.card.progress;
    status = p ? progressLabel(p.stage, p.done, p.total) : "Preparando";
  } else if (client) {
    const stuck = !client.window && uptime > NO_WINDOW_AFTER_S;
    tone = client.level === "critical" ? "critical" : client.level === "warn" || stuck ? "warn" : "running";
    status =
      row.card.phase === "stopping"
        ? "Cerrando"
        : !client.window
          ? stuck
            ? "Sin ventana"
            : "Arrancando"
          : formatBytes(client.private_bytes);
  } else {
    status = "Cerrado";
  }
  return (
    <li className="flex flex-col gap-1">
      <div className="flex items-center gap-2 text-xs text-text-secondary">
        <StatusDot tone={tone} />
        <span className="w-4 shrink-0 text-right font-mono">{n ?? "-"}</span>
        <span className="font-mono text-text-primary">{version}</span>
        <span className="min-w-0 truncate">{account}</span>
        <span className="shrink-0">· {formatRamMb(row.slot?.ram_mb ?? row.inst?.ram_mb ?? 0)}</span>
        <span className="ml-auto shrink-0 truncate" aria-live="polite">
          {status}
        </span>
        {client && stuck ? (
          <button
            type="button"
            className="shrink-0 rounded-btn border border-border px-1.5 py-0.5 text-[11px] text-state-critical hover:bg-state-critical/10"
            onClick={() => void stop(row.id, true, client.pid)}
          >
            Forzar
          </button>
        ) : (
          client &&
          row.card.phase !== "stopping" && (
            <IconButton
              label="Cerrar este cliente"
              className="h-6 w-6"
              onClick={() => void stop(row.id, false, client.pid)}
            >
              <Square size={12} />
            </IconButton>
          )
        )}
      </div>
      {row.card.error && (
        <p role="alert" className="flex items-start gap-1 pl-8 text-xs text-state-critical">
          <span className="flex-1">{row.card.error.message}</span>
          <button type="button" aria-label="Descartar error" onClick={() => clearError(row.id)}>
            <X size={12} />
          </button>
        </p>
      )}
    </li>
  );
}
