import { Archive, FileQuestion, Trash2, UserRound } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { BringStories } from "@/components/cards/BringStories";
import { playedAs, SetIn, StoryMeta, useGlances } from "@/components/cards/StoryMeta";
import { usePrefs } from "@/lib/prefs";
import { Button } from "@/components/common/Button";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { ImportButton } from "@/components/common/ImportButton";
import { CARD_KINDS, KIND_BY_ID, settingOf, type Card, type CardKind } from "@/lib/cards";
import { importChat } from "@/lib/importers";
import { storiesToBring, useChats, type Chat } from "@/lib/chats";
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
  const { ready, chats, deleteChat, saveChat } = useChats();
  const { cards, allCards, players, saveCard } = useLibrary();
  // Cards made by imports in this batch, so two chats with the same character share one.
  const madeCards = useRef<Card[]>([]);
  // Quick Play stories show with the card the Designer wrote for them.
  const saves = chatsWithCards(chats, allCards).filter((s) => kind === "all" || s.card.kind === kind);
  // Stories whose card was deleted: they can't be played anymore, but they still take up space.
  const orphans = orphanedChats(chats, allCards);
  const [ask, setAsk] = useState<string | null>(null);
  // A story on its way into the World or Scenario its character is in now.
  const [bringing, setBringing] = useState<{ setting: Card; stories: Chat[] } | null>(null);
  const { prefs } = usePrefs();
  // Several saves of one card look the same by their art: who each is played as, and when and
  // where it stands in its own world, tells them apart.
  const at = useGlances(saves.map((s) => s.chat.id));

  useEffect(() => {
    if (!ask) return;
    const t = window.setTimeout(() => setAsk(null), 3000);
    return () => window.clearTimeout(t);
  }, [ask]);

  return (
    <Page>
      {bringing && <BringStories {...bringing} leave="Not Now" onClose={() => setBringing(null)} onPlay={onPlay} />}
      <PageHeader
        title={nav.label}
        icon={nav.icon}
        color={nav.color}
        actions={
          // Chat logs from other apps, each as a story with the card of the same name.
          <ImportButton
            label="Import Chats"
            accept=".jsonl,.json,application/json"
            done={(n) => `Imported ${n} ${n === 1 ? "Story" : "Stories"}`}
            onFile={async (file) => {
              const known = [...madeCards.current, ...cards.filter((c) => !madeCards.current.some((m) => m.id === c.id))];
              const { chat, newCard } = await importChat(file, known, players);
              if (newCard) {
                madeCards.current.push(newCard);
                saveCard(newCard);
              }
              saveChat(chat);
              return 1;
            }}
          />
        }
      />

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
                const home = settingOf(card, cards);
                const fits = home && storiesToBring([chat], card.id, home.id).length > 0 ? home : null;
                const HomeIcon = fits && KIND_BY_ID[fits.kind].icon;
                return (
                  <ArtCard
                    key={chat.id}
                    name={card.name}
                    image={card.image}
                    icon={k.icon}
                    color={k.color}
                    badge={card.quick ? "Quick Play" : card.kind === "character" && card.cast === "group" ? "Group" : k.label}
                    caption={
                      <>
                        <span className="flex items-center gap-1.5 text-[13px] text-muted-foreground">
                          <UserRound className="size-3.5 shrink-0" strokeWidth={2.2} aria-hidden />
                          <span className="truncate">{playedAs(chat, players, prefs.callName)}</span>
                        </span>
                        <SetIn setting={allCards.find((c) => c.id === chat.setting)} />
                        <StoryMeta at={at[chat.id]} className="flex-wrap" />
                      </>
                    }
                    onClick={() => onPlay(chat.id)}
                    action={
                      <div className="flex gap-2">
                        {/* A story from before its character was put in a World can still go on there. */}
                        {fits && HomeIcon && (
                          <Button variant="glass" size="icon" aria-label={`Bring Into ${fits.name.trim() || "Untitled"}`} onClick={() => setBringing({ setting: fits, stories: [chat] })}>
                            <HomeIcon />
                          </Button>
                        )}
                        <DeleteSave asking={ask === chat.id} onAsk={() => setAsk(chat.id)} onDelete={() => deleteChat(chat.id)} />
                      </div>
                    }
                  />
                );
              })}
            </div>
          )}

          {orphans.length > 0 && (
            <section className="mt-10">
              <h2 className="mb-4 pl-1 font-display text-[13px] font-semibold tracking-[0.18em] text-muted-foreground uppercase">
                {orphans.length === 1 ? "A Story Whose Card Is Gone" : "Stories Whose Cards Are Gone"}
              </h2>
              <div className="glass flex flex-col divide-y divide-[var(--border)] rounded-3xl">
                {orphans.map((chat) => (
                  <div key={chat.id} className="flex items-center gap-4 px-5 py-3.5">
                    <span className="grid size-10 shrink-0 place-items-center rounded-2xl bg-white/[0.05] text-faint">
                      <FileQuestion className="size-5" strokeWidth={1.8} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-display text-[15px] font-medium text-foreground/85">{playedAs(chat, players, prefs.callName)}</p>
                      <p className="text-[13px] text-faint">Last Played {new Date(chat.updatedAt).toLocaleDateString()}</p>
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
