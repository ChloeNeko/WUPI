import { Check } from "lucide-react";
import type { CSSProperties } from "react";
import { CodexPicker } from "@/components/cards/CodexPicker";
import { EditorShell } from "@/components/cards/EditorShell";
import { ImagePicker } from "@/components/cards/ImagePicker";
import { Introductions } from "@/components/cards/Introductions";
import { Field, Input, Textarea } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { Select } from "@/components/common/Select";
import { FEELINGS, hasCast, KIND_BY_ID, type Card, type Feelings } from "@/lib/cards";
import { useEditing, useLibrary } from "@/lib/library";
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
  const isSolo = card.kind === "character" && !isGroup;
  // A Group's members, or the Characters a Scenario or World brings in: solo characters either way.
  const castLabel = card.kind === "character" ? "Members" : "Characters";
  const title = isNew ? `New ${isGroup ? "Group" : meta.label}` : card.name.trim() || meta.label;
  const soloCharacters = cards.filter((c) => c.kind === "character" && c.cast !== "group" && c.id !== card.id);
  const CharacterIcon = KIND_BY_ID.character.icon;

  const save = () => {
    const introductions = card.introductions.map((t) => t.trim()).filter(Boolean);
    // A Group switched back to Solo keeps no members.
    const members = hasCast(card) ? (card.members ?? []) : [];
    // Only a Solo character has feelings toward the player; a Group's members have their own.
    const feelings = isSolo ? (card.feelings ?? "") : "";
    saveCard({ ...card, name: card.name.trim(), introductions, members, feelings });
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
        <Field label="Name" htmlFor="card-name">
          <Input id="card-name" value={card.name} maxLength={80} onChange={(e) => patch({ name: e.target.value })} autoFocus={isNew} />
        </Field>
      </div>

      <div data-tour="card-codex">
        <Field label="Codex" htmlFor="card-codex">
          <CodexPicker id="card-codex" value={card.codex} onChange={(codex) => patch({ codex })} />
        </Field>
      </div>

      {isSolo && (
        <Field label="Feelings Toward the Player">
          <Select<Feelings>
            value={card.feelings ?? ""}
            options={FEELINGS.map((f) => ({ id: f.id, label: f.label }))}
            onChange={(feelings) => patch({ feelings })}
            label="Feelings Toward the Player"
            color={color}
          />
        </Field>
      )}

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
        <Field label="Description" htmlFor="card-desc">
          <Textarea id="card-desc" className="min-h-44" value={card.description} onChange={(e) => patch({ description: e.target.value })} />
        </Field>
      </div>

      <div data-tour="card-introductions">
        <Introductions id="card-intro" value={card.introductions} onChange={(introductions) => patch({ introductions })} color={color} />
      </div>
    </EditorShell>
  );
}
