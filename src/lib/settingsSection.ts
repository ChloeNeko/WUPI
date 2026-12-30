/** Settings opened at a section (an ApiNotice's Settings button opens Online): SettingsPage
 *  starts on it the next time it opens, once. */
export type SettingsSection = "profile" | "general" | "appearance" | "local" | "online" | "prompts" | "storage" | "about";

let next: SettingsSection | null = null;

export function openSettingsAt(section: SettingsSection) {
  next = section;
}

/** The section Settings should open on, if one was asked for, then forgotten. */
export function takeSettingsSection(): SettingsSection | null {
  const s = next;
  next = null;
  return s;
}