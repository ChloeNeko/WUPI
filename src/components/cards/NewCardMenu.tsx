import { WandSparkles } from "lucide-react";
import { useCallback, useRef, useState } from "react";
import { BubblyPlus } from "@/components/common/BubblyPlus";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { CARD_KINDS, KIND_BY_ID, type CardKind } from "@/lib/cards/cards";
import { useDismiss } from "@/lib/hooks";
import { cn } from "@/lib/utils";

interface NewCardMenuProps {
  onPick: (kind: CardKind) => void;
  /** Opens the Card Wizard, from the menu's last item. */
  onWizard?: () => void;
  /** When set, the plus creates this kind straight away instead of opening the menu. */
  kind?: CardKind;
  /** Where the menu opens: centered under the plus, or aligned to its right edge. */
  align?: "center" | "right";
  size?: number;
}

/** Bubbly plus that opens a Character / Scenario / World menu. */
export function NewCardMenu({ onPick, onWizard, kind, align = "right", size = 48 }: NewCardMenuProps) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(ref, open, close);

  return (
    <div ref={ref} className="relative">
      <BubblyPlus
        aria-label={kind ? `New ${KIND_BY_ID[kind].label}` : "New Card"}
        aria-expanded={kind ? undefined : open}
        data-open={open}
        size={size}
        color={kind ? KIND_BY_ID[kind].color : undefined}
        onClick={() => (kind ? onPick(kind) : setOpen((o) => !o))}
      />
      {!kind && (
        <div
          className={cn(
            "absolute top-[calc(100%+10px)] z-50 w-52",
            align === "center" ? "left-1/2 -translate-x-1/2" : "right-0",
          )}
        >
          <PopMenu open={open} origin={align === "center" ? "center" : "right"} className="relative w-full">
            {CARD_KINDS.map((k) => (
              <MenuItem
                key={k.id}
                icon={k.icon}
                label={k.label}
                color={k.color}
                onClick={() => {
                  close();
                  onPick(k.id);
                }}
              />
            ))}
            {onWizard && (
              <MenuItem
                icon={WandSparkles}
                label="Card Wizard"
                color="var(--pastel-sky)"
                onClick={() => {
                  close();
                  onWizard();
                }}
              />
            )}
          </PopMenu>
        </div>
      )}
    </div>
  );
}
