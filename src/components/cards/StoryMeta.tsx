import { MapPin, Moon, Skull, Sun, Sunrise, Sunset, type LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { KIND_BY_ID, type Card, type PlayerCard } from "@/lib/cards/cards";
import type { Chat } from "@/lib/story/chats";
import { glance, type Glance } from "@/lib/story/narrator";
import { phaseOf, type SkyPhase } from "@/lib/app/sky";
import { cn } from "@/lib/utils";

/** When and where each of these stories stands, read from their saves. Empty until it arrives. */
export function useGlances(chatIds: string[]): Record<string, Glance> {
  const [map, setMap] = useState<Record<string, Glance>>({});
  const key = chatIds.join(",");
  useEffect(() => {
    let live = true;
    void glance(key ? key.split(",") : []).then((m) => live && setMap(m));
    return () => {
      live = false;
    };
  }, [key]);
  return map;
}

/** Who a story is played as: its Player Card, or the profile name. */
export function playedAs(chat: Pick<Chat, "playerId">, players: PlayerCard[], callName: string): string {
  const pc = chat.playerId ? players.find((p) => p.id === chat.playerId) : undefined;
  return pc?.name.trim() || callName.trim() || "Traveler";
}

/** The World or Scenario a character, or one of their stories, is set in. Nothing without one. */
export function SetIn({ setting }: { setting: Card | null | undefined }) {
  if (!setting) return null;
  const Icon = KIND_BY_ID[setting.kind].icon;
  return (
    <span className="flex min-w-0 items-center gap-1.5 text-[13px] text-muted-foreground">
      <Icon className="size-3.5 shrink-0" strokeWidth={2.2} aria-hidden />
      <span className="truncate">In {setting.name.trim() || "Untitled"}</span>
    </span>
  );
}

const SKY_ICON: Record<SkyPhase, LucideIcon> = { night: Moon, dawn: Sunrise, day: Sun, dusk: Sunset };

/**
 * A story's time and place in its own world: "Day 3, 14:05" and where its hero stands. Time is
 * one of the two numbers WUPI shows. Nothing until the story has a world (it's been opened once).
 */
export function StoryMeta({ at, className }: { at: Glance | undefined; className?: string }) {
  if (!at) return null;
  const Sky = SKY_ICON[phaseOf(at.sky)];
  return (
    <span className={cn("flex min-w-0 items-center gap-x-3 gap-y-1 text-[13px] text-muted-foreground", className)}>
      {at.fallen && (
        <span className="flex shrink-0 items-center gap-1.5 text-destructive">
          <Skull className="size-3.5" strokeWidth={2.2} aria-hidden />
          Fallen
        </span>
      )}
      <span className="flex shrink-0 items-center gap-1.5">
        <Sky className="size-3.5" strokeWidth={2.2} aria-hidden />
        {at.time}
      </span>
      <span className="flex min-w-0 items-center gap-1.5">
        <MapPin className="size-3.5 shrink-0" strokeWidth={2.2} aria-hidden />
        <span className="truncate">{at.place}</span>
      </span>
    </span>
  );
}
