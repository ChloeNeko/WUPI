import { Search, SearchX } from "lucide-react";
import { useMemo, useState } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { BringStories } from "@/components/cards/BringStories";
import { CardEditor } from "@/components/cards/CardEditor";
import { CardWizard } from "@/components/cards/CardWizard";
import { SetIn } from "@/components/cards/StoryMeta";
import { PlayButton } from "@/components/chat/PlayButton";
import { NewCardMenu } from "@/components/cards/NewCardMenu";
import { Input } from "@/components/common/Field";
import { ImportButton } from "@/components/common/ImportButton";
import { importCards } from "@/lib/cards/importers";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { blankCard, CARD_KINDS, KIND_BY_ID, settingOf, type Card, type CardKind } from "@/lib/cards/cards";
import type { Chat } from "@/lib/story/chats";
import { DEMO_CARDS } from "@/lib/cards/demo";
import { useLibrary } from "@/lib/cards/library";
import { NAV_BY_ID } from "@/lib/app/nav";

export type CardsFilter = "all" | CardKind;
type CastFilter = "all" | "solo" | "group";

/** What the Cards page should open straight into, if anything. */
export type CardsIntent = { filter: CardsFilter; create?: CardKind; editId?: string; wizard?: boolean };

/** `demo` (the tour) shows example cards (lib/cards/demo) in place of the player's own, none of them live. */
export function CardsPage({ intent, onPlay, demo = false }: { intent: CardsIntent; onPlay: (chatId: string) => void; demo?: boolean }) {
  const nav = NAV_BY_ID.cards;
  const library = useLibrary();
  const { saveCard, saveCodex } = library;
  const ready = demo || library.ready;
  const cards = demo ? DEMO_CARDS : library.cards;
  const [filter, setFilter] = useState<CardsFilter>(intent.filter);
  const [cast, setCast] = useState<CastFilter>("all");
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState<{ card: Card; isNew: boolean } | null>(() =>
    intent.create ? { card: blankCard(intent.create), isNew: true } : null,
  );

  /** A character just put in a World or Scenario, and the stories that could go on there. */
  const [linked, setLinked] = useState<{ setting: Card; stories: Chat[] } | null>(null);

  /** The Card Wizard: a card designed in a conversation, then finished in the editor. */
  const [wizard, setWizard] = useState(!!intent.wizard && !demo);

  // Opening an existing card from elsewhere waits for the library to load.
  const [pendingEdit, setPendingEdit] = useState(intent.editId);
  if (pendingEdit && ready) {
    const found = cards.find((c) => c.id === pendingEdit);
    setPendingEdit(undefined);
    if (found) setEditing({ card: found, isNew: false });
  }

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return cards.filter((c) => {
      if (filter !== "all" && c.kind !== filter) return false;
      if (filter === "character" && cast !== "all" && (c.cast ?? "solo") !== cast) return false;
      if (!q) return true;
      return c.name.toLowerCase().includes(q);
    });
  }, [cards, filter, cast, query]);

  if (editing) {
    return <CardEditor initial={editing.card} isNew={editing.isNew} onClose={() => setEditing(null)} onLinked={(setting, stories) => setLinked({ setting, stories })} />;
  }
  if (wizard) {
    return (
      <CardWizard
        onClose={() => setWizard(false)}
        onDone={(card) => {
          setWizard(false);
          setEditing({ card, isNew: true });
        }}
      />
    );
  }

  const kindMeta = filter === "all" ? null : KIND_BY_ID[filter];
  const create = (kind: CardKind) => setEditing({ card: blankCard(kind), isNew: true });
  const searching = query.trim().length > 0;
  // The plus lives under the empty message when there's nothing here, otherwise in the header.
  const showHeaderPlus = ready && (visible.length > 0 || searching);
  const emptyTitle = query.trim()
    ? "No Matches"
    : filter === "character" && cast === "group"
      ? "No Groups Yet"
      : `No ${kindMeta?.plural ?? "Cards"} Yet`;

  return (
    <Page>
      {linked && <BringStories {...linked} onClose={() => setLinked(null)} onPlay={onPlay} />}
      <PageHeader
        title={nav.label}
        icon={nav.icon}
        color={nav.color}
        actions={
          ready ? (
            <>
              {/* Character cards from other apps (PNG or JSON), with their lorebooks as Codex. */}
              <ImportButton
                label="Import Cards"
                accept=".png,.json,image/png,application/json"
                done={(n) => `Imported ${n} ${n === 1 ? "Card" : "Cards"}`}
                onFile={async (file) => {
                  const made = await importCards(file);
                  made.codex.forEach(saveCodex);
                  made.cards.forEach(saveCard);
                  return made.cards.length;
                }}
              />
              {showHeaderPlus && <NewCardMenu onPick={create} onWizard={demo ? undefined : () => setWizard(true)} />}
            </>
          ) : undefined
        }
      />

      <div className="mb-8 flex flex-wrap items-center gap-3">
        <Segmented
          value={filter}
          onChange={setFilter}
          options={[
            { id: "all", label: "All", color: nav.color },
            ...CARD_KINDS.map((k) => ({ id: k.id, label: k.plural, color: k.color })),
          ]}
        />
        {filter === "character" && (
          <Segmented
            size="sm"
            value={cast}
            onChange={setCast}
            options={[
              { id: "all", label: "All", color: KIND_BY_ID.character.color },
              { id: "solo", label: "Solo", color: KIND_BY_ID.character.color },
              { id: "group", label: "Group", color: KIND_BY_ID.character.color },
            ]}
          />
        )}
        <div className="relative ml-auto w-72">
          <Search className="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-faint" />
          <Input placeholder="Search Cards" value={query} onChange={(e) => setQuery(e.target.value)} className="h-10 pl-11 text-sm" />
        </div>
      </div>

      {!ready ? null : visible.length === 0 ? (
        <>
          <EmptyState
            icon={searching ? SearchX : (kindMeta?.icon ?? nav.icon)}
            title={emptyTitle}
            color={kindMeta?.color ?? nav.color}
          />
          {!searching && (
            <div className="mt-7 flex justify-center">
              <NewCardMenu
                onPick={create}
                onWizard={demo ? undefined : () => setWizard(true)}
                kind={filter === "all" ? undefined : filter}
                align="center"
                size={56}
              />
            </div>
          )}
        </>
      ) : (
        <div className="grid grid-cols-4 gap-5 2xl:grid-cols-5">
          {visible.map((c) => {
            const k = KIND_BY_ID[c.kind];
            return (
              <ArtCard
                key={c.id}
                name={c.name}
                image={c.image}
                icon={k.icon}
                color={k.color}
                badge={c.kind === "character" && c.cast === "group" ? "Group" : k.label}
                caption={<SetIn setting={settingOf(c, cards)} />}
                onClick={() => !demo && setEditing({ card: c, isNew: false })}
                action={demo ? undefined : <PlayButton card={c} onStart={onPlay} />}
              />
            );
          })}
        </div>
      )}
    </Page>
  );
}
