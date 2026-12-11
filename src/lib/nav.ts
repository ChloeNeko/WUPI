import {
  BookMarked,
  CircleUser,
  Compass,
  House,
  Layers,
  Save,
  Settings,
  type LucideIcon,
} from "lucide-react";

export type PageId = "home" | "explore" | "cards" | "codex" | "saves" | "player" | "settings";

export interface NavItem {
  id: PageId;
  label: string;
  icon: LucideIcon;
  /** CSS color used for the hover glow and page accents. */
  color: string;
}

/** Quick access hub order, left to right. */
export const NAV: NavItem[] = [
  { id: "home", label: "Home", icon: House, color: "var(--pastel-pink)" },
  { id: "explore", label: "Explore", icon: Compass, color: "var(--pastel-sky)" },
  { id: "cards", label: "Cards", icon: Layers, color: "var(--pastel-lavender)" },
  { id: "codex", label: "Codex", icon: BookMarked, color: "var(--pastel-mint)" },
  { id: "saves", label: "Saves", icon: Save, color: "var(--pastel-peach)" },
  { id: "player", label: "Player", icon: CircleUser, color: "var(--pastel-butter)" },
  { id: "settings", label: "Settings", icon: Settings, color: "var(--pastel-periwinkle)" },
];

export const NAV_BY_ID = Object.fromEntries(NAV.map((n) => [n.id, n])) as Record<PageId, NavItem>;
