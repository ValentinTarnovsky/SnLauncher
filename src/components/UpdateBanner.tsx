import { useEffect, useRef, useState } from "react";
import { Download, Loader2 } from "lucide-react";
import { api, asUiError, type UpdateStatus } from "../lib/api";
import { Button } from "./ui";

/** How often a running window looks for a new version. */
const CHECK_EVERY_MS = 6 * 60 * 60 * 1000;

/** "Hay una versión nueva": shown when GitHub has a newer signed SnLauncher. */
export function UpdateBanner() {
  const [version, setVersion] = useState<string | null>(null);
  const [state, setState] = useState<"idle" | "installing">("idle");
  const [pct, setPct] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** An update is running: a check that answers meanwhile changes nothing. */
  const running = useRef(false);
  /** An event came: it is newer than the status asked for at the start. */
  const heard = useRef(false);

  const end = (error: string | null) => {
    running.current = false;
    setState("idle");
    setPct(null);
    setError(error);
    // Nothing to install after all: the release is gone, so is the banner.
    if (error === null) setVersion(null);
  };

  useEffect(() => {
    // Also an update that a window closed since asked for: it goes on in the background.
    const follow = (p: UpdateStatus) => {
      running.current = true;
      setVersion(p.version);
      setState("installing");
      setError(null);
      setPct(p.total ? Math.round((p.done / p.total) * 100) : null);
    };
    const check = () =>
      void api
        .checkUpdate()
        .then((u) => {
          if (!running.current) setVersion(u?.version ?? null);
        })
        // Offline or GitHub down: try again later, nothing to show.
        .catch(() => undefined);
    const un = api.onUpdateProgress((p) => {
      heard.current = true;
      follow(p);
    });
    const unEnded = api.onUpdateEnded((e) => {
      heard.current = true;
      end(e?.message ?? null);
    });
    void Promise.allSettled([un, unEnded])
      .then(api.updateStatus)
      .then((p) => {
        if (p && !heard.current) follow(p);
      })
      .catch(() => undefined);
    check();
    const timer = window.setInterval(check, CHECK_EVERY_MS);
    return () => {
      window.clearInterval(timer);
      void un.then((f) => f());
      void unEnded.then((f) => f());
    };
  }, []);

  if (!version) return null;

  const install = async () => {
    running.current = true;
    setState("installing");
    setError(null);
    try {
      // On success SnLauncher restarts and this never answers.
      if (!(await api.installUpdate(version))) end(null);
    } catch (e) {
      end(asUiError(e).message);
    }
  };

  return (
    <div className="flex items-center gap-3 border-b border-border bg-accent-violet/10 px-6 py-2 text-xs">
      <Download size={14} className="shrink-0 text-accent-violet" />
      <p className="flex-1 text-text-primary">
        {error ??
          (state === "installing"
            ? `Bajando SnLauncher ${version}${pct !== null ? ` (${pct}%)` : ""}: se reinicia solo, tus clientes abiertos siguen.`
            : `Hay una versión nueva de SnLauncher: ${version}.`)}
      </p>
      <Button size="sm" disabled={state === "installing"} onClick={() => void install()}>
        {state === "installing" ? <Loader2 size={14} className="animate-spin" /> : null}
        Actualizar
      </Button>
    </div>
  );
}
