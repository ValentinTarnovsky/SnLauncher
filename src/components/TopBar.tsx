import { Plus, Settings } from "lucide-react";
import logo from "../assets/logo-256.png";
import type { AppView } from "../lib/api";
import { Button, IconButton, StatusDot } from "./ui";
import { WindowControls } from "./WindowControls";

export function TopBar({
  view,
  onNew,
  onSettings,
  locked = false,
}: {
  view: AppView | null;
  onNew: () => void;
  onSettings: () => void;
  /** A dialog is open: the bar still moves and controls the window, its app buttons wait. */
  locked?: boolean;
}) {
  const lunar = view?.lunar;
  const mem = view?.memory;
  const pct = mem && mem.commit_limit_bytes > 0 ? Math.round((mem.commit_bytes / mem.commit_limit_bytes) * 100) : null;
  const memTone = mem?.level === "critical" ? "critical" : mem?.level === "warn" ? "warn" : "idle";
  return (
    // The window's own title bar (frameless, like SnAgentsOS): the bar drags the window and a
    // double click maximizes it; text and icons let the click through, buttons keep theirs.
    <header
      data-tauri-drag-region
      className="flex h-12 shrink-0 select-none items-center gap-3 border-b border-border bg-bg-secondary/70 pl-4 backdrop-blur-md"
    >
      <img src={logo} alt="" width={24} height={24} draggable={false} className="pointer-events-none" />
      <h1 className="pointer-events-none font-pixel text-lg font-bold tracking-wide">
        <span className="bg-gradient-to-br from-accent-violet to-accent-blue bg-clip-text text-transparent">Sn</span>
        Launcher
      </h1>
      <span className="pointer-events-none flex-1" />
      {pct !== null && (
        <p
          className="pointer-events-none flex items-center gap-2 text-xs text-text-secondary"
          aria-label={`Memoria de la PC al ${pct}%`}
        >
          <StatusDot tone={memTone} />
          Memoria de la PC {pct}%
        </p>
      )}
      {lunar && (
        <p className="pointer-events-none flex items-center gap-2 text-xs text-text-secondary">
          <StatusDot tone={lunar.found ? "idle" : "critical"} />
          {lunar.found
            ? `Lunar · launcher oficial ${lunar.official_launcher_open ? "abierto" : "cerrado"}`
            : "Lunar Client no encontrado"}
        </p>
      )}
      <Button variant="ghost" size="sm" onClick={onNew} disabled={!view || locked}>
        <Plus size={16} />
        Nueva instancia
      </Button>
      <IconButton label="Ajustes" onClick={onSettings} disabled={locked}>
        <Settings size={15} />
      </IconButton>
      <span className="mx-1 h-5 w-px bg-border" aria-hidden />
      <WindowControls />
    </header>
  );
}
