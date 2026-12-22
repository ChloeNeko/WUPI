import { Check } from "lucide-react";
import type { CSSProperties } from "react";
import { CodexPicker } from "@/components/cards/CodexPicker";
import { EditorShell } from "@/components/cards/EditorShell";
import { ImagePicker } from "@/components/cards/ImagePicker";
import { Introductions } from "@/components/cards/Introductions";
import { Assist } from "@/components/common/Assist";
import { Field, Input, LongNote, Textarea } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { castOf, hasCast, KIND_BY_ID, type Card } from "@/lib/cards";
import { assistCard, draftOf } from "@/lib/designer";
import { useEditing, useLibrary } from "@/lib/library";
import { usePrefs } from "@/lib/prefs";
import { cn } from "@/lib/utils";

interface CardEditorProps {
  initial: Card;
  isNew: boolean;
  onClose: () => void;
}

export function CardEditor({ initial, isNew, onClose }: CardEditorProps) {
  const { cards, saveCard, deleteCard } = useLibrary();
  const [editing, patch] = useEditing(initial, isNew, cards, onClose);
  const card = editing ?? initial;
  const meta = KIND_BY_ID[card.kind];
  const color = meta.color;

  const isGroup = card.kind === "character" && card.cast === "group";
  // A Group's members, or the Characters a Scenario or World brings in: solo characters either way.
  const castLabel = card.kind === "character" ? "Members" : "Characters";
  const title = isNew ? `New ${isGroup ? "Group" : meta.label}` : card.name.trim() || meta.label;
  const soloCharacters = cards.filter((c) => c.kind === "character" && c.cast !== "group" && c.id !== card.id);
  const CharacterIcon = KIND_BY_ID.character.icon;

  /* The Designer's wands: each writes one field from the card as it stands, and can be undone. */
  const { prefs } = usePrefs();
  const members = castOf(card, cards).map((c) => ({ name: c.name, description: c.description }));
  const profile = { pronouns: prefs.pronouns, perspective: prefs.perspective, length: prefs.length };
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
    saveCard({ ...card, name: card.name.trim(), introductions, members, goal });
    onClose();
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
        <Field label={castLabel}>
          {soloCharacters.length === 0 ? (
            <p className="pl-1 font-display text-sm text-faint">No Characters Yet</p>
          ) : (
            <div className="flex flex-wrap gap-2">
              {soloCharacters.map((c) => {
                const on = card.members?.includes(c.id) ?? false;
                return (
                  <button
                    key={c.id}
                    type="button"
                    aria-pressed={on}
                    onClick={() =>
                      patch({ members: on ? card.members?.filter((m) => m !== c.id) : [...(card.members ?? []), c.id] })
                    }
                    className={cn(
                      "flex h-10 items-center gap-2 rounded-2xl border pr-3.5 pl-1.5 font-display text-sm font-medium outline-none transition-all duration-200",
                      on ? "text-foreground" : "border-[var(--input)] bg-white/[0.03] text-muted-foreground hover:text-foreground",
                    )}
                    style={
                      on
                        ? ({
                            borderColor: `color-mix(in oklch, ${color} 45%, transparent)`,
                            background: `color-mix(in oklch, ${color} 14%, transparent)`,
                          } as CSSProperties)
                        : undefined
                    }
                  >
                    <span className="grid size-7 place-items-center overflow-hidden rounded-lg bg-white/[0.06]">
                      {c.image ? (
                        <img src={c.image} alt="" className="size-full object-cover" draggable={false} />
                      ) : on ? (
                        <Check className="size-4" style={{ color }} />
                      ) : (
                        <CharacterIcon className="size-4" />
                      )}
                    </span>
                    {c.name || "Untitled"}
                  </button>
                );
              })}
            </div>
          )}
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
    </EditorShell>
  );
}
