/**
 * The sky behind everything (components/shell/Backdrop.tsx). Two things steer it:
 * - its tint: the pastel of the section on screen, or of the card being played;
 * - its phase: night, dawn, day or dusk. While playing that's the story's own clock, straight
 *   from the world engine; everywhere else it's the real time of day.
 * Both are plain attributes on the root element, so CSS does all the fading.
 */

export type SkyPhase = "night" | "dawn" | "day" | "dusk";

/** The engine's part of the day (world/clock.rs) as a sky. */
export function phaseOf(part: string | null | undefined): SkyPhase {
  switch (part) {
    case "dawn":
      return "dawn";
    case "morning":
    case "midday":
    case "afternoon":
      return "day";
    case "evening":
      return "dusk";
    default:
      return "night";
  }
}

/** The sky for the real time of day, on the same hours the engine uses. */
export function clockPhase(now = new Date()): SkyPhase {
  const h = now.getHours();
  if (h >= 5 && h < 7) return "dawn";
  if (h >= 7 && h < 18) return "day";
  if (h >= 18 && h < 21) return "dusk";
  return "night";
}

export function setSkyTint(color: string) {
  document.documentElement.style.setProperty("--sky-tint", color);
}

export function setSkyPhase(phase: SkyPhase) {
  document.documentElement.dataset.sky = phase;
}
