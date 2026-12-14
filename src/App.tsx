import { Gamepad2 } from "lucide-react";

// App shell placeholder. The real screens (Inicio, Multi, En vivo, Instancia, Ajustes) arrive with v0.1.0.
export default function App() {
  return (
    <main className="flex h-full flex-col items-center justify-center gap-4 bg-bg-primary">
      <div className="flex items-center gap-3">
        <Gamepad2 size={18} className="text-accent-violet" />
        <h1 className="text-2xl font-semibold tracking-tight">
          <span className="bg-gradient-to-br from-accent-violet to-accent-blue bg-clip-text text-transparent">
            Sn
          </span>
          Launcher
        </h1>
      </div>
      <p className="text-sm text-text-secondary">En construcción.</p>
    </main>
  );
}
