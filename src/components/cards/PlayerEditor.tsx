import { useState } from "react";
import { EditorShell } from "@/components/cards/EditorShell";
import { Field, Input, Textarea } from "@/components/common/Field";
import { PLAYER_META, type PlayerCard } from "@/lib/cards";
import { useLibrary } from "@/lib/library";

interface PlayerEditorProps {
  initial: PlayerCard;
  isNew: boolean;
  onClose: () => void;
}

export function PlayerEditor({ initial, isNew, onClose }: PlayerEditorProps) {
  const { savePlayer, deletePlayer } = useLibrary();
  const [player, setPlayer] = useState<PlayerCard>(initial);
  const patch = (p: Partial<PlayerCard>) => setPlayer((c) => ({ ...c, ...p }));

  return (
    <EditorShell
      title={isNew ? "New Player" : player.name.trim() || PLAYER_META.label}
      icon={PLAYER_META.icon}
      color={PLAYER_META.color}
      image={player.image}
      onImage={(image) => patch({ image })}
      canSave={player.name.trim().length > 0}
      onSave={() => {
        savePlayer({ ...player, name: player.name.trim() });
        onClose();
      }}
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
      <Field label="Description" htmlFor="player-desc">
        <Textarea
          id="player-desc"
          className="min-h-64"
          value={player.description}
          onChange={(e) => patch({ description: e.target.value })}
        />
      </Field>
    </EditorShell>
  );
}
