import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { closeAsked } from "./lib/app/system";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import { captureLogs } from "./lib/app/log";

captureLogs();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);

/**
 * The window starts hidden (lib.rs app_ready), so the launch never flashes a white or half sized
 * window. As soon as the page is running it appears, already dark (the page and the window share
 * one color), and the app fades in. Asked right away rather than after a timer or a frame: a
 * hidden page's timers are slowed and it may not draw at all.
 */
const fadeIn = () => window.setTimeout(() => document.documentElement.setAttribute("data-shown", ""), 60);
if (isTauri()) {
  void listen("wupi-save-and-quit", () => {
    void closeAsked().catch(console.error);
  }).then(() => invoke("app_ready")).catch(console.error).finally(fadeIn);
}
else fadeIn();
