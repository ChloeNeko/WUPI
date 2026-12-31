import { CircleUser } from "lucide-react";
import { useCallback, useRef, useState, type CSSProperties } from "react";
import { SendIcon } from "@/components/chat/SendIcon";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { KIND_BY_ID, PLAYER_META, playerLabel, settingOf, type Card, type PlayerCard } from "@/lib/cards/cards";
import { newChat, useChats } from "@/lib/story/chats";
import { useDismiss } from "@/lib/hooks";
import { useLibrary } from "@/lib/cards/library";
import { usePrefs } from "@/lib/app/prefs";

interface PlayButtonProps {
  card: Card;
  onStart: (chatId: string) => void;
}

/**
 * Starts a new story with a card. With Player Cards made, it first asks who to play as:
 * yourself (the profile name) or one of them.
 */
export function PlayButton({ card, onStart }: PlayButtonProps) {
  const { players, cards } = useLibrary();
  const { prefs } = usePrefs();
  const { saveChat } = useChats();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(ref, open, close);

  const start = (player: PlayerCard | null) => {
    const chat = newChat(card, player, prefs.callName, settingOf(card, cards));
    saveChat(chat);
    close();
    onStart(chat.id);
  };

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        aria-label="Play"
        aria-expanded={players.length ? open : undefined}
        data-open={open}
        className="art-play"
        style={{ "--c": KIND_BY_ID[card.kind].color } as CSSProperties}
        onClick={() => (players.length ? setOpen((o) => !o) : start(null))}
      >
        <SendIcon />
      </button>
      {players.length > 0 && (
        <div className="absolute top-[calc(100%+8px)] right-0 z-50 w-56">
          <PopMenu open={open} origin="right" className="relative w-full">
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
