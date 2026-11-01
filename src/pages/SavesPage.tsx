import { Archive } from "lucide-react";
import { useState } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { CARD_KINDS, KIND_BY_ID, type CardKind } from "@/lib/cards";
import { useChats } from "@/lib/chats";
import { useLibrary } from "@/lib/library";
import { NAV_BY_ID } from "@/lib/nav";
import { chatsWithCards } from "@/lib/recent";

/** Every story in progress. Stories save themselves as you play. */
export function SavesPage({ onPlay }: { onPlay: (chatId: string) => void }) {
  const nav = NAV_BY_ID.saves;
  const [kind, setKind] = useState<"all" | CardKind>("all");
  const { ready, chats } = useChats();
  const { cards } = useLibrary();
  const saves = chatsWithCards(chats, cards).filter((s) => kind === "all" || s.card.kind === kind);

  return (
    <Page>
      <PageHeader title={nav.label} icon={nav.icon} color={nav.color} />

      <Segmented
        className="mb-8"
        value={kind}
        onChange={setKind}
        options={[
          { id: "all", label: "All", color: nav.color },
          ...CARD_KINDS.map((k) => ({ id: k.id, label: k.plural, color: k.color })),
        ]}
      />

      {!ready ? null : saves.length === 0 ? (
        <EmptyState icon={Archive} title="No Saves Yet" color={nav.color} />
      ) : (
        <div className="grid grid-cols-4 gap-5 2xl:grid-cols-5">
          {saves.map(({ chat, card }) => {
            const k = KIND_BY_ID[card.kind];
            return (
              <ArtCard
                key={chat.id}
                name={card.name}
                image={card.image}
                icon={k.icon}
                color={k.color}
                badge={card.kind === "character" && card.cast === "group" ? "Group" : k.label}
                onClick={() => onPlay(chat.id)}
              />
            );
          })}
        </div>
      )}
    </Page>
  );
}
