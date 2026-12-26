import { Backpack, BookOpen, Map as MapIcon } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { JournalTab } from "@/components/chat/Journal";
import { NudgePanel, type NudgeProps } from "@/components/chat/Nudge";
import { NudgeIcon } from "@/components/chat/NudgeIcon";
import { ToolsIcon } from "@/components/chat/ToolsIcon";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { cn } from "@/lib/utils";

interface ToolsMenuProps extends NudgeProps {
  /** The story can't be nudged now: it's over, or not written yet. */
  nudgeOff: boolean;
  /** Opens the Chronicle at a tab. Null when the story has no world behind it. */
  onJournal: ((tab: JournalTab) => void) | null;
  /** The Chronicle can't be read while a reply is being written. */
  journalOff: boolean;
}

/**
 * The cat left of the message box: everything the player can reach for beside the story itself.
 * A new tool is one more MenuItem here. A nudge is written right above the button, in place of
 * the menu; the rest open windows of their own.
 */
export function ToolsMenu({ nudgeOff, onJournal, journalOff, ...nudge }: ToolsMenuProps) {
  const [open, setOpen] = useState<"menu" | "nudge" | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  const count = nudge.pending.length + nudge.kept.length;
  const nothing = nudgeOff && !onJournal;

  // Closes on a click anywhere else, and on Escape wherever the focus is.
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(null);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      setOpen(null);
      btnRef.current?.focus();
    };
    document.addEventListener("mousedown", away);
    window.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", away);
      window.removeEventListener("keydown", key);
    };
  }, [open]);

  useEffect(() => {
    if (nudgeOff) setOpen((o) => (o === "nudge" ? null : o));
  }, [nudgeOff]);

  const journal = (tab: JournalTab) => () => {
    setOpen(null);
    // The window gives the focus back to whatever had it, and the menu's items are gone by then.
    btnRef.current?.focus();
    onJournal?.(tab);
  };

  return (
    <div className="chat-tools-root" ref={rootRef}>
      <PopMenu open={open === "menu"} origin="below" className="bottom-[calc(100%+12px)] left-0 w-52">
        <MenuItem icon={NudgeIcon} label="Nudge" color="var(--primary)" count={count} disabled={nudgeOff} onClick={() => setOpen("nudge")} />
        {onJournal && (
          <>
            <MenuItem icon={BookOpen} label="Chronicle" color="var(--pastel-lavender)" disabled={journalOff} onClick={journal("Story")} />
            <MenuItem icon={MapIcon} label="Map" color="var(--pastel-mint)" disabled={journalOff} onClick={journal("Map")} />
            <MenuItem icon={Backpack} label="Belongings" color="var(--pastel-sky)" disabled={journalOff} onClick={journal("Belongings")} />
          </>
        )}
      </PopMenu>
      {open === "nudge" && <NudgePanel {...nudge} />}
      <button
        ref={btnRef}
        type="button"
        className={cn("chat-tools-btn", open && "is-open", count > 0 && "is-set")}
        aria-label="Tools"
        aria-expanded={open !== null}
        disabled={nothing}
        onClick={() => setOpen((o) => (o ? null : "menu"))}
      >
        <ToolsIcon />
        {count > 0 && <span className="chat-tools-count">{count}</span>}
      </button>
    </div>
  );
}
