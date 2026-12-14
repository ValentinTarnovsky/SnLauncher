import { Plus } from "lucide-react";
import logo from "../assets/logo-256.png";
import type { AppView } from "../lib/api";
import { Button, StatusDot } from "./ui";

export function TopBar({ view, onNew }: { view: AppView | null; onNew: () => void }) {
  const lunar = view?.lunar;
  return (
    <header className="flex h-14 shrink-0 items-center gap-3 border-b border-border bg-bg-secondary px-5">
      <img src={logo} alt="" width={28} height={28} draggable={false} />
      <h1 className="text-base font-semibold tracking-tight">
        <span className="bg-gradient-to-br from-accent-violet to-accent-blue bg-clip-text text-transparent">Sn</span>
        Launcher
      </h1>
      <span className="flex-1" />
      {lunar && (
        <p className="flex items-center gap-2 text-xs text-text-secondary">
          <StatusDot tone={lunar.found ? "idle" : "critical"} />
          {lunar.found
            ? `Lunar Client · launcher oficial ${lunar.official_launcher_open ? "abierto" : "cerrado"}`
            : "Lunar Client no encontrado"}
        </p>
      )}
      <Button variant="ghost" size="sm" onClick={onNew} disabled={!view}>
        <Plus size={16} />
        Nueva instancia
      </Button>
    </header>
  );
}
