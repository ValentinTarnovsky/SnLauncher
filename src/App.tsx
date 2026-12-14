import logo from "./assets/logo-256.png";

// App shell placeholder. The real screens (Inicio, Multi, En vivo, Instancia, Ajustes) arrive with v0.1.0.
export default function App() {
  return (
    <main className="flex h-full flex-col items-center justify-center gap-5 bg-bg-primary">
      <img src={logo} alt="" width={128} height={128} draggable={false} />
      <h1 className="text-3xl font-semibold tracking-tight">
        <span className="bg-gradient-to-br from-accent-violet to-accent-blue bg-clip-text text-transparent">
          Sn
        </span>
        Launcher
      </h1>
      <p className="text-sm text-text-secondary">En construcción.</p>
    </main>
  );
}
