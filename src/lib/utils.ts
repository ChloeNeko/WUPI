import { clsx, type ClassValue } from "clsx";
import type { KeyboardEvent } from "react";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

/** Brings a message of the story on screen into view and marks it for a moment. False when it
 *  isn't there. */
export function showMessage(id: string): boolean {
  const el = document.getElementById(`turn-${id}`);
  if (!el) return false;
  el.scrollIntoView({ block: "center" });
  // The browser tells of the scroll a frame later; until then the play screen would still keep
  // the newest message in view.
  el.closest(".chat-scroll")?.dispatchEvent(new Event("scroll"));
  el.classList.add("is-found");
  window.setTimeout(() => el.classList.remove("is-found"), 2600);
  return true;
}

/** True while an IME (Chinese, Japanese, Korean…) is still composing: Enter confirms the
 *  composition, it must not send. `keyCode` 229 is how Windows reports those keys. */
export function composing(e: KeyboardEvent) {
  return e.nativeEvent.isComposing || e.keyCode === 229;
}
