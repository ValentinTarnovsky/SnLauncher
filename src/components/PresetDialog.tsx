import { useEffect, useRef, useState } from "react";
import { Plus, Trash2, X } from "lucide-react";
import type { AppView, PresetDraft, PresetSlot, PresetView, UiError } from "../lib/api";
import { formatRamMb } from "../lib/format";
import { useStore } from "../store";
import { isListed, VersionSelect } from "./VersionSelect";
import { Button, Field, inputClass, Modal } from "./ui";

const MAX_SLOTS = 12;
const RAM_STEPS = [1024, 1536, 2048, 3072, 4096, 6144, 8192, 12288, 16384];

function defaultSlot(view: AppView): PresetSlot {
  return {
    key: 0,
    version: view.versions.find((v) => v.id === "1.21.11")?.id ?? view.versions[0]?.id ?? "",
    account: null,
    ram_mb: 2048,
  };
}

function draftOf(p: PresetView | null, view: AppView): PresetDraft {
  if (p) return { name: p.name, server: p.server, slots: p.slots.map((s) => ({ ...s })) };
  const slot = defaultSlot(view);
  return { name: "", server: null, slots: [slot, { ...slot }] };
}

/** Create (no `preset`) or edit a multi-open preset. */
export function PresetDialog({
  open,
  preset,
  gone,
  view,
  onClose,
}: {
  open: boolean;
  preset: PresetView | null;
  gone: boolean;
  view: AppView;
  onClose: () => void;
}) {
  const { savePreset, removePreset } = useStore.getState();
  const [draft, setDraft] = useState<PresetDraft>(() => draftOf(preset, view));
  const [error, setError] = useState<UiError | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  /** Saving drops slots that already have a folder: asked once before it goes. */
  const [confirmDrop, setConfirmDrop] = useState(false);

  useEffect(() => {
    if (open) {
      setDraft(draftOf(preset, view));
      setError(null);
      setConfirmDelete(false);
      setConfirmDrop(false);
    }
    // Only when the dialog opens: later refreshes of `view` must not wipe what is being typed.
  }, [open, preset?.uid]);

  // Also a client of a slot removed earlier that is still open.
  const anyOpen = preset ? view.instances.some((i) => i.preset === preset.id && i.clients.length > 0) : false;
  const totalRam = draft.slots.reduce((sum, s) => sum + s.ram_mb, 0);
  const unlisted = [...new Set(draft.slots.map((s) => s.version).filter((v) => !isListed(view.versions, v)))];
  const tooMuch = totalRam > view.total_ram_mb;
  const setSlot = (k: number, p: Partial<PresetSlot>) =>
    setDraft((d) => ({ ...d, slots: d.slots.map((s, i) => (i === k ? { ...s, ...p } : s)) }));

  const inFlight = useRef(false);
  const run = async (f: () => Promise<void>) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    try {
      await f();
      onClose();
    } catch (e) {
      setError(e as UiError);
      setConfirmDelete(false);
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };
  const dropped = preset ? preset.slots.filter((s) => !draft.slots.some((d) => d.key === s.key)).length : 0;
  const submit = (confirmed = false) => {
    if (confirmDelete || gone || unlisted.length > 0) return;
    if (dropped > 0 && !confirmed) {
      setConfirmDrop(true);
      return;
    }
    setConfirmDrop(false);
    const server = draft.server?.trim() || null;
    void run(() =>
      savePreset({ ...draft, name: draft.name.trim(), server }, preset ? { id: preset.id, uid: preset.uid } : undefined),
    );
  };

  return (
    <Modal
      open={open}
      wide
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      title={preset ? "Editar preset" : "Nuevo preset"}
      footer={
        confirmDrop ? (
          <>
            <p className="flex-1 text-xs text-text-secondary">
              {dropped === 1 ? "Quitaste un cliente: se borra su carpeta" : `Quitaste ${dropped} clientes: se borran sus carpetas`}{" "}
              (opciones, servers, mods y logs). Si está abierto, se borra cuando lo cierres.
            </p>
            <Button variant="ghost" size="sm" onClick={() => setConfirmDrop(false)} disabled={busy}>
              Volver
            </Button>
            <Button variant="danger" size="sm" onClick={() => submit(true)} disabled={busy}>
              Guardar igual
            </Button>
          </>
        ) : confirmDelete ? (
          <>
            <p className="flex-1 text-xs text-text-secondary">
              Se borran el preset y las carpetas de sus clientes (opciones, servers y mods de cada uno). Los archivos de
              Lunar no se tocan.
            </p>
            <Button variant="ghost" size="sm" onClick={() => setConfirmDelete(false)} disabled={busy}>
              Cancelar
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={busy}
              onClick={() => preset && void run(() => removePreset(preset.id, preset.uid))}
            >
              Borrar
            </Button>
          </>
        ) : (
          <>
            {preset && (
              <Button variant="danger" size="sm" onClick={() => setConfirmDelete(true)} disabled={busy || anyOpen || gone}>
                <Trash2 size={16} />
                Borrar
              </Button>
            )}
            <span className="flex-1" />
            <Button variant="ghost" size="sm" onClick={onClose} disabled={busy}>
              Cancelar
            </Button>
            <Button
              size="sm"
              onClick={() => submit()}
              disabled={busy || gone || unlisted.length > 0 || !draft.name.trim() || draft.slots.length === 0}
            >
              {preset ? "Guardar" : "Crear"}
            </Button>
          </>
        )
      }
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <Field label="Nombre">
          {(id) => (
            <input
              id={id}
              className={inputClass}
              value={draft.name}
              maxLength={37}
              autoFocus
              placeholder="Test Gens"
              onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
            />
          )}
        </Field>

        <Field label="Server" hint="Opcional. Todos los clientes entran directo ahí, por ejemplo play.miserver.net o 127.0.0.1:25565.">
          {(id) => (
            <input
              id={id}
              className={inputClass}
              value={draft.server ?? ""}
              maxLength={260}
              placeholder="Sin server"
              onChange={(e) => setDraft((d) => ({ ...d, server: e.target.value }))}
            />
          )}
        </Field>

        <div className="flex flex-col gap-2">
          <p className="text-xs font-medium text-text-secondary">Clientes</p>
          {draft.slots.map((s, k) => (
            <div key={s.key || `new-${k}`} className="flex items-center gap-2">
              <span className="w-4 shrink-0 text-right font-mono text-xs text-text-secondary">{k + 1}</span>
              <div className="min-w-0 flex-[1.2]">
              <VersionSelect
                label={`Versión del cliente ${k + 1}`}
                versions={view.versions}
                value={s.version}
                onChange={(version) => setSlot(k, { version })}
              />
              </div>
              <div className="min-w-0 flex-1">
              <select
                aria-label={`Cuenta del cliente ${k + 1}`}
                className={inputClass}
                value={s.account ?? ""}
                onChange={(e) => setSlot(k, { account: e.target.value || null })}
              >
                <option value="">La última que usó</option>
                {view.lunar.accounts.map((a) => (
                  <option key={a.local_id} value={a.name}>
                    {a.name}
                    {a.expired ? " (vencida)" : ""}
                  </option>
                ))}
                {s.account && !view.lunar.accounts.some((a) => a.name === s.account) && (
                  <option value={s.account}>{s.account} (no está en Lunar)</option>
                )}
              </select>
              </div>
              <div className="w-24 shrink-0">
              <select
                aria-label={`RAM del cliente ${k + 1}`}
                className={inputClass}
                value={s.ram_mb}
                onChange={(e) => setSlot(k, { ram_mb: Number(e.target.value) })}
              >
                {[...new Set([...RAM_STEPS, s.ram_mb])]
                  .filter((mb) => mb <= Math.max(1024, view.total_ram_mb) || mb === s.ram_mb)
                  .sort((a, b) => a - b)
                  .map((mb) => (
                    <option key={mb} value={mb}>
                      {formatRamMb(mb)}
                    </option>
                  ))}
              </select>
              </div>
              <button
                type="button"
                aria-label={`Quitar el cliente ${k + 1}`}
                disabled={draft.slots.length <= 1}
                onClick={() => setDraft((d) => ({ ...d, slots: d.slots.filter((_, i) => i !== k) }))}
                className="shrink-0 text-text-secondary hover:text-text-primary disabled:opacity-30"
              >
                <X size={15} />
              </button>
            </div>
          ))}
          <div className="flex items-center gap-3">
            <Button
              variant="ghost"
              size="sm"
              disabled={draft.slots.length >= MAX_SLOTS}
              onClick={() =>
                setDraft((d) => ({ ...d, slots: [...d.slots, { ...(d.slots[d.slots.length - 1] ?? defaultSlot(view)), key: 0, account: null }] }))
              }
            >
              <Plus size={15} />
              Agregar cliente
            </Button>
            <p className={`text-xs ${tooMuch ? "text-state-critical" : "text-text-secondary"}`}>
              Entre todos: {formatRamMb(totalRam)} de {formatRamMb(view.total_ram_mb)}
            </p>
          </div>
          {unlisted.length > 0 && (
            <p role="alert" className="text-xs text-state-critical">
              Lunar ya no ofrece la {unlisted.join(" ni la ")}: elegí otra versión para esos clientes.
            </p>
          )}
          <p className="text-xs text-text-secondary">
            Cada cliente tiene su carpeta propia (opciones, servers, mods y cuenta), que se mantiene de una vez a la otra.
          </p>
        </div>

        {gone && (
          <p role="alert" className="text-xs text-state-critical">
            Este preset se borró desde otra ventana o desde la terminal.
          </p>
        )}
        {anyOpen && (
          <p className="text-xs text-text-secondary">
            Hay clientes abiertos: los cambios se aplican la próxima vez que los abras, y para borrar el preset primero cerralos.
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
