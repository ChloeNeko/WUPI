import { useState, type ReactNode } from "react";
import { CardChips } from "@/components/cards/CardChips";
import { CodexPicker } from "@/components/cards/CodexPicker";
import { EditorShell } from "@/components/cards/EditorShell";
import { ImagePicker } from "@/components/cards/ImagePicker";
import { Introductions } from "@/components/cards/Introductions";
import { Assist } from "@/components/common/Assist";
import { Field, Input, LongNote, Textarea } from "@/components/common/Field";
import { Meters } from "@/components/common/Meters";
import { Segmented } from "@/components/common/Segmented";
import { castOf, hasCast, isSetting, KIND_BY_ID, settingsOf, type Card } from "@/lib/cards";
import { storiesToBring, useChats, type Chat } from "@/lib/chats";
import { assistCard, draftOf } from "@/lib/designer";
import { useEditing, useLibrary } from "@/lib/library";
import { soundMeters } from "@/lib/meters";
import { usePrefs } from "@/lib/prefs";

interface CardEditorProps {
  initial: Card;
  isNew: boolean;
  onClose: () => void;
  /** A character with stories behind them was just put in a World or Scenario: those stories could
   *  go on there. Called after onClose. */
  onLinked: (setting: Card, stories: Chat[]) => void;
}

const nameOf = (c: Card) => c.name.trim() || "Untitled";

/** A quiet line under a field. */
function Note({ children }: { children: ReactNode }) {
  return <p className="pl-1 text-sm text-muted-foreground">{children}</p>;
}

export function CardEditor({ initial, isNew, onClose, onLinked }: CardEditorProps) {
  const { cards, saveCard, setSetting, deleteCard } = useLibrary();
  const { chats } = useChats();
  const [editing, patch, changed] = useEditing(initial, isNew, cards, onClose);
  const card = editing ?? initial;
  const meta = KIND_BY_ID[card.kind];
  const color = meta.color;

  const isGroup = card.kind === "character" && card.cast === "group";
  const isWorld = card.kind !== "character";
  const title = isNew ? `New ${isGroup ? "Group" : meta.label}` : card.name.trim() || meta.label;
  const characters = cards.filter((c) => c.kind === "character" && c.id !== card.id);

  /* A character's World or Scenario, and a World's Characters: one link, set from either card. It
     lives on the World's (settingOf), so from here it's kept beside the card until Save. */
  const worlds = cards.filter(isSetting);
  const [home, setHome] = useState<string | null>();
  const homes = home === undefined ? settingsOf(card, cards).map((c) => c.id) : home ? [home] : [];
  const leaving = home === undefined ? [] : settingsOf(card, cards).filter((c) => c.id !== home);
  const had = isNew ? [] : (cards.find((c) => c.id === card.id)?.members ?? []);
  // Characters just added here, who leave the World they were in.
  const joined = isWorld ? characters.filter((c) => card.members?.includes(c.id) && !had.includes(c.id)) : [];
  const moving = joined.map((who) => ({ who, from: settingsOf(who, cards).filter((c) => c.id !== card.id) })).filter((m) => m.from.length > 0);

  /* The Designer's wands: each writes one field from the card as it stands, and can be undone. */
  const { prefs } = usePrefs();
  const members = castOf(card, cards).map((c) => ({ name: c.name, description: c.description }));
  const profile = { pronouns: prefs.pronouns, perspective: prefs.perspective, length: prefs.length, distance: prefs.distance };
  const writeField = (field: "description" | "name" | "goal") => async (instructions: string) => {
    const before = card[field] ?? "";
    const text = await assistCard(field, draftOf(card), { members, instructions, profile });
    if (!text.trim()) throw new Error("nothing came back");
    patch({ [field]: text } as Partial<Card>);
    return () => patch({ [field]: before } as Partial<Card>);
  };
  const writeIntro = async (instructions: string) => {
    const before = card.introductions;
    const text = await assistCard("introduction", draftOf(card), { members, instructions, profile });
    const kept = before.filter((t) => t.trim());
    patch({ introductions: [...kept, text] });
    return () => patch({ introductions: before });
  };

  const save = () => {
    const introductions = card.introductions.map((t) => t.trim()).filter(Boolean);
    // A Group switched back to Solo keeps no members.
    const members = hasCast(card) ? (card.members ?? []) : [];
    const goal = card.kind === "scenario" ? (card.goal ?? "").trim() : undefined;
    const meters = soundMeters(card.meters);
    const saved = { ...card, name: card.name.trim(), introductions, members, goal, meters: meters.length ? meters : undefined };
    saveCard(saved);
    if (home !== undefined) setSetting(card.id, home);
    onClose();
    // Someone new in a World: the stories they already have can come along.
    const setting = isWorld ? saved : (worlds.find((c) => c.id === home && !c.members?.includes(card.id)) ?? null);
    const arrived = isWorld ? joined.map((c) => c.id) : [card.id];
    const stories = setting ? arrived.flatMap((id) => storiesToBring(chats, id, setting.id)).sort((a, b) => b.updatedAt - a.updatedAt) : [];
    if (setting && stories.length) onLinked(setting, stories);
    return !!setting && stories.length > 0;
  };

  return (
    <EditorShell
      title={title}
      icon={meta.icon}
      color={color}
      image={card.image}
      onImage={(image) => patch({ image })}
      canSave={card.name.trim().length > 0}
      onSave={save}
      changed={() => home !== undefined || changed()}
      onBack={onClose}
      belowImage={
        <>
          {/* The picture behind this card's stories. */}
          <div className="glass flex flex-col items-center gap-3 rounded-3xl p-4">
            <span className="font-display text-[13px] font-medium tracking-wide text-muted-foreground">Background</span>
            <ImagePicker
              value={card.background ?? null}
              onChange={(background) => patch({ background })}
              color={color}
              aspect={16 / 9}
              maxSide={1920}
              label="Add Background"
              className="rounded-2xl"
            />
          </div>
          {card.kind === "character" && (
            <div className="glass flex flex-col items-center gap-3 rounded-3xl p-4">
              <span className="font-display text-[13px] font-medium tracking-wide text-muted-foreground">Type</span>
              <Segmented
                value={card.cast ?? "solo"}
                onChange={(cast) => patch({ cast })}
                options={[
                  { id: "solo", label: "Solo", color },
                  { id: "group", label: "Group", color },
                ]}
              />
            </div>
          )}
        </>
      }
      onDelete={
        isNew
          ? undefined
          : () => {
              deleteCard(card.id);
              onClose();
            }
      }
    >
      {/* data-tour: what the first-run tour points at (onboarding/Tour.tsx). */}
      <div data-tour="card-name">
        <Field label="Name" htmlFor="card-name" action={<Assist label="Write Name" color={color} run={writeField("name")} />}>
          <Input id="card-name" value={card.name} maxLength={80} onChange={(e) => patch({ name: e.target.value })} autoFocus={isNew} />
        </Field>
      </div>

      <div data-tour="card-codex">
        <Field label="Codex" htmlFor="card-codex">
          <CodexPicker id="card-codex" value={card.codex} onChange={(codex) => patch({ codex })} />
        </Field>
      </div>


      {hasCast(card) && (
        <Field label={isWorld ? "Characters" : "Members"}>
          <CardChips
            cards={isWorld ? characters : characters.filter((c) => c.cast !== "group")}
            picked={card.members ?? []}
            onToggle={(id) => {
              const members = card.members ?? [];
              patch({ members: members.includes(id) ? members.filter((m) => m !== id) : [...members, id] });
            }}
            color={color}
            empty="No Characters Yet"
          />
          {moving.map(({ who, from }) => (
            <Note key={who.id}>
              {nameOf(who)} moves here from {from.map(nameOf).join(" and ")}.
            </Note>
          ))}
        </Field>
      )}

      {card.kind === "character" && worlds.length > 0 && (
        <Field label="World or Scenario">
          <CardChips cards={worlds} picked={homes} onToggle={(id) => setHome(homes.length === 1 && homes[0] === id ? null : id)} empty="" />
          {leaving.length > 0 && <Note>Leaves {leaving.map(nameOf).join(" and ")}.</Note>}
          {homes.length === 1 && <Note>New stories take place here. What this card says always comes first.</Note>}
          {homes.length > 1 && <Note>In {homes.length} at once. Pick the one new stories take place in.</Note>}
        </Field>
      )}

      <div data-tour="card-description">
        <Field label="Description" htmlFor="card-desc" action={<Assist label="Write Description" color={color} run={writeField("description")} />}>
          <Textarea id="card-desc" className="min-h-44" value={card.description} onChange={(e) => patch({ description: e.target.value })} />
          <LongNote text={card.description} />
        </Field>
      </div>

      {card.kind === "scenario" && (
        <Field label="Goal" htmlFor="card-goal" action={<Assist label="Write Goal" color={color} run={writeField("goal")} />}>
          <Textarea id="card-goal" className="min-h-24" value={card.goal ?? ""} onChange={(e) => patch({ goal: e.target.value })} />
        </Field>
      )}

      <div data-tour="card-introductions">
        <Introductions
          id="card-intro"
          value={card.introductions}
          onChange={(introductions) => patch({ introductions })}
          color={color}
          assist={<Assist label="Write Introduction" color={color} run={writeIntro} />}
        />
      </div>

      <Field label="Meters">
        <Meters value={card.meters ?? []} onChange={(meters) => patch({ meters })} />
      </Field>
    </EditorShell>
  );
}
