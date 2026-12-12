import { invoke, isTauri } from "@tauri-apps/api/core";

/**
 * The frontend's side of the session log (src-tauri/src/logs.rs): anything written here lands in
 * this run's log in the WUPI folder's Logs, next to what the engine and the AI did at that moment.
 */
export function log(level: "info" | "warn" | "error", message: string) {
  if (isTauri()) void invoke("app_log", { level, message }).catch(() => {});
}

function text(args: unknown[]) {
  return args
    .map((a) => {
      if (a instanceof Error) return `${a.message}\n${a.stack ?? ""}`;
      if (typeof a === "string") return a;
      try {
        return JSON.stringify(a);
      } catch {
        return String(a);
      }
    })
    .join(" ");
}

/** Sends console warnings and errors, uncaught errors and failed promises to the session log. */
export function captureLogs() {
  if (!isTauri()) return;
  for (const level of ["warn", "error"] as const) {
    const original = console[level].bind(console);
    console[level] = (...args: unknown[]) => {
      original(...args);
      log(level, text(args));
    };
  }
  window.addEventListener("error", (e) => log("error", `${e.message} at ${e.filename}:${e.lineno}:${e.colno}${e.error?.stack ? `\n${e.error.stack}` : ""}`));
  window.addEventListener("unhandledrejection", (e) => log("error", `unhandled promise: ${text([e.reason])}`));
  log("info", `frontend loaded (${navigator.userAgent})`);
}
