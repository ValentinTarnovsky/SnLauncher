import { useEffect, useRef, useState } from "react";
import { Trash2 } from "lucide-react";
import type { AppView, InstanceDraft, InstanceView, UiError } from "../lib/api";
import { rebase } from "../lib/draft";
import { formatRamMb } from "../lib/format";
import { useStore } from "../store";
import { isListed, VersionSelect } from "./VersionSelect";
import { Button, Field, inputClass, Modal, Toggle } from "./ui";

const MIN_RAM_MB = 1024;
const MAX_RAM_MB = 32768;
const STEP_MB = 512;

const SIZES = [
  [854, 480],
  [1280, 720],
  [1600, 900],
  [1920, 1080],
] as const;

function maxRamOf(view: AppView): number {
  return Math.max(MIN_RAM_MB, Math.min(MAX_RAM_MB, Math.floor(view.total_ram_mb / STEP_MB) * STEP_MB));
}

function draftOf(inst: InstanceView | null, view: AppView): InstanceDraft {
  if (inst) {
    return {
      name: inst.name,
      version: inst.version,
      ram_mb: inst.ram_mb,
      isolated: inst.isolated,
      account: inst.account,
      width: inst.width,
      height: inst.height,
      server: inst.server,
    };
  }
  return {
    name: "",
    version: view.versions.find((v) => v.id === "1.21.11")?.id ?? view.versions[0]?.id ?? "",
    ram_mb: Math.min(4096, maxRamOf(view)),
    isolated: true,
    account: null,
    width: 1280,
    height: 720,
    server: null,
  };
}

/** Create (no `inst`) or edit an instance. */
export function InstanceDialog({
  open,
  inst,
  gone,
  view,
  onClose,
}: {
  open: boolean;
  inst: InstanceView | null;
  /** The instance being edited no longer exists (deleted elsewhere). */
  gone: boolean;
  view: AppView;
  onClose: () => void;
}) {
  const { save, remove } = useStore.getState();
  const [draft, setDraft] = useState<InstanceDraft>(() => draftOf(inst, view));
  const [error, setError] = useState<UiError | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  /** The instance as this editor last read it, and whether it changed since the editor opened. */
  const base = useRef<{ rev: number; draft: InstanceDraft } | null>(null);
  const [changed, setChanged] = useState(false);

  // Filled when the dialog opens. Later refreshes of `view` never wipe what is being typed: only
  // a change made somewhere else (`snl ram`, say) moves the fields that were not touched.
  const rev = inst?.rev ?? 0;
  useEffect(() => {
    if (!open) {
      base.current = null;
      return;
    }
    const read = base.current;
    if (read && read.rev === rev) return;
    const now = draftOf(inst, view);
    base.current = { rev, draft: now };
    if (read) {
      setDraft((d) => rebase(d, read.draft, now));
      setChanged(true);
      return;
    }
    setDraft(now);
    setError(null);
    setConfirmDelete(false);
    setChanged(false);
  }, [open, inst?.uid, rev]);

  const maxRam = maxRamOf(view);
  const running = (inst?.clients.length ?? 0) > 0;
  const set = (p: Partial<InstanceDraft>) => setDraft((d) => ({ ...d, ...p }));
  const sizeKey = `${draft.width}x${draft.height}`;
  const listed = isListed(view.versions, draft.version);
  const knownSize = SIZES.some(([w, h]) => `${w}x${h}` === sizeKey);

  // Enter in a field submits the form too: one save at a time, never while deleting.
  const inFlight = useRef(false);
  const submit = async () => {
    if (inFlight.current || confirmDelete || gone || !listed) return;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    try {
      await save(
        {
          ...draft,
          name: draft.name.trim(),
          account: draft.isolated ? draft.account : null,
          server: draft.server?.trim() || null,
        },
        inst ? { id: inst.id, uid: inst.uid, rev: base.current?.rev ?? inst.rev } : undefined,
      );
      onClose();
    } catch (e) {
      setError(e as UiError);
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };

  const doDelete = async () => {
    if (!inst || inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    try {
      await remove(inst.id, inst.uid);
      onClose();
    } catch (e) {
      setError(e as UiError);
      setConfirmDelete(false);
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      // While a save or delete runs the editor stays: its result belongs to this editor.
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      title={inst ? "Editar instancia" : "Nueva instancia"}
      footer={
        confirmDelete ? (
          <>
            <p className="flex-1 text-xs text-text-secondary">
              Se borra toda la carpeta de la instancia: sus logs y, si alguna vez tuvo carpeta propia, sus
              opciones, servers y mods. Los archivos y mods de Lunar no se tocan.
            </p>
            <Button variant="ghost" size="sm" onClick={() => setConfirmDelete(false)} disabled={busy}>
              Cancelar
            </Button>
            <Button variant="danger" size="sm" onClick={() => void doDelete()} disabled={busy}>
              Borrar
            </Button>
          </>
        ) : (
          <>
            {inst && (
              <Button
                variant="danger"
                size="sm"
                onClick={() => setConfirmDelete(true)}
                disabled={busy || running || gone}
              >
                <Trash2 size={16} />
                Borrar
              </Button>
            )}
            <span className="flex-1" />
            <Button variant="ghost" size="sm" onClick={onClose} disabled={busy}>
              Cancelar
            </Button>
            <Button size="sm" onClick={() => void submit()} disabled={busy || gone || !listed || !draft.name.trim()}>
              {inst ? "Guardar" : "Crear"}
            </Button>
          </>
        )
      }
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label="Nombre">
          {(id) => (
            <input
              id={id}
              className={inputClass}
              value={draft.name}
              maxLength={40}
              autoFocus
              placeholder="Test Gens"
              onChange={(e) => set({ name: e.target.value })}
            />
          )}
        </Field>

        <Field label="Versión" hint={listed ? undefined : `Lunar ya no ofrece la ${draft.version}: elegí otra versión.`}>
          {(id) => (
            <VersionSelect id={id} versions={view.versions} value={draft.version} onChange={(version) => set({ version })} />
          )}
        </Field>

        <Field
          label={`RAM: ${formatRamMb(draft.ram_mb)}`}
          hint={`Tu PC tiene ${formatRamMb(view.total_ram_mb)}. Para la mayoría de los servers alcanza con 3 a 6 GB.`}
        >
          {(id) => (
            <input
              id={id}
              type="range"
              min={MIN_RAM_MB}
              max={maxRam}
              step={STEP_MB}
              value={Math.min(draft.ram_mb, maxRam)}
              onChange={(e) => set({ ram_mb: Number(e.target.value) })}
              className="w-full accent-accent-violet"
            />
          )}
        </Field>

        <Toggle
          checked={draft.isolated}
          onChange={(isolated) => set({ isolated })}
          label="Carpeta propia"
          description="Opciones, servers, mods y cuenta propios. Apagado usa las carpetas, mods y cuenta activa de Lunar."
        />

        {draft.isolated && (
          <Field
            label="Cuenta"
            hint={
              draft.account
                ? "Arranca siempre con esta cuenta."
                : "Arranca con la última cuenta que usó (la cambiás dentro del juego)."
            }
          >
            {(id) => (
              <select
                id={id}
                className={inputClass}
                value={draft.account ?? ""}
                onChange={(e) => set({ account: e.target.value || null })}
              >
                <option value="">Sin fijar</option>
                {view.lunar.accounts.map((a) => (
                  <option key={a.local_id} value={a.name}>
                    {a.name}
                    {a.expired ? " (sesión vencida)" : ""}
                  </option>
                ))}
                {draft.account && !view.lunar.accounts.some((a) => a.name === draft.account) && (
                  <option value={draft.account}>{draft.account} (no está en Lunar)</option>
                )}
              </select>
            )}
          </Field>
        )}

        <Field label="Server" hint="Opcional. Entra directo ahí al abrir, por ejemplo play.miserver.net o 127.0.0.1:25565.">
          {(id) => (
            <input
              id={id}
              className={inputClass}
              value={draft.server ?? ""}
              maxLength={260}
              placeholder="Sin server"
              onChange={(e) => set({ server: e.target.value })}
            />
          )}
        </Field>

        <Field label="Ventana">
          {(id) => (
            <select
              id={id}
              className={inputClass}
              value={sizeKey}
              onChange={(e) => {
                const [w, h] = e.target.value.split("x").map(Number);
                set({ width: w, height: h });
              }}
            >
              {SIZES.map(([w, h]) => (
                <option key={`${w}x${h}`} value={`${w}x${h}`}>
                  {w} x {h}
                </option>
              ))}
              {!knownSize && (
                <option value={sizeKey}>
                  {draft.width} x {draft.height}
                </option>
              )}
            </select>
          )}
        </Field>

        {gone && (
          <p role="alert" className="text-xs text-state-critical">
            Esta instancia se borró desde otra ventana o desde la terminal.
          </p>
        )}
        {changed && !gone && (
          <p className="text-xs text-state-warn">
            La instancia cambió mientras la editabas: lo que no tocaste ya muestra los valores nuevos.
          </p>
        )}
        {running && (
          <p className="text-xs text-text-secondary">
            Está abierta: los cambios se aplican la próxima vez que la abras, y para borrarla primero cerrala.
          </p>
        )}
        {error && (
          <p role="alert" className="text-xs text-state-critical">
            {error.message}
          </p>
        )}
        <button type="submit" hidden />
      </form>
    </Modal>
  );
}
