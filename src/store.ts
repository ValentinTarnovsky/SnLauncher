import { create } from "zustand";
import {
  api,
  asUiError,
  type AppView,
  type ClientRef,
  type InstanceDraft,
  type LaunchFinished,
  type LaunchProgress,
  type PresetDraft,
  type SlotStop,
  type UiError,
} from "./lib/api";
import { isClient } from "./lib/client";

/** What a preset card is doing beyond its clients' own rows. */
export interface PresetState {
  busy?: "running" | "stopping" | "arranging";
  error?: UiError;
}

/** What a card is doing right now, beyond what the process list says. */
export interface CardState {
  phase: "idle" | "launching" | "stopping" | "restarting";
  progress?: LaunchProgress;
  error?: UiError;
  /** When Cerrar was pressed (ms), to offer a forced close if it takes too long. */
  stopAt?: number;
  /** The client had no window to close, or Windows refused: only a forced close ends it. */
  noWindow?: boolean;
  /** The client a pending close or forced close is about. */
  stopping?: ClientRef;
  /** Windows refused the close request (keeps Forzar cierre on even with a window). */
  refused?: boolean;
  /** Launch attempt started elsewhere (`snl`, the tray, a window closed since) that this card
   * follows. */
  external?: string;
  /** A restart that did not close on its own: the card offers to force it. */
  restartNeedsForce?: boolean;
}

interface Store {
  view: AppView | null;
  loadError: string | null;
  cards: Record<string, CardState>;
  presets: Record<string, PresetState>;
  /** Reads everything again; resolves once a read that began after this call is shown. */
  refresh: () => Promise<void>;
  /** The periodic read: skipped while another one is on its way. */
  poll: () => Promise<void>;
  runPreset: (id: string) => Promise<void>;
  stopPreset: (id: string, force: boolean) => Promise<void>;
  arrangePreset: (id: string) => Promise<void>;
  /** Creates (no target) or edits a preset; throws the UiError for the dialog to show. */
  savePreset: (draft: PresetDraft, target?: { id: string; uid: string }) => Promise<void>;
  removePreset: (id: string, uid: string) => Promise<void>;
  clearPresetError: (id: string) => void;
  launch: (id: string, uid: string) => Promise<void>;
  stop: (id: string, force: boolean, client: ClientRef) => Promise<void>;
  restart: (id: string, uid: string, force: boolean, client: ClientRef) => Promise<void>;
  /** Creates (no target) or edits an instance; throws the UiError for the dialog to show. */
  save: (draft: InstanceDraft, target?: { id: string; uid: string; rev: number }) => Promise<void>;
  remove: (id: string, uid: string) => Promise<void>;
  clearError: (id: string) => void;
  setError: (id: string, error: UiError) => void;
  onProgress: (p: LaunchProgress) => void;
  onFinished: (f: LaunchFinished) => void;
}

const card = (s: Store, id: string): CardState => s.cards[id] ?? { phase: "idle" };

/** The read of everything on its way, and the one waiting for it to end. */
let reading: Promise<void> | null = null;
let next: Promise<void> | null = null;

/** Launch attempts that ended: whatever still arrives about one is old news. */
const ended = new Set<string>();

export const useStore = create<Store>((set, get) => {
  const patch = (id: string, next: Partial<CardState> | null) =>
    set((s) => ({
      cards: { ...s.cards, [id]: next === null ? { phase: "idle" } : { ...card(s, id), ...next } },
    }));

  const patchPreset = (id: string, next: Partial<PresetState> | null) =>
    set((s) => ({
      presets: { ...s.presets, [id]: next === null ? {} : { ...(s.presets[id] ?? {}), ...next } },
    }));

  const clientOf = (r: SlotStop): ClientRef | undefined =>
    r.pid !== null && r.started_at !== null ? { pid: r.pid, started_at: r.started_at } : undefined;

  const read = async () => {
    // A followed launch missing from the answer is over only if it was followed before asking.
    const followed = get().cards;
    try {
      const view = await api.appView();
      // A client that closed ends its "stopping" phase; one that has (or no longer has) a
      // window drops a stale "no window" mark.
      const cards = { ...get().cards };
      for (const inst of view.instances) {
        const c = cards[inst.id];
        if (!c) continue;
        const client = inst.clients[0];
        // Pending close state belongs to one client: gone or replaced, it ends.
        if ((c.phase === "stopping" || c.noWindow) && !isClient(c.stopping, client)) {
          cards[inst.id] = { phase: "idle", error: c.error };
        } else if (c.noWindow && client?.window && !c.refused) {
          cards[inst.id] = { ...c, noWindow: false };
        } else if (
          c.phase === "launching" &&
          c.external &&
          c.external === followed[inst.id]?.external &&
          !view.launches.some((l) => l.attempt === c.external)
        ) {
          cards[inst.id] = { phase: "idle", error: c.error };
        }
      }
      // A launch that was on its way before this window could hear of it.
      for (const l of view.launches) {
        if (ended.has(l.attempt) || (cards[l.instance_id] ?? { phase: "idle" }).phase !== "idle") continue;
        cards[l.instance_id] = { phase: "launching", external: l.attempt, progress: l.stage ? l : undefined };
      }
      set({ view, loadError: null, cards });
    } catch (e) {
      set({ loadError: asUiError(e).message });
    }
  };

  return {
    view: null,
    loadError: null,
    cards: {},
    presets: {},

    // Each client's progress and end reach its own row through the launch events (as for a
    // launch started from the CLI); this only adds what failed before a launch even began.
    runPreset: async (id) => {
      patchPreset(id, { busy: "running", error: undefined });
      try {
        const run = await api.runPreset(id);
        for (const slot of run.slots) {
          if (slot.outcome === "error" && slot.error && card(get(), slot.instance_id).phase === "idle") {
            patch(slot.instance_id, { error: slot.error });
          }
        }
        patchPreset(id, { busy: undefined });
      } catch (e) {
        patchPreset(id, { busy: undefined, error: asUiError(e) });
      }
      await get().refresh();
    },

    stopPreset: async (id, force) => {
      patchPreset(id, { busy: "stopping", error: undefined });
      try {
        // Each client's result lands on its own row, which offers a forced close only for
        // the client that needs one.
        for (const r of await api.stopPreset(id, force)) {
          if (r.error) patch(r.instance, { error: { code: "error", message: r.error } });
          else if (r.outcome === "closing")
            patch(r.instance, { phase: "stopping", stopAt: Date.now(), stopping: clientOf(r), noWindow: false, refused: false });
          else if (r.outcome === "no_window" || r.outcome === "refused")
            patch(r.instance, { phase: "idle", noWindow: true, refused: r.outcome === "refused", stopping: clientOf(r) });
        }
        patchPreset(id, { busy: undefined });
      } catch (e) {
        patchPreset(id, { busy: undefined, error: asUiError(e) });
      }
      await get().refresh();
    },

    arrangePreset: async (id) => {
      patchPreset(id, { busy: "arranging", error: undefined });
      try {
        await api.arrangePreset(id);
        patchPreset(id, { busy: undefined });
      } catch (e) {
        patchPreset(id, { busy: undefined, error: asUiError(e) });
      }
    },

    savePreset: async (draft, target) => {
      try {
        if (target) await api.updatePreset(target.id, target.uid, draft);
        else await api.createPreset(draft);
      } catch (e) {
        throw asUiError(e);
      }
      await get().refresh();
    },

    removePreset: async (id, uid) => {
      try {
        await api.deletePreset(id, uid);
      } catch (e) {
        throw asUiError(e);
      }
      patchPreset(id, null);
      // Its clients' rows go too: a new preset with the same name must not inherit them.
      set((s) => {
        const cards = { ...s.cards };
        for (const key of Object.keys(cards)) if (key.startsWith(`${id}__`)) delete cards[key];
        return { cards };
      });
      await get().refresh();
    },

    clearPresetError: (id) => patchPreset(id, { error: undefined }),

    // One read at a time: a PC where one takes longer than the poll still shows every answer.
    refresh: () => {
      if (!reading) {
        reading = read().finally(() => (reading = null));
        return reading;
      }
      // The one on its way may have looked before the change: one more, shared by all who ask.
      next ??= reading.then(() => {
        next = null;
        return get().refresh();
      });
      return next;
    },

    poll: () => reading ?? get().refresh(),

    launch: async (id, uid) => {
      patch(id, { phase: "launching", error: undefined, progress: undefined, noWindow: false });
      try {
        await api.launchInstance(id, uid);
        patch(id, null);
      } catch (e) {
        patch(id, { phase: "idle", progress: undefined, error: asUiError(e) });
      }
      await get().refresh();
    },

    stop: async (id, force, client) => {
      try {
        const outcome = await api.stopInstance(id, force, client);
        if (outcome === "closing") {
          patch(id, { phase: "stopping", stopAt: Date.now(), stopping: client, noWindow: false, refused: false });
        } else if (outcome === "no_window") {
          patch(id, { phase: "idle", noWindow: true, refused: false, stopping: client });
        } else if (outcome === "refused") {
          patch(id, {
            phase: "idle",
            noWindow: true,
            refused: true,
            stopping: client,
            error: { code: "error", message: "Windows no dejó pedirle que se cierre. Usá Forzar cierre." },
          });
        } else patch(id, null);
      } catch (e) {
        patch(id, { error: asUiError(e) });
      }
      await get().refresh();
    },

    restart: async (id, uid, force, client) => {
      patch(id, { phase: "restarting", error: undefined, restartNeedsForce: false, noWindow: false });
      try {
        const r = await api.restartInstance(id, uid, force, client);
        patch(id, {
          phase: "idle",
          progress: undefined,
          restartNeedsForce: r.outcome === "needs_force",
          stopping: r.outcome === "needs_force" ? client : undefined,
        });
      } catch (e) {
        patch(id, { phase: "idle", progress: undefined, error: asUiError(e) });
      }
      await get().refresh();
    },

    save: async (draft, target) => {
      try {
        if (target) await api.updateInstance(target.id, target.uid, target.rev, draft);
        else await api.createInstance(draft);
      } catch (e) {
        // It may have failed because the instance changed: the editor needs to see how.
        void get().refresh();
        throw asUiError(e);
      }
      await get().refresh();
    },

    remove: async (id, uid) => {
      try {
        await api.deleteInstance(id, uid);
      } catch (e) {
        throw asUiError(e);
      }
      set((s) => {
        const cards = { ...s.cards };
        delete cards[id];
        return { cards };
      });
      await get().refresh();
    },

    clearError: (id) => patch(id, { error: undefined }),

    setError: (id, error) => patch(id, { error }),

    // A launch started elsewhere (the `snl` CLI) shows its progress on the card too. Only its
    // own attempt drives the card: a second attempt the launcher rejects never touches it.
    onProgress: (p) => {
      if (ended.has(p.attempt)) return;
      const c = card(get(), p.instance_id);
      // A new attempt also supersedes a close still pending from before (that client is gone:
      // the launcher only accepts a launch when the instance has no client).
      const fresh = c.phase === "idle" || (c.phase === "stopping" && c.external !== p.attempt);
      if (fresh) {
        patch(p.instance_id, null);
        patch(p.instance_id, { phase: "launching", progress: p, external: p.attempt });
      } else if (c.phase === "launching" && (!c.external || c.external === p.attempt)) {
        patch(p.instance_id, { progress: p });
      } else if (c.phase === "restarting") {
        patch(p.instance_id, { progress: p });
      }
    },

    // The window's own launches end when their call returns; this ends the external ones.
    onFinished: (f) => {
      ended.add(f.attempt);
      const c = card(get(), f.instance_id);
      if (c.phase !== "launching" || c.external !== f.attempt) return;
      patch(f.instance_id, { phase: "idle", progress: undefined, external: undefined, error: f.error ?? undefined });
      void get().refresh();
    },
  };
});
