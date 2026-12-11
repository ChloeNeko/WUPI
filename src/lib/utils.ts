import { clsx, type ClassValue } from "clsx";
import type { KeyboardEvent } from "react";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

/** True while an IME (Chinese, Japanese, Korean…) is still composing: Enter confirms the
 *  composition, it must not send. `keyCode` 229 is how Windows reports those keys. */
export function composing(e: KeyboardEvent) {
  return e.nativeEvent.isComposing || e.keyCode === 229;
}
