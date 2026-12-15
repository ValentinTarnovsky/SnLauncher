import { useEffect, useState } from "react";
import { Download, Loader2 } from "lucide-react";
import { api, asUiError } from "../lib/api";
import { Button } from "./ui";

/** How often a running window looks for a new version. */
const CHECK_EVERY_MS = 6 * 60 * 60 * 1000;

/** "Hay una versión nueva": shown when GitHub has a newer signed SnLauncher. */
export function UpdateBanner() {
  const [version, setVersion] = useState<string | null>(null);
  const [state, setState] = useState<"idle" | "installing">("idle");
  const [pct, setPct] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const check = () =>
      void api
        .checkUpdate()
        .then((u) => setVersion(u?.version ?? null))
        // Offline or GitHub down: try again later, nothing to show.
        .catch(() => undefined);
    check();
    const timer = window.setInterval(check, CHECK_EVERY_MS);
    const un = api.onUpdateProgress((p) => setPct(p.total ? Math.round((p.done / p.total) * 100) : null));
    return () => {
      window.clearInterval(timer);
      void un.then((f) => f());
    };
  }, []);

  if (!version) return null;

  const install = async () => {
    setState("installing");
    setError(null);
    try {
      // On success SnLauncher restarts; `false` means the release is gone, so is the banner.
      if (!(await api.installUpdate())) {
        setVersion(null);
        setState("idle");
      }
    } catch (e) {
      setError(asUiError(e).message);
      setState("idle");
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
