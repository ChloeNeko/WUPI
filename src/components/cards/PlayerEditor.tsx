import { CodexPicker } from "@/components/cards/CodexPicker";
import { EditorShell } from "@/components/cards/EditorShell";
import { Assist } from "@/components/common/Assist";
import { Field, Input, LongNote, Textarea } from "@/components/common/Field";
import { assistPerson } from "@/lib/cards/designer";
import { PLAYER_META, type PlayerCard } from "@/lib/cards/cards";
import { useEditing, useLibrary } from "@/lib/cards/library";

interface PlayerEditorProps {
  initial: PlayerCard;
  isNew: boolean;
  onClose: () => void;
}

export function PlayerEditor({ initial, isNew, onClose }: PlayerEditorProps) {
  const { players, savePlayer, deletePlayer } = useLibrary();
  const [editing, patch, changed] = useEditing(initial, isNew, players, onClose);
  const player = editing ?? initial;

  return (
    <EditorShell
      title={isNew ? "New Player" : player.name.trim() || PLAYER_META.label}
      icon={PLAYER_META.icon}
      color={PLAYER_META.color}
      image={player.image}
      onImage={(image) => patch({ image })}
      canSave={player.name.trim().length > 0}
      onSave={() => {
        savePlayer({ ...player, name: player.name.trim(), nickname: player.nickname?.trim() || undefined });
        onClose();
      }}
      changed={changed}
      onBack={onClose}
      onDelete={
        isNew
          ? undefined
          : () => {
              deletePlayer(player.id);
              onClose();
            }
      }
    >
      <Field label="Name" htmlFor="player-name">
        <Input id="player-name" value={player.name} maxLength={80} onChange={(e) => patch({ name: e.target.value })} autoFocus={isNew} />
      </Field>
      {/* Only for you, to tell your Player Cards apart; the story never sees it. */}
      <Field label="Nickname" htmlFor="player-nickname">
        <Input id="player-nickname" value={player.nickname ?? ""} maxLength={60} placeholder="Optional" onChange={(e) => patch({ nickname: e.target.value })} />
      </Field>
      {/* Their own lore (a past, a homeland, a power), told to the story only when it comes up,
          so the description can stay about who they are. */}
      <Field label="Codex" htmlFor="player-codex">
        <CodexPicker id="player-codex" value={player.codex ?? []} onChange={(codex) => patch({ codex })} />
      </Field>
      <Field
        label="Description"
        htmlFor="player-desc"
        action={
          <Assist
            label="Write Description"
            color={PLAYER_META.color}
            run={async (instructions) => {
              const before = player.description;
              const text = await assistPerson("player", player.name, player.description, instructions);
              patch({ description: text });
              return () => patch({ description: before });
            }}
          />
        }
      >
        <Textarea
          id="player-desc"
          className="min-h-64"
          value={player.description}
          onChange={(e) => patch({ description: e.target.value })}
        />
        <LongNote text={player.description} />
        <p className="mt-2 text-sm text-muted-foreground">
          Wrap private background in <code>[private]…[/private]</code> to keep it on this card and out of story prompts.
        </p>
      </Field>
    </EditorShell>
  );
}
