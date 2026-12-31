import { Archive, ArchiveRestore, FileQuestion, FileText, FileWarning, GitBranch, Search, SearchX, Trash2, UserRound, type LucideIcon } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { BringStories } from "@/components/cards/BringStories";
import { playedAs, SetIn, StoryMeta, useGlances } from "@/components/cards/StoryMeta";
import { usePrefs } from "@/lib/app/prefs";
import { Button } from "@/components/common/Button";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { Input } from "@/components/common/Field";
import { ImportButton } from "@/components/common/ImportButton";
import { CARD_KINDS, castOf, KIND_BY_ID, settingOf, type Card, type CardKind } from "@/lib/cards/cards";
import { importChat } from "@/lib/cards/importers";
import { BIN_DAYS, messageText, storiesToBring, useChats, type Chat } from "@/lib/story/chats";
import { reason } from "@/lib/app/disk";
import { useLibrary } from "@/lib/cards/library";
import { bringBackStory, watchDamaged, type Damaged } from "@/lib/story/narrator";
import { NAV_BY_ID } from "@/lib/app/nav";
import { chatsWithCards, orphanedChats } from "@/lib/story/recent";
import { excerpt, useSearch, type Found, type Query } from "@/lib/story/search";
import { saveStoryText, storyText } from "@/lib/story/storyText";
import { cn } from "@/lib/utils";

/** The delete button saves take: one click asks, a second within a few seconds deletes. */
function DeleteSave({ asking, label = "Delete Save", onAsk, onDelete }: { asking: boolean; label?: string; onAsk: () => void; onDelete: () => void }) {
  return (
    <Button
      variant="glass"
      size="icon"
      aria-label={asking ? "Confirm Delete" : label}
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

/** A picture, or its icon, at the start of a row. */
function Thumb({ image, icon: Icon, color }: { image?: string | null; icon: LucideIcon; color?: string }) {
  return (
    <span className="grid size-10 shrink-0 place-items-center overflow-hidden rounded-2xl bg-white/[0.05] text-faint" style={{ color }}>
      {image ? <img src={image} alt="" draggable={false} className="size-full object-cover" /> : <Icon className="size-5" strokeWidth={1.8} />}
    </span>
  );
}

/** Stories as rows: the ones whose card is gone, and the ones in the bin. */
function Rows({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section>
      <h2 className="mb-4 pl-1 font-display text-[13px] font-semibold tracking-[0.18em] text-muted-foreground uppercase">{title}</h2>
      <div className="glass flex flex-col divide-y divide-[var(--border)] rounded-3xl">{children}</div>
    </section>
  );
}

/** How many of a story's messages a search shows before the rest are asked for. */
const FIRST_HITS = 3;

/** One story a search found, with the lines that matched. Each opens the story right there. */
function FoundStory({ found, query, card, who, onPlay }: { found: Found; query: Query; card: Card; who: string; onPlay: (chatId: string, at?: string) => void }) {
  const { chat, hits } = found;
  const [all, setAll] = useState(false);
  const k = KIND_BY_ID[card.kind];
  const byId = useMemo(() => new Map(chat.messages.map((m) => [m.id, m])), [chat.messages]);
  return (
    <div className="glass rounded-3xl p-2">
      <button type="button" className="flex w-full items-center gap-4 rounded-2xl px-3 py-2 text-left outline-none transition-colors hover:bg-white/[0.05] focus-visible:bg-white/[0.05]" onClick={() => onPlay(chat.id)}>
        <Thumb image={card.image} icon={k.icon} color={k.color} />
        <span className="min-w-0 flex-1">
          <span className="block truncate font-display text-[15px] font-medium">{card.name.trim() || "Untitled"}</span>
          <span className="block truncate text-[13px] text-muted-foreground">
            {who} · {new Date(chat.updatedAt).toLocaleDateString()}
          </span>
        </span>
      </button>
      {(all ? hits.slice(0, 200) : hits.slice(0, FIRST_HITS)).map((id) => {
        const m = byId.get(id);
        if (!m) return null;
        return (
          <button
            key={id}
            type="button"
            className="block w-full rounded-2xl py-2 pr-4 pl-[68px] text-left text-[14px] leading-relaxed text-muted-foreground outline-none transition-colors hover:bg-white/[0.05] hover:text-foreground focus-visible:bg-white/[0.05]"
            onClick={() => onPlay(chat.id, id)}
          >
            {excerpt(messageText(m), query).map(([t, hit], i) =>
              hit ? (
                <mark key={i} className="bg-transparent font-semibold text-[var(--primary)]">
                  {t}
                </mark>
              ) : (
                t
              ),
            )}
          </button>
        );
      })}
      {!all && hits.length > FIRST_HITS && (
        <Button variant="ghost" size="sm" className="mt-1 ml-[56px]" onClick={() => setAll(true)}>
          {hits.length - FIRST_HITS} More
        </Button>
      )}
    </div>
  );
}

/** Every story in progress. Stories save themselves as you play. */
export function SavesPage({ onPlay }: { onPlay: (chatId: string, at?: string) => void }) {
  const nav = NAV_BY_ID.saves;
  const [kind, setKind] = useState<"all" | CardKind>("all");
  const { ready, chats, deleteChat, saveChat, bin, restoreChat, eraseChat } = useChats();
  const { cards, allCards, players, saveCard } = useLibrary();
  // Cards made by imports in this batch, so two chats with the same character share one.
  const madeCards = useRef<Card[]>([]);
  // Quick Play stories show with the card the Designer wrote for them.
  const saves = useMemo(() => chatsWithCards(chats, allCards).filter((s) => kind === "all" || s.card.kind === kind), [chats, allCards, kind]);
  // Stories whose card was deleted: they can't be played anymore, but they still take up space.
  const orphans = orphanedChats(chats, allCards);
  const [ask, setAsk] = useState<string | null>(null);
  // A story on its way into the World or Scenario its character is in now.
  const [bringing, setBringing] = useState<{ setting: Card; stories: Chat[] } | null>(null);
  const { prefs } = usePrefs();
  const [typed, setTyped] = useState("");
  const [showBin, setShowBin] = useState(false);
  // The last story is out of the bin: back to the saves.
  if (showBin && !bin.length) setShowBin(false);
  const inBin = showBin && bin.length > 0;
  // The story being restored, or saved as a text file.
  const [restoring, setRestoring] = useState<string | null>(null);
  const [problem, setProblem] = useState("");
  const callName = prefs.callName;
  // Stories that can't be read, each with a good copy to go back to.
  const [damaged, setDamaged] = useState<Damaged[]>([]);
  useEffect(() => watchDamaged(setDamaged), []);
  const bringBack = async (id: string) => {
    setRestoring(id);
    setProblem("");
    try {
      await bringBackStory(id);
      window.location.reload();
    } catch (e) {
      setProblem(reason(e));
      setRestoring(null);
    }
  };
  const saveText = async (chat: Chat) => {
    const card = allCards.find((c) => c.id === chat.cardId);
    const title = card?.name.trim() || "Untitled";
    const cast = card ? castOf(card, allCards, chat.guests).map((c) => c.name.trim()).filter(Boolean) : [];
    setRestoring(chat.id);
    setProblem("");
    try {
      await saveStoryText(title, storyText(chat, { title, who: playedAs(chat, players, callName), setting: allCards.find((c) => c.id === chat.setting)?.name.trim(), cast }));
    } catch (e) {
      setProblem(reason(e));
    } finally {
      setRestoring(null);
    }
  };
  const textButton = (chat: Chat) => (
    <Button variant="glass" size="icon" aria-label="Save as Text File" disabled={restoring !== null} onClick={() => void saveText(chat)}>
      <FileText />
    </Button>
  );
  const searched = useMemo(
    () => saves.map(({ chat, card }) => ({ chat, card, heading: [card.name, playedAs(chat, players, callName), allCards.find((c) => c.id === chat.setting)?.name].join("\n") })),
    [saves, players, callName, allCards],
  );
  const search = useSearch(typed, searched);
  const restore = async (id: string) => {
    setRestoring(id);
    setProblem("");
    try {
      await restoreChat(id);
    } catch (e) {
      setProblem(reason(e));
    } finally {
      setRestoring(null);
    }
  };
  // Several saves of one card look the same by their art: who each is played as, and when and
  // where it stands in its own world, tells them apart.
  const at = useGlances(saves.map((s) => s.chat.id));

  useEffect(() => {
    if (!ask) return;
    const t = window.setTimeout(() => setAsk(null), 3000);
    return () => window.clearTimeout(t);
  }, [ask]);

  const wrong = problem && (
    <p className="mb-6 pl-1 text-[13px] text-destructive" role="alert">
      {problem}
    </p>
  );

  return (
    <Page>
      {bringing && <BringStories {...bringing} leave="Not Now" onClose={() => setBringing(null)} onPlay={onPlay} />}
      <PageHeader
        title={nav.label}
        icon={nav.icon}
        color={nav.color}
        actions={
          <>
          {bin.length > 0 && (
            <Button size="icon-lg" aria-label={inBin ? "Back to Saves" : "Bin"} aria-pressed={inBin} className={cn(inBin && "border-[var(--border-strong)] bg-white/[0.08]")} onClick={() => { setShowBin(!inBin); setProblem(""); }}>
              {inBin ? <Archive /> : <Trash2 />}
            </Button>
          )}
          {/* Chat logs from other apps, each as a story with the card of the same name. */}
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
          </>
        }
      />

      {!inBin && (
        <div className="mb-8 flex items-center justify-between gap-6">
          <Segmented
            value={kind}
            onChange={setKind}
            options={[
              { id: "all", label: "All", color: nav.color },
              ...CARD_KINDS.map((k) => ({ id: k.id, label: k.plural, color: k.color })),
            ]}
          />
          <div className="relative w-80 min-w-0">
            <Search className="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-faint" strokeWidth={2.2} aria-hidden />
            <Input
              type="search"
              className="pl-11"
              aria-label="Search Your Stories"
              placeholder="Search Your Stories"
              maxLength={100}
              value={typed}
              onChange={(e) => setTyped(e.target.value)}
              onKeyDown={(e) => {
                if (e.key !== "Escape" || !typed) return;
                e.preventDefault();
                e.stopPropagation();
                setTyped("");
              }}
            />
          </div>
        </div>
      )}

      {wrong}
      {!ready ? null : inBin ? (
        <Rows title={`Bin: Stories Stay for ${BIN_DAYS} Days`}>
          {bin.map((b) => {
            const card = allCards.find((c) => c.id === b.cardId);
            const k = card && KIND_BY_ID[card.kind];
            const who = playedAs(b, players, callName);
            return (
              <div key={b.id} className="flex items-center gap-4 px-5 py-3.5">
                <Thumb image={card?.image} icon={k?.icon ?? FileQuestion} color={k?.color} />
                <div className="min-w-0 flex-1">
                  <p className="truncate font-display text-[15px] font-medium text-foreground/85">{card ? card.name.trim() || "Untitled" : who}</p>
                  <p className="truncate text-[13px] text-faint">
                    {card && `${who} · `}Deleted {new Date(b.deletedAt).toLocaleDateString()}
                  </p>
                </div>
                <Button size="icon" aria-label="Restore" disabled={restoring !== null} onClick={() => void restore(b.id)}>
                  <ArchiveRestore className={restoring === b.id ? "animate-pulse" : undefined} />
                </Button>
                <DeleteSave label="Delete for Good" asking={ask === b.id} onAsk={() => setAsk(b.id)} onDelete={() => eraseChat(b.id)} />
              </div>
            );
          })}
        </Rows>
      ) : search ? (
        search.found.length ? (
          <div className="flex flex-col gap-4">
            {search.found.map((f) => {
              const s = searched.find((x) => x.chat.id === f.chat.id);
              return s && <FoundStory key={f.chat.id} found={f} query={search.query} card={s.card} who={playedAs(f.chat, players, callName)} onPlay={onPlay} />;
            })}
          </div>
        ) : (
          <EmptyState icon={SearchX} title="Nothing Found" color={nav.color} />
        )
      ) : saves.length === 0 && orphans.length === 0 && damaged.length === 0 ? (
        <EmptyState icon={Archive} title="No Saves Yet" color={nav.color} />
      ) : (
        <>
          {damaged.length > 0 && (
            <div className={saves.length || orphans.length ? "mb-10" : undefined}>
              <Rows title={damaged.length === 1 ? "A Story That Can't Be Read" : "Stories That Can't Be Read"}>
                {damaged.map((d) => {
                  const card = allCards.find((c) => c.id === d.cardId);
                  const k = card && KIND_BY_ID[card.kind];
                  const who = playedAs(d, players, callName);
                  return (
                    <div key={d.id} className="flex items-center gap-4 px-5 py-3.5">
                      <Thumb image={card?.image} icon={k?.icon ?? FileWarning} color={k?.color} />
                      <div className="min-w-0 flex-1">
                        <p className="truncate font-display text-[15px] font-medium text-foreground/85">{card ? card.name.trim() || "Untitled" : who}</p>
                        <p className="truncate text-[13px] text-faint">
                          {card && `${who} · `}Good Copy From {new Date(d.copiedAt).toLocaleDateString()}
                        </p>
                      </div>
                      <Button size="icon" aria-label="Restore the Good Copy" disabled={restoring !== null} onClick={() => void bringBack(d.id)}>
                        <ArchiveRestore className={restoring === d.id ? "animate-pulse" : undefined} />
                      </Button>
                    </div>
                  );
                })}
              </Rows>
            </div>
          )}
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
                        {chat.branch && (
                          <span className="flex items-center gap-1.5 text-[13px] text-muted-foreground">
                            <GitBranch className="size-3.5 shrink-0" strokeWidth={2.2} aria-hidden />
                            <span className="truncate">{chat.branch.time ? `Branched ${chat.branch.time}` : "Branch"}</span>
                          </span>
                        )}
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
                        {textButton(chat)}
                        <DeleteSave asking={ask === chat.id} onAsk={() => setAsk(chat.id)} onDelete={() => deleteChat(chat.id)} />
                      </div>
                    }
                  />
                );
              })}
            </div>
          )}

          {orphans.length > 0 && (
            <div className={saves.length ? "mt-10" : undefined}>
              <Rows title={orphans.length === 1 ? "A Story Whose Card Is Gone" : "Stories Whose Cards Are Gone"}>
                {orphans.map((chat) => (
                  <div key={chat.id} className="flex items-center gap-4 px-5 py-3.5">
                    <Thumb icon={FileQuestion} />
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-display text-[15px] font-medium text-foreground/85">{playedAs(chat, players, prefs.callName)}</p>
                      <p className="text-[13px] text-faint">Last Played {new Date(chat.updatedAt).toLocaleDateString()}</p>
                    </div>
                    {textButton(chat)}
                    <DeleteSave asking={ask === chat.id} onAsk={() => setAsk(chat.id)} onDelete={() => deleteChat(chat.id)} />
                  </div>
                ))}
              </Rows>
            </div>
          )}
        </>
      )}
    </Page>
  );
}
