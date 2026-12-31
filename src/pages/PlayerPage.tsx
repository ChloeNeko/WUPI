import { useState } from "react";
import { AddCard, ArtCard } from "@/components/cards/ArtCard";
import { PlayerEditor } from "@/components/cards/PlayerEditor";
import { ImportButton } from "@/components/common/ImportButton";
import { Page, PageHeader } from "@/components/common/Page";
import { importPlayer } from "@/lib/cards/importers";
import { blankPlayer, PLAYER_META, type PlayerCard } from "@/lib/cards/cards";
import { useLibrary } from "@/lib/cards/library";
import { NAV_BY_ID } from "@/lib/app/nav";

/** The user's Player Cards: the personas they play as. */
export function PlayerPage() {
  const nav = NAV_BY_ID.player;
  const { players, savePlayer, saveCodex } = useLibrary();
  const [editing, setEditing] = useState<{ player: PlayerCard; isNew: boolean } | null>(null);

  if (editing) {
    return <PlayerEditor initial={editing.player} isNew={editing.isNew} onClose={() => setEditing(null)} />;
  }

  return (
    <Page>
      <PageHeader
        title={nav.label}
        icon={nav.icon}
        color={nav.color}
        actions={
          // Character cards from other apps, as personas to play, with their lorebooks as Codex.
          <ImportButton
            label="Import Player Cards"
            accept=".png,.json,image/png,application/json"
            done={(n) => `Imported ${n} ${n === 1 ? "Player Card" : "Player Cards"}`}
            onFile={async (file) => {
              const made = await importPlayer(file);
              made.codex.forEach(saveCodex);
              savePlayer(made.player);
              return 1;
            }}
          />
        }
      />
      <div className="grid grid-cols-4 gap-5 2xl:grid-cols-5">
        <AddCard
          label="Add Player"
          icon={PLAYER_META.icon}
          color={PLAYER_META.color}
          onClick={() => setEditing({ player: blankPlayer(), isNew: true })}
        />
        {players.map((p) => (
          <ArtCard
            key={p.id}
            name={p.name}
            image={p.image}
            icon={PLAYER_META.icon}
            color={PLAYER_META.color}
            caption={p.nickname?.trim() ? <span className="truncate text-[13px] text-muted-foreground">{p.nickname.trim()}</span> : undefined}
            onClick={() => setEditing({ player: p, isNew: false })}
          />
        ))}
      </div>
    </Page>
  );
}
