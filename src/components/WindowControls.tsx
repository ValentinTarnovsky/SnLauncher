import { useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";

const BASE =
  "flex w-11 items-center justify-center text-text-secondary transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent-violet";
const BUTTON = `${BASE} hover:bg-card hover:text-text-primary`;
const CLOSE = `${BASE} hover:bg-red-500 hover:text-white`;

/**
 * Minimize, maximize/restore and close of a frameless window, as in SnAgentsOS. Close asks the
 * window to close, so the app's own close handling (tray, guardian popup answer) still runs.
 */
export function WindowControls({ minimize = true, maximize = true }: { minimize?: boolean; maximize?: boolean }) {
  const [maxed, setMaxed] = useState(false);
  // In a plain browser (vite preview) there is no window to control.
  const native = isTauri();

  useEffect(() => {
    if (!maximize || !native) return;
    const win = getCurrentWindow();
    const sync = () =>
      void win
        .isMaximized()
        .then(setMaxed)
        .catch(() => undefined);
    sync();
    const un = win.onResized(sync);
    return () => void un.then((f) => f());
  }, [maximize, native]);

  if (!native) return null;
  const win = () => getCurrentWindow();
  return (
    <div className="flex h-full shrink-0 items-stretch">
      {minimize && (
        <button
          type="button"
          aria-label="Minimizar"
          title="Minimizar"
          className={BUTTON}
          onClick={() => void win().minimize()}
        >
          <Minus size={15} />
        </button>
      )}
      {maximize && (
        <button
          type="button"
          aria-label={maxed ? "Restaurar" : "Maximizar"}
          title={maxed ? "Restaurar" : "Maximizar"}
          className={BUTTON}
          onClick={() => void win().toggleMaximize()}
        >
          {maxed ? <Copy size={13} /> : <Square size={13} />}
        </button>
      )}
      <button type="button" aria-label="Cerrar" title="Cerrar" className={CLOSE} onClick={() => void win().close()}>
        <X size={16} />
      </button>
    </div>
  );
}
