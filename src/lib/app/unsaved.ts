/** The changes not saved yet in the editor on screen, for whatever leads away from it (StoryReturn). */
export interface Unsaved {
  /** Whether it can be saved as it is (it has a name). */
  canSave: boolean;
  /** Saves it. True when the page still has something to ask about it, so it should stay. */
  save: () => boolean | void;
}

let look: (() => Unsaved | null) | null = null;

/** The editor on screen says how to find its changes. Returns what takes that back. */
export function watchUnsaved(find: () => Unsaved | null): () => void {
  look = find;
  return () => {
    if (look === find) look = null;
  };
}

/** What's not saved yet, or null with nothing to lose. */
export const unsaved = (): Unsaved | null => look?.() ?? null;
