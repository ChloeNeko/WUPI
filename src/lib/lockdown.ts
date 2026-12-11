/**
 * Makes WUPI feel like an app instead of a web page:
 * no browser shortcuts, no right click menu, no zoom, no dragging stuff around.
 * Typing, editing and clipboard shortcuts keep working inside text boxes.
 */

/** Ctrl or Cmd combos that stay usable. */
const EDIT_COMBOS = new Set(["c", "v", "x", "z", "y", "a"]);

/** Ctrl combos for moving and deleting by word while typing. */
const EDIT_NAV = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "Backspace", "Delete"]);

/** Hardware browser keys that should do nothing. */
const BROWSER_KEYS = new Set([
  "BrowserBack",
  "BrowserForward",
  "BrowserRefresh",
  "BrowserSearch",
  "BrowserFavorites",
  "BrowserHome",
  "BrowserStop",
]);

function isEditable(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement) return !target.readOnly;
  if (target instanceof HTMLInputElement) {
    const textual = ["text", "search", "email", "url", "password", "number", "tel", ""];
    return textual.includes(target.type) && !target.readOnly;
  }
  return false;
}

function onKeyDown(e: KeyboardEvent) {
  const key = e.key;
  const editing = isEditable(e.target);

  // Developer tools stay reachable while developing only.
  if (import.meta.env.DEV && (key === "F12" || ((e.ctrlKey || e.metaKey) && e.shiftKey && key.toLowerCase() === "i"))) {
    return;
  }

  if (BROWSER_KEYS.has(key) || /^F\d{1,2}$/.test(key)) {
    e.preventDefault();
    return;
  }

  // AltGr arrives as Ctrl+Alt on many layouts and is needed to type characters.
  if (e.getModifierState("AltGraph")) return;

  if (e.ctrlKey || e.metaKey) {
    const k = key.toLowerCase();
    const allowed = (EDIT_COMBOS.has(k) && (editing || k === "c")) || (editing && EDIT_NAV.has(key));
    if (!allowed) e.preventDefault();
    return;
  }

  // Alt+Arrow history navigation and Alt menu activation.
  if (e.altKey) {
    e.preventDefault();
  }
}

const preventDefault = (e: Event) => e.preventDefault();

function onWheel(e: WheelEvent) {
  if (e.ctrlKey) e.preventDefault(); // Ctrl+wheel and pinch zoom
}

function onDragStart(e: DragEvent) {
  if (!isEditable(e.target)) e.preventDefault();
}

export function installLockdown() {
  window.addEventListener("keydown", onKeyDown, { capture: true });
  window.addEventListener("contextmenu", preventDefault, { capture: true });
  window.addEventListener("wheel", onWheel, { capture: true, passive: false });
  window.addEventListener("dragstart", onDragStart, { capture: true });
  window.addEventListener("drop", preventDefault);
  window.addEventListener("dragover", preventDefault);

  return () => {
    window.removeEventListener("keydown", onKeyDown, { capture: true });
    window.removeEventListener("contextmenu", preventDefault, { capture: true });
    window.removeEventListener("wheel", onWheel, { capture: true });
    window.removeEventListener("dragstart", onDragStart, { capture: true });
    window.removeEventListener("drop", preventDefault);
    window.removeEventListener("dragover", preventDefault);
  };
}
