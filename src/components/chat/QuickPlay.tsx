import { CircleUser, Zap } from "lucide-react";
import { useCallback, useRef, useState, type CSSProperties } from "react";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { PLAYER_META, playerLabel, quickCard, type PlayerCard } from "@/lib/cards/cards";
import { newChat, useChats } from "@/lib/story/chats";
import { useDismiss } from "@/lib/hooks";
import { useLibrary } from "@/lib/cards/library";
import { usePrefs } from "@/lib/app/prefs";

/**
 * Quick Play: a story with no card made first. It opens empty, and the player's first message
 * says what they want to play; the Designer writes the story's card and its opening from it
 * (ChatScreen). With Player Cards made, it first asks who to play as.
 */
export function QuickPlay({ onStart, className }: { onStart: (chatId: string) => void; className?: string }) {
  const { players, saveCard } = useLibrary();
  const { prefs } = usePrefs();
  const { saveChat } = useChats();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(ref, open, close);

  const start = (player: PlayerCard | null) => {
    const card = quickCard();
    const chat = newChat(card, player, prefs.callName);
    saveCard(card);
    saveChat(chat);
    close();
    onStart(chat.id);
  };

  return (
    <div ref={ref} className="relative grid">
      <button
        type="button"
        className={className ?? "home-new home-lit glass"}
        style={{ "--c": "var(--primary)" } as CSSProperties}
        aria-expanded={players.length ? open : undefined}
        onClick={() => (players.length ? setOpen((o) => !o) : start(null))}
      >
        <span className="home-new-icon">
          <Zap className="size-5" strokeWidth={1.9} aria-hidden />
        </span>
        Quick Play
      </button>
      {players.length > 0 && (
        <div className="absolute top-[calc(100%+8px)] left-0 z-50 w-56">
          <PopMenu open={open} origin="left" className="relative w-full">
            <MenuItem icon={CircleUser} label={prefs.callName.trim() || "Traveler"} color="var(--primary)" onClick={() => start(null)} />
            {players.map((p) => (
              <MenuItem key={p.id} icon={PLAYER_META.icon} label={playerLabel(p)} color={PLAYER_META.color} onClick={() => start(p)} />
            ))}
          </PopMenu>
        </div>
      )}
    </div>
  );
}
