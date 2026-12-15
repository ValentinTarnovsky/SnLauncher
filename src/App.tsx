import { useEffect, useState } from "react";
import { Plus } from "lucide-react";
import { InstanceCard } from "./components/InstanceCard";
import { InstanceDialog } from "./components/InstanceDialog";
import { SettingsDialog } from "./components/SettingsDialog";
import { TopBar } from "./components/TopBar";
import { Button } from "./components/ui";
import { api, type InstanceView } from "./lib/api";
import { useStore } from "./store";

/** How often the process list (RAM, open or closed) is read while the window is visible. */
const POLL_MS = 3000;

export default function App() {
  const view = useStore((s) => s.view);
  const loadError = useStore((s) => s.loadError);
  const [now, setNow] = useState(() => Date.now());
  const [dialog, setDialog] = useState<{ open: boolean; inst: InstanceView | null }>({ open: false, inst: null });
  const [settingsOpen, setSettingsOpen] = useState(false);

  useEffect(() => {
    const { refresh, onProgress, onFinished } = useStore.getState();
    void refresh();
    const unlisten = api.onLaunchProgress(onProgress);
    const unlistenFinished = api.onLaunchFinished(onFinished);
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        setNow(Date.now());
        void refresh();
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
  const fresh = dialog.inst ? view?.instances.find((i) => i.uid === dialog.inst?.uid && i.id === dialog.inst?.id) : undefined;
  const editing = dialog.inst ? (fresh ?? dialog.inst) : null;
  const gone = Boolean(dialog.inst && view && !fresh);

  return (
    <div className="flex h-full flex-col">
      <TopBar view={view} onNew={() => setDialog({ open: true, inst: null })} onSettings={() => setSettingsOpen(true)} />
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
        {view && view.instances.length === 0 && (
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
        {view && view.instances.length > 0 && (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(280px,1fr))] gap-4">
            {view.instances.map((inst) => (
              <InstanceCard
                key={inst.id}
                inst={inst}
                versions={view.versions}
                lunarFound={view.lunar.found}
                now={now}
                onEdit={() => setDialog({ open: true, inst })}
              />
            ))}
          </div>
        )}
      </main>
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
    </div>
  );
}
