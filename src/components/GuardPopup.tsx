import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { AlertTriangle } from "lucide-react";
import logo from "../assets/logo-256.png";
import { api, asUiError, type GuardAlert, type GuardAnswer } from "../lib/api";
import { formatBytes, formatRamMb } from "../lib/format";
import { Button } from "./ui";
import { WindowControls } from "./WindowControls";

/** The RAM guardian's popup (its own always-on-top window, `#guard`). */
export function GuardPopup() {
  const [alert, setAlert] = useState<GuardAlert | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const load = () =>
      void api
        .guardAlert()
        .then(setAlert)
        .catch(() => setAlert(null));
    load();
    const un = listen("guard-alert", load);
    return () => void un.then((f) => f());
  }, []);

  const answer = async (a: GuardAnswer) => {
    if (!alert || busy) return;
    setBusy(true);
    setError(null);
    try {
      await api.guardAction(alert.id, a);
    } catch (e) {
      setError(asUiError(e).message);
    } finally {
      setBusy(false);
    }
  };

  if (!alert) {
    return (
      <main className="flex h-full flex-col border border-border bg-card">
        <GuardBar />
        <p className="flex flex-1 items-center justify-center text-sm text-text-secondary">Sin avisos.</p>
      </main>
    );
  }

  const name = alert.instance_name;
  const used = formatBytes(alert.private_bytes);
  const assigned = alert.xmx_mb ? formatRamMb(alert.xmx_mb) : null;
  let title: string;
  let body: string;
  if (alert.kind === "capped") {
    title = `${name} se cerró por el tope de memoria`;
    body = `Llegó a ${used}. Windows cerró solo ese Minecraft para que la PC y el resto sigan bien.`;
  } else if (alert.kind === "needs_force") {
    title = `${name} no se cerró`;
    body =
      "Minecraft no se cerró solo: no respondió a tiempo o no tiene ventana. Forzarlo cierra el juego sin guardar lo último.";
  } else if (alert.because_system) {
    title = `La memoria de la PC está al ${alert.system_pct}%`;
    body = `${name} es el cliente que más usa (${used}). Reiniciarlo libera memoria antes de que se cuelgue algo.`;
  } else {
    title = `${name} usa ${used}`;
    body = `${assigned ? `Tiene ${assigned} asignados y` : "Ya"} pasó el nivel crítico. Reiniciarlo libera la memoria acumulada.`;
  }

  return (
    // Frameless: the bar on top drags the popup; its X closes it without an answer, as before.
    <main className="flex h-full flex-col border border-border bg-card">
      <GuardBar />
      <div className="flex min-h-0 flex-1 flex-col gap-4 px-5 pb-5 pt-1">
        <div className="flex items-start gap-3">
          <img src={logo} alt="" width={36} height={36} draggable={false} className="pointer-events-none" />
          <div className="flex flex-col gap-1.5">
            <h1 className="flex items-center gap-2 text-sm font-semibold">
              <AlertTriangle
                size={16}
                className={alert.kind === "capped" ? "text-state-warn" : "text-state-critical"}
              />
              {title}
            </h1>
            <p className="text-sm leading-relaxed text-text-secondary">{body}</p>
            {error && (
              <p role="alert" className="text-xs text-state-critical">
                {error}
              </p>
            )}
          </div>
        </div>
        <div className="mt-auto flex flex-wrap justify-end gap-2">
          {alert.kind === "critical" && (
            <>
              <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer("ignore")}>
                Ignorar 1 h
              </Button>
              <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer("snooze")}>
                En 10 min
              </Button>
              <Button size="sm" disabled={busy} onClick={() => void answer("restart")}>
                Reiniciar ahora
              </Button>
            </>
          )}
          {alert.kind === "needs_force" && (
            <>
              <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer("dismiss")}>
                Dejarlo
              </Button>
              <Button variant="danger" size="sm" disabled={busy} onClick={() => void answer("force")}>
                Forzar y reiniciar
              </Button>
            </>
          )}
          {alert.kind === "capped" && (
            <>
              <Button variant="ghost" size="sm" disabled={busy} onClick={() => void answer("dismiss")}>
                Cerrar
              </Button>
              <Button size="sm" disabled={busy} onClick={() => void answer("reopen")}>
                Reabrir
              </Button>
            </>
          )}
        </div>
      </div>
    </main>
  );
}

/** The popup's own bar: it drags the popup, and its X closes it without an answer. No
 * minimize: a minimized alert would stay pending and hold back every other popup. */
function GuardBar() {
  return (
    <div data-tauri-drag-region className="flex h-9 shrink-0 select-none items-center gap-2 pl-4">
      <span className="pointer-events-none flex-1 text-xs font-medium text-text-secondary">SnLauncher - Memoria</span>
      <WindowControls minimize={false} maximize={false} />
    </div>
  );
}
