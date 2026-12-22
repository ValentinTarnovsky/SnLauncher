import { useEffect, useRef, useState } from "react";
import { api, asUiError, type Settings, type SkillStatus, type SkillTarget, type UiError } from "../lib/api";
import { guardForm, readGuard, type GuardForm } from "../lib/guard";
import { Button, Field, inputClass, Modal, Toggle } from "./ui";

export function SettingsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [s, setS] = useState<Settings | null>(null);
  /** As loaded: a number nobody touches keeps its exact value. */
  const [saved, setSaved] = useState<Settings | null>(null);
  const [form, setForm] = useState<GuardForm | null>(null);
  const [installed, setInstalled] = useState(true);
  const [error, setError] = useState<UiError | null>(null);
  const [saving, setSaving] = useState(false);
  const inFlight = useRef(false);

  useEffect(() => {
    if (!open) return;
    setError(null);
    api
      .getSettings()
      .then((v) => {
        setS(v);
        setSaved(v);
        setForm(guardForm(v.guard));
      })
      .catch((e) => setError(asUiError(e)));
    api
      .installedCopy()
      .then(setInstalled)
      .catch(() => undefined);
  }, [open]);

  const guard = s?.guard;
  const setGuard = (p: Partial<Settings["guard"]>) => setS((v) => (v ? { ...v, guard: { ...v.guard, ...p } } : v));

  const save = async () => {
    if (!s || !saved || !form || inFlight.current) return;
    inFlight.current = true;
    setSaving(true);
    setError(null);
    try {
      await api.saveSettings({ ...s, guard: readGuard(saved.guard, s.guard, form) });
      onClose();
    } catch (e) {
      setError(asUiError(e));
    } finally {
      inFlight.current = false;
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      title="Ajustes"
      footer={
        <>
          <span className="flex-1" />
          <Button variant="ghost" size="sm" onClick={onClose} disabled={saving}>
            Cancelar
          </Button>
          <Button size="sm" onClick={() => void save()} disabled={saving || !s}>
            Guardar
          </Button>
        </>
      }
    >
      {s && guard && form ? (
        <div className="flex flex-col gap-4">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-text-secondary">Guardián de RAM</h3>
          <Toggle
            checked={guard.enabled}
            onChange={(enabled) => setGuard({ enabled })}
            label="Vigilar la memoria"
            description="Avisa cuando un Minecraft o la PC se llenan, antes de que se cuelgue todo."
          />
          {guard.enabled && (
            <>
              <p className="text-xs text-text-secondary">
                Cuánto puede pasar cada cliente por encima de su RAM asignada (en GB):
              </p>
              <div className="grid grid-cols-3 gap-3">
                <Field label="Aviso">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="decimal" value={form.warn} onChange={(e) => setForm({ ...form, warn: e.target.value })} />
                  )}
                </Field>
                <Field label="Crítico">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="decimal" value={form.critical} onChange={(e) => setForm({ ...form, critical: e.target.value })} />
                  )}
                </Field>
                <Field label="Tope">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="decimal" value={form.cap} onChange={(e) => setForm({ ...form, cap: e.target.value })} disabled={!guard.cap_enabled} />
                  )}
                </Field>
              </div>
              <Toggle
                checked={guard.cap_enabled}
                onChange={(cap_enabled) => setGuard({ cap_enabled })}
                label="Tope duro por cliente"
                description="Si un cliente llega al tope, Windows cierra solo ese Minecraft; la PC y el resto siguen bien. Se aplica al abrirlo."
              />
              <div className="grid grid-cols-3 gap-3">
                <Field label="PC: aviso (%)">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="numeric" value={form.systemWarn} onChange={(e) => setForm({ ...form, systemWarn: e.target.value })} />
                  )}
                </Field>
                <Field label="PC: crítico (%)">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="numeric" value={form.systemCritical} onChange={(e) => setForm({ ...form, systemCritical: e.target.value })} />
                  )}
                </Field>
                <Field label="Recordar tras (h)">
                  {(id) => (
                    <input id={id} className={inputClass} inputMode="numeric" value={form.reminder} onChange={(e) => setForm({ ...form, reminder: e.target.value })} />
                  )}
                </Field>
              </div>
              <p className="text-xs text-text-secondary">
                El recordatorio avisa una vez por día si un cliente lleva más horas abierto (0 lo apaga).
              </p>
            </>
          )}
          <h3 className="mt-2 text-xs font-semibold uppercase tracking-wide text-text-secondary">Ventana</h3>
          <Toggle
            checked={s.close_to_tray}
            onChange={(close_to_tray) => setS({ ...s, close_to_tray })}
            label="Al cerrar, quedar en la bandeja"
            description="Sigue vigilando la memoria sin ventana abierta. Para salir del todo: clic derecho en el ícono, Salir."
          />
          <Toggle
            checked={s.start_with_windows}
            onChange={(start_with_windows) => setS({ ...s, start_with_windows })}
            label="Arrancar con Windows"
            disabled={!installed}
            description={
              installed
                ? "Abre SnLauncher en la bandeja al iniciar sesión, así el guardián vigila desde el principio."
                : "Solo lo maneja la versión instalada: esta copia portable no cambia lo que arranca con Windows."
            }
          />
          <AgentSkills open={open} />
        </div>
      ) : (
        !error && <p className="text-sm text-text-secondary">Cargando...</p>
      )}
      {error && (
        <p role="alert" className="mt-3 text-xs text-state-critical">
          {error.message}
        </p>
      )}
    </Modal>
  );
}

const AGENTS: Record<SkillTarget, string> = { claude: "Claude Code", codex: "Codex" };

/** The `snlauncher` skill for each agent: installed or removed right away (no Guardar). */
function AgentSkills({ open }: { open: boolean }) {
  const [list, setList] = useState<SkillStatus[]>([]);
  const [error, setError] = useState<UiError | null>(null);
  const [busy, setBusy] = useState(false);

  const load = () => void api.skillStatus().then(setList).catch((e) => setError(asUiError(e)));
  useEffect(() => {
    if (open) load();
  }, [open]);

  const toggle = async (target: SkillTarget, on: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.setSkill(target, on);
    } catch (e) {
      setError(asUiError(e));
    } finally {
      setBusy(false);
      load();
    }
  };

  return (
    <>
      <h3 className="mt-2 text-xs font-semibold uppercase tracking-wide text-text-secondary">Agentes</h3>
      {list.map((st) => (
        <Toggle
          key={st.target}
          checked={st.state === "installed" || st.state === "outdated"}
          onChange={(on) => {
            if (!busy && st.state !== "foreign") void toggle(st.target, on);
          }}
          label={`Skill para ${AGENTS[st.target]}`}
          description={
            st.state === "foreign"
              ? "Ya hay una skill snlauncher que no es de SnLauncher: no se toca."
              : st.state === "outdated"
                ? "Instalada por otra versión: se actualiza sola la próxima vez que abras SnLauncher."
                : !st.agent_found
                  ? `No encontré ${AGENTS[st.target]} en esta PC; igual se puede instalar.`
                  : `Le enseña a ${AGENTS[st.target]} a manejar SnLauncher con snl (abrir, cerrar, presets, RAM, logs).`
          }
        />
      ))}
      {error && (
        <p role="alert" className="text-xs text-state-critical">
          {error.message}
        </p>
      )}
    </>
  );
}
