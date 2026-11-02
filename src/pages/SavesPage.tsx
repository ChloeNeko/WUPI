import { Archive, FileQuestion, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { Button } from "@/components/common/Button";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { CARD_KINDS, KIND_BY_ID, type CardKind } from "@/lib/cards";
import { useChats } from "@/lib/chats";
import { useLibrary } from "@/lib/library";
import { NAV_BY_ID } from "@/lib/nav";
import { chatsWithCards, orphanedChats } from "@/lib/recent";

/** The delete button saves take: one click asks, a second within a few seconds deletes. */
function DeleteSave({ asking, onAsk, onDelete }: { asking: boolean; onAsk: () => void; onDelete: () => void }) {
  return (
    <Button
      variant="glass"
      size="icon"
      aria-label={asking ? "Confirm Delete" : "Delete Save"}
      className={
        asking
          ? "bg-[color-mix(in_oklch,var(--destructive)_18%,transparent)] text-destructive hover:bg-[color-mix(in_oklch,var(--destructive)_26%,transparent)] hover:text-destructive"
          : "hover:text-destructive"
      }
      onClick={() => {
        if (asking) onDelete();
        else onAsk();
      }}
    >
      <Trash2 className={asking ? "animate-pulse" : undefined} />
    </Button>
  );
}

/** Every story in progress. Stories save themselves as you play. */
export function SavesPage({ onPlay }: { onPlay: (chatId: string) => void }) {
  const nav = NAV_BY_ID.saves;
  const [kind, setKind] = useState<"all" | CardKind>("all");
  const { ready, chats, deleteChat } = useChats();
  const { cards } = useLibrary();
  const saves = chatsWithCards(chats, cards).filter((s) => kind === "all" || s.card.kind === kind);
  // Stories whose card was deleted: they can't be played anymore, but they still take up space.
  const orphans = orphanedChats(chats, cards);
  const [ask, setAsk] = useState<string | null>(null);

  useEffect(() => {
    if (!ask) return;
    const t = window.setTimeout(() => setAsk(null), 3000);
    return () => window.clearTimeout(t);
  }, [ask]);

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

      {!ready ? null : saves.length === 0 && orphans.length === 0 ? (
        <EmptyState icon={Archive} title="No Saves Yet" color={nav.color} />
      ) : (
        <>
          {saves.length > 0 && (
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
                    action={
                      <DeleteSave asking={ask === chat.id} onAsk={() => setAsk(chat.id)} onDelete={() => deleteChat(chat.id)} />
                    }
                  />
                );
              })}
            </div>
          )}

          {orphans.length > 0 && (
            <section className="mt-10">
              <h2 className="mb-4 pl-1 font-display text-sm font-medium tracking-wide text-faint">
                {orphans.length === 1 ? "A story whose card is gone" : `${orphans.length} stories whose cards are gone`}
              </h2>
              <div className="glass flex flex-col divide-y divide-[var(--border)] rounded-3xl">
                {orphans.map((chat) => (
                  <div key={chat.id} className="flex items-center gap-4 px-5 py-3.5">
                    <span className="grid size-10 shrink-0 place-items-center rounded-2xl bg-white/[0.05] text-faint">
                      <FileQuestion className="size-5" strokeWidth={1.8} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-display text-[15px] font-medium text-foreground/85">
                        {chat.messages.length === 1 ? "1 message" : `${chat.messages.length} messages`}
                      </p>
                      <p className="text-[13px] text-faint">Last played {new Date(chat.updatedAt).toLocaleDateString()}</p>
                    </div>
                    <DeleteSave asking={ask === chat.id} onAsk={() => setAsk(chat.id)} onDelete={() => deleteChat(chat.id)} />
                  </div>
                ))}
              </div>
            </section>
          )}
        </>
      )}
    </Page>
  );
}
