import { useEffect, useState } from "react";
import { Plus } from "lucide-react";
import { InstanceCard } from "./components/InstanceCard";
import { InstanceDialog } from "./components/InstanceDialog";
import { ModsDialog } from "./components/ModsDialog";
import { OfficialClients } from "./components/OfficialClients";
import { PresetCard } from "./components/PresetCard";
import { PresetDialog } from "./components/PresetDialog";
import { SettingsDialog } from "./components/SettingsDialog";
import { TopBar } from "./components/TopBar";
import { UpdateBanner } from "./components/UpdateBanner";
import { Button } from "./components/ui";
import { api, type InstanceView, type PresetView } from "./lib/api";
import { useStore } from "./store";
import night from "./assets/mc/fondo-noche.webp";

/** How often the process list (RAM, open or closed) is read while the window is visible. */
const POLL_MS = 3000;

export default function App() {
  const view = useStore((s) => s.view);
  const loadError = useStore((s) => s.loadError);
  const [now, setNow] = useState(() => Date.now());
  const [dialog, setDialog] = useState<{ open: boolean; inst: InstanceView | null }>({ open: false, inst: null });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [modsFor, setModsFor] = useState<{ id: string; uid: string } | null>(null);
  const [presetDialog, setPresetDialog] = useState<{ open: boolean; preset: PresetView | null }>({
    open: false,
    preset: null,
  });

  useEffect(() => {
    const { refresh, poll, onProgress, onFinished } = useStore.getState();
    const unlisten = api.onLaunchProgress(onProgress);
    const unlistenFinished = api.onLaunchFinished(onFinished);
    // Listening first: a launch that ends between the first read and the events is not missed.
    void Promise.allSettled([unlisten, unlistenFinished]).then(refresh);
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        setNow(Date.now());
        void poll();
      }
    }, POLL_MS);
    return () => {
      window.clearInterval(timer);
      void unlisten.then((f) => f());
      void unlistenFinished.then((f) => f());
    };
  }, []);

  // The dialog edits a fresh copy of the instance it opened with (same uid, never a newer
  // instance that reused its id); `gone` when it no longer exists.
  const fresh = dialog.inst
    ? view?.instances.find((i) => i.uid === dialog.inst?.uid && i.id === dialog.inst?.id)
    : undefined;
  const editing = dialog.inst ? (fresh ?? dialog.inst) : null;
  const gone = Boolean(dialog.inst && view && !fresh);
  const freshPreset = presetDialog.preset
    ? view?.presets.find((p) => p.uid === presetDialog.preset?.uid && p.id === presetDialog.preset?.id)
    : undefined;
  const editingPreset = presetDialog.preset ? (freshPreset ?? presetDialog.preset) : null;
  const presetGone = Boolean(presetDialog.preset && view && !freshPreset);
  // Gone from the list: its dialog closes, and nothing stays locked behind it.
  const modsInst = view?.instances.find((i) => i.id === modsFor?.id && i.uid === modsFor.uid) ?? null;
  const dialogOpen = dialog.open || settingsOpen || modsInst !== null || presetDialog.open;
  // A preset's clients show under their preset, not as instances of their own.
  const own = view?.instances.filter((i) => !i.preset) ?? [];

  return (
    <div className="relative isolate flex h-full flex-col">
      {/* The Minecraft touch: a calm night landscape behind everything, dimmed for reading. */}
      <img
        src={night}
        alt=""
        aria-hidden
        draggable={false}
        className="pointer-events-none absolute inset-0 -z-10 h-full w-full select-none object-cover opacity-90"
      />
      <div className="pointer-events-none absolute inset-0 -z-10 bg-gradient-to-b from-bg-primary/25 via-bg-primary/45 to-bg-primary/85" />
      <TopBar
        view={view}
        onNew={() => setDialog({ open: true, inst: null })}
        onSettings={() => setSettingsOpen(true)}
        locked={dialogOpen}
      />
      {/* Out of reach of Tab and screen readers behind a dialog; the window's bar stays. */}
      <div inert={dialogOpen} className="flex min-h-0 flex-1 flex-col">
        <UpdateBanner />
        <main className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
          {loadError && (
            <p role="alert" className="mb-4 text-sm text-state-critical">
              {loadError}
            </p>
          )}
          {view && !view.lunar.found && (
            <div className="mb-4 rounded-card border border-state-critical/40 bg-state-critical/5 px-4 py-3 text-sm">
              No encontré Lunar Client en esta PC. Instalalo y abrilo una vez: SnLauncher usa sus archivos para jugar.
            </div>
          )}
          {view && own.length === 0 && (
            <div className="mx-auto mt-20 flex max-w-sm flex-col items-center gap-3 text-center">
              <p className="text-sm text-text-secondary">
                No hay instancias. Una instancia es una forma de abrir una versión con su RAM, su cuenta y sus mods.
              </p>
              <Button onClick={() => setDialog({ open: true, inst: null })}>
                <Plus size={16} />
                Crear instancia
              </Button>
            </div>
          )}
          {view && own.length > 0 && (
            <div className="grid grid-cols-[repeat(auto-fill,minmax(320px,1fr))] gap-4">
              {own.map((inst) => (
                <InstanceCard
                  key={inst.id}
                  inst={inst}
                  versions={view.versions}
                  lunarFound={view.lunar.found}
                  now={now}
                  onEdit={() => setDialog({ open: true, inst })}
                  onMods={() => setModsFor({ id: inst.id, uid: inst.uid })}
                />
              ))}
            </div>
          )}
          {view && (
            <section className="mt-8 flex flex-col gap-3" aria-label="Multi-apertura">
              <div className="flex items-center justify-between gap-3">
                <div>
                  <h2 className="text-sm font-semibold">Multi-apertura</h2>
                  <p className="text-xs text-text-secondary">
                    Varios clientes de una, cada uno con su versión y su cuenta, acomodados en grilla.
                  </p>
                </div>
                <Button variant="ghost" size="sm" onClick={() => setPresetDialog({ open: true, preset: null })}>
                  <Plus size={15} />
                  Nuevo preset
                </Button>
              </div>
              {view.presets.length > 0 && (
                <div className="grid grid-cols-[repeat(auto-fill,minmax(340px,1fr))] gap-4">
                  {view.presets.map((p) => (
                    <PresetCard
                      key={p.uid}
                      preset={p}
                      instances={view.instances}
                      lunarFound={view.lunar.found}
                      now={now}
                      onEdit={() => setPresetDialog({ open: true, preset: p })}
                    />
                  ))}
                </div>
              )}
            </section>
          )}
          {view && <OfficialClients clients={view.official} versions={view.versions} now={now} />}
        </main>
      </div>
      <SettingsDialog
        open={settingsOpen}
        onClose={() => {
          setSettingsOpen(false);
          void useStore.getState().refresh();
        }}
      />
      {view && (
        <InstanceDialog
          open={dialog.open}
          inst={editing}
          gone={gone}
          view={view}
          onClose={() => setDialog({ open: false, inst: null })}
        />
      )}
      <ModsDialog inst={modsInst} onClose={() => setModsFor(null)} />
      {view && (
        <PresetDialog
          open={presetDialog.open}
          preset={editingPreset}
          gone={presetGone}
          view={view}
          onClose={() => setPresetDialog({ open: false, preset: null })}
        />
      )}
    </div>
  );
}
