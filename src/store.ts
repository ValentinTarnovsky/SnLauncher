import { create } from "zustand";
import {
  api,
  asUiError,
  type AppView,
  type InstanceDraft,
  type LaunchProgress,
  type UiError,
} from "./lib/api";

/** What a card is doing right now, beyond what the process list says. */
export interface CardState {
  phase: "idle" | "launching" | "stopping";
  progress?: LaunchProgress;
  error?: UiError;
  /** When Cerrar was pressed (ms), to offer a forced close if it takes too long. */
  stopAt?: number;
  /** The client had no window to close: only a forced close ends it. */
  noWindow?: boolean;
}

interface Store {
  view: AppView | null;
  loadError: string | null;
  cards: Record<string, CardState>;
  refresh: () => Promise<void>;
  launch: (id: string) => Promise<void>;
  stop: (id: string, force: boolean) => Promise<void>;
  /** Creates (no id) or edits an instance; throws the UiError for the dialog to show. */
  save: (draft: InstanceDraft, id?: string) => Promise<void>;
  remove: (id: string) => Promise<void>;
  clearError: (id: string) => void;
  setError: (id: string, error: UiError) => void;
  onProgress: (p: LaunchProgress) => void;
}

const card = (s: Store, id: string): CardState => s.cards[id] ?? { phase: "idle" };

export const useStore = create<Store>((set, get) => {
  const patch = (id: string, next: Partial<CardState> | null) =>
    set((s) => ({
      cards: { ...s.cards, [id]: next === null ? { phase: "idle" } : { ...card(s, id), ...next } },
    }));

  return {
    view: null,
    loadError: null,
    cards: {},

    refresh: async () => {
      try {
        const view = await api.appView();
        // A client that closed ends its "stopping" phase; one that has (or no longer has) a
        // window drops a stale "no window" mark.
        const cards = { ...get().cards };
        for (const inst of view.instances) {
          const c = cards[inst.id];
          if (!c) continue;
          const client = inst.clients[0];
          if (c.phase === "stopping" && !client) cards[inst.id] = { phase: "idle" };
          else if (c.noWindow && (!client || client.window)) cards[inst.id] = { ...c, noWindow: false };
        }
        set({ view, loadError: null, cards });
      } catch (e) {
        set({ loadError: asUiError(e).message });
      }
    },

    launch: async (id) => {
      patch(id, { phase: "launching", error: undefined, progress: undefined, noWindow: false });
      try {
        await api.launchInstance(id);
        patch(id, null);
      } catch (e) {
        patch(id, { phase: "idle", progress: undefined, error: asUiError(e) });
      }
      await get().refresh();
    },

    stop: async (id, force) => {
      try {
        const outcome = await api.stopInstance(id, force);
        if (outcome === "closing") patch(id, { phase: "stopping", stopAt: Date.now(), noWindow: false });
        else if (outcome === "no_window") patch(id, { phase: "idle", noWindow: true });
        else patch(id, null);
      } catch (e) {
        patch(id, { error: asUiError(e) });
      }
      await get().refresh();
    },

    save: async (draft, id) => {
      try {
        if (id) await api.updateInstance(id, draft);
        else await api.createInstance(draft);
      } catch (e) {
        throw asUiError(e);
      }
      await get().refresh();
    },

    remove: async (id) => {
      try {
        await api.deleteInstance(id);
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

    onProgress: (p) => {
      if (card(get(), p.instance_id).phase === "launching") patch(p.instance_id, { progress: p });
    },
  };
});
