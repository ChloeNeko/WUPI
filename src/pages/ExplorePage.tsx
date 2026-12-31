import { Search, Telescope } from "lucide-react";
import { useState } from "react";
import { Input } from "@/components/common/Field";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { CARD_KINDS, type CardKind } from "@/lib/cards/cards";
import { NAV_BY_ID } from "@/lib/app/nav";

type Source = "cards" | "codex";

export function ExplorePage() {
  const nav = NAV_BY_ID.explore;
  const [source, setSource] = useState<Source>("cards");
  const [kind, setKind] = useState<"all" | CardKind>("all");

  return (
    <Page>
      <PageHeader title={nav.label} icon={nav.icon} color={nav.color} />

      <div className="relative mb-6">
        <Search className="pointer-events-none absolute top-1/2 left-5 size-5 -translate-y-1/2 text-faint" />
        <Input
          placeholder={source === "cards" ? "Search Characters, Scenarios, Worlds" : "Search Codex"}
          className="h-14 rounded-3xl pl-14 text-base"
        />
      </div>

      <div className="mb-8 flex flex-wrap items-center gap-3">
        <Segmented
          value={source}
          onChange={setSource}
          options={[
            { id: "cards", label: "Cards", color: NAV_BY_ID.cards.color },
            { id: "codex", label: "Codex", color: NAV_BY_ID.codex.color },
          ]}
        />
        {source === "cards" && (
          <Segmented
            size="sm"
            value={kind}
            onChange={setKind}
            options={[
              { id: "all", label: "All", color: nav.color },
              ...CARD_KINDS.map((k) => ({ id: k.id, label: k.plural, color: k.color })),
            ]}
          />
        )}
      </div>

      <EmptyState icon={Telescope} title="Nothing to Explore Yet" color={nav.color} />
    </Page>
  );
}
