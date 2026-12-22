// What an open client is doing, the same for an instance's card and a preset's row.
import type { ClientRef, ClientView, InstanceView } from "./api";
import { formatRamMb } from "./format";

/** A client this long without a window is not just starting any more. */
const NO_WINDOW_AFTER_S = 90;
/** Offer a forced close when a close has not worked after this long. */
export const FORCE_AFTER_MS = 20_000;

/** The part of a card's state that says how a close is going. */
export interface Closing {
  phase: string;
  /** When the close was asked for (ms). */
  stopAt?: number;
  /** The last close found no window to ask, or Windows refused: only force ends the client. */
  noWindow?: boolean;
}

export interface ClientState {
  label: "Abierto" | "Arrancando" | "Sin ventana" | "Cerrando" | "No responde";
  tone: "running" | "warn" | "critical";
  /** Whether to offer a forced close. */
  force: boolean;
  /** Seconds since it started. */
  uptime: number;
}

export const refOf = (c: ClientView): ClientRef => ({ pid: c.pid, started_at: c.started_at });

export const isClient = (ref: ClientRef | undefined, c: ClientView | undefined): boolean =>
  Boolean(ref && c && ref.pid === c.pid && ref.started_at === c.started_at);

/** `now` in ms. The label says what is seen; whether to offer force is a separate question. */
export function clientState(client: ClientView, card: Closing, now: number): ClientState {
  const uptime = now / 1000 - client.started_at;
  const late = !client.window && uptime > NO_WINDOW_AFTER_S;
  const closing = card.phase === "stopping";
  const overdue = closing && card.stopAt !== undefined && now - card.stopAt > FORCE_AFTER_MS;
  const force = Boolean(card.noWindow) || late || overdue;
  let label: ClientState["label"];
  if (closing && !overdue) label = "Cerrando";
  else if (!client.window) label = late || overdue ? "Sin ventana" : "Arrancando";
  else label = overdue ? "No responde" : "Abierto";
  const tone = client.level === "critical" ? "critical" : client.level === "warn" || late || overdue ? "warn" : "running";
  return { label, tone, force, uptime };
}

/** What was edited since the client started, as it will be on its next start. */
export function pendingChanges(inst: Pick<InstanceView, "version" | "ram_mb" | "isolated" | "account">, client: ClientView): string[] {
  const out: string[] = [];
  if (client.version && client.version !== inst.version) out.push(inst.version);
  if (client.xmx_mb !== null && client.xmx_mb !== inst.ram_mb) out.push(formatRamMb(inst.ram_mb));
  if (client.isolated !== null && client.isolated !== inst.isolated)
    out.push(inst.isolated ? "carpeta propia" : "carpetas de Lunar");
  if (inst.account && client.account && inst.account.toLowerCase() !== client.account.toLowerCase())
    out.push(`cuenta ${inst.account}`);
  return out;
}
