import { useEffect, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { AlertTriangle, FolderOpen, Upload } from "lucide-react";
import { api, asUiError, type InstanceView, type ModsView, type UiError } from "../lib/api";
import { cn } from "../lib/cn";
import { Button, Modal } from "./ui";

/** An instance's Fabric mods: a switch per mod, and `.jar` files dropped on the window. */
export function ModsDialog({ inst, onClose }: { inst: InstanceView | null; onClose: () => void }) {
  const [view, setView] = useState<ModsView | null>(null);
  const [error, setError] = useState<UiError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [hover, setHover] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const id = inst?.id;
  // Answers for an instance this dialog no longer shows are dropped, and so is a list asked
  // for before a newer one: it may miss the last change.
  const current = useRef<string | undefined>(id);
  current.current = id;
  const asked = useRef(0);

  const load = async () => {
    // Called by work that ends after the dialog moved on: the list shown now is not its business.
    if (!id || current.current !== id) return;
    const n = ++asked.current;
    const latest = () => current.current === id && asked.current === n;
    try {
      const v = await api.listMods(id);
      if (latest()) setView(v);
    } catch (e) {
      if (latest()) setError(asUiError(e));
    }
  };

  useEffect(() => {
    setView(null);
    setError(null);
    setNotice(null);
    setBusy(null);
    if (!id) return;
    void load();
    // Files dropped anywhere on the window while this is open go to this instance.
    const un = getCurrentWebview().onDragDropEvent((e) => {
      const p = e.payload;
      if (p.type === "enter" || p.type === "over") setHover(true);
      else if (p.type === "leave") setHover(false);
      else if (p.type === "drop") {
        setHover(false);
        const jars = p.paths.filter((x) => x.toLowerCase().endsWith(".jar"));
        if (jars.length === 0) {
          setError({ code: "error", message: "Solo se pueden agregar mods (.jar)." });
          return;
        }
        setBusy("add");
        setError(null);
        setNotice(null);
        void api
          .addMods(id, jars)
          .then(({ added, failed }) => {
            if (current.current !== id) return;
            if (added.length > 0) setNotice(`Agregados: ${added.join(", ")}. Se cargan la próxima vez que la abras.`);
            if (failed.length > 0)
              setError({
                code: "error",
                message: failed.map((f) => `${f.file} no se agregó: ${f.error}`).join("\n"),
              });
          })
          .catch((x) => {
            if (current.current === id) setError(asUiError(x));
          })
          .finally(() => {
            if (current.current !== id) return;
            setBusy(null);
            void load();
          });
      }
    });
    return () => void un.then((f) => f());
  }, [id]);

  const toggle = async (file: string, on: boolean) => {
    if (!id || busy) return;
    setBusy(file);
    setError(null);
    try {
      await api.setMod(id, file, on);
    } catch (e) {
      if (current.current === id) setError(asUiError(e));
    } finally {
      if (current.current === id) setBusy(null);
      void load();
    }
  };

  const running = (inst?.clients.length ?? 0) > 0;
  const on = view?.mods.filter((m) => m.enabled).length ?? 0;

  return (
    <Modal open={Boolean(inst)} wide onClose={onClose} title={inst ? `Mods de ${inst.name}` : "Mods"}>
      <div className="flex flex-col gap-3">
        <div
          className={cn(
            "flex items-center gap-3 rounded-card border border-dashed p-3 text-xs transition-colors",
            hover ? "border-accent-violet bg-accent-violet/10 text-text-primary" : "border-border text-text-secondary",
          )}
        >
          <Upload size={16} className="shrink-0" />
          <p className="flex-1">
            Arrastrá archivos <span className="font-mono">.jar</span> a esta ventana para agregarlos
            {view ? ` a ${view.version}` : ""}. Un mod con el mismo nombre se reemplaza.
          </p>
          {id && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => void api.openModsFolder(id).catch((e) => setError(asUiError(e)))}
            >
              <FolderOpen size={15} />
              Carpeta
            </Button>
          )}
        </div>

        {view?.shared && (
          <p className="text-xs text-text-secondary">
            Esta instancia usa las carpetas de Lunar: estos son los mods de Lunar para {view.version}, los mismos que usa el
            launcher oficial.
          </p>
        )}
        {running && (
          <p className="text-xs text-text-secondary">Está abierta: los cambios se aplican la próxima vez que la abras.</p>
        )}
        {notice && <p className="text-xs text-state-running">{notice}</p>}
        {error && (
          <p role="alert" className="whitespace-pre-line text-xs text-state-critical">
            {error.message}
          </p>
        )}

        {view && view.mods.length === 0 && (
          <p className="py-6 text-center text-sm text-text-secondary">Todavía no hay mods.</p>
        )}
        {view && view.mods.length > 0 && (
          <>
            <p className="text-xs text-text-secondary">
              {on} de {view.mods.length} prendidos
            </p>
            <ul className="flex flex-col divide-y divide-border rounded-card border border-border">
              {view.mods.map((m) => (
                <li key={m.file} className="flex items-start gap-3 px-3 py-2">
                  <button
                    type="button"
                    role="switch"
                    aria-checked={m.enabled}
                    aria-label={`${m.enabled ? "Apagar" : "Prender"} ${m.name ?? m.file}`}
                    disabled={busy !== null}
                    onClick={() => void toggle(m.file, !m.enabled)}
                    className={cn(
                      "mt-0.5 inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors disabled:opacity-50",
                      m.enabled ? "border-accent-violet bg-accent-violet/80" : "border-border bg-bg-secondary",
                    )}
                  >
                    <span
                      className={cn(
                        "h-3.5 w-3.5 rounded-full bg-white transition-transform",
                        m.enabled ? "translate-x-[18px]" : "translate-x-[2px]",
                      )}
                    />
                  </button>
                  <div className="min-w-0 flex-1">
                    <p className={cn("truncate text-sm", m.enabled ? "text-text-primary" : "text-text-secondary")}>
                      {m.name ?? m.file}
                      {m.version && <span className="ml-2 font-mono text-xs text-text-secondary">{m.version}</span>}
                    </p>
                    <p className="truncate font-mono text-[11px] text-text-secondary" title={m.file}>
                      {m.file}
                    </p>
                    {m.warnings.map((w) => (
                      <p key={w} className="mt-0.5 flex items-start gap-1 text-xs text-state-warn">
                        <AlertTriangle size={12} className="mt-0.5 shrink-0" />
                        {w}
                      </p>
                    ))}
                  </div>
                </li>
              ))}
            </ul>
          </>
        )}
      </div>
    </Modal>
  );
}
