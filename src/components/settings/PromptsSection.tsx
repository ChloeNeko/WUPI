import { ChevronDown, RotateCcw, Trash2 } from "lucide-react";
import { useEffect, useId, useState, type CSSProperties } from "react";
import { Assist } from "@/components/common/Assist";
import { BubblyPlus } from "@/components/common/BubblyPlus";
import { Input, Textarea } from "@/components/common/Field";
import { Select } from "@/components/common/Select";
import { ConfirmButton, Note, Nothing, Row } from "@/components/settings/parts";
import {
  activeProfile,
  addProfile,
  designPrompts,
  editPrompt,
  flushPrompts,
  isChanged,
  loadPrompts,
  removeProfile,
  renameProfile,
  resetPrompt,
  pickProfile,
  usePrompts,
  writePrompt,
  type Prompt,
  type PromptGroup,
  type PromptProfile,
} from "@/lib/prompts";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";

const DEFAULT = "";

/**
 * Every prompt WUPI's AIs work from, by the part of the app it serves. The changes live in a
 * profile, picked at the top; Default is WUPI's own and never changes.
 */
export function PromptsSection({ color }: { color: string }) {
  const { state, error } = usePrompts();
  useEffect(() => {
    loadPrompts();
    return flushPrompts;
  }, []);

  if (!state) return isTauri() && !error ? <Nothing loading error={null} /> : <Note error={!!error}>{error ?? "Only in the WUPI App"}</Note>;

  const profile = activeProfile(state);
  const lost = state.lostIn === state.book.active ? state.lost : {};
  return (
    <>
      <Row label="Profile">
        <Select
          className="w-full max-w-md"
          label="Profile"
          value={profile?.id ?? DEFAULT}
          options={[{ id: DEFAULT, label: "Default" }, ...state.book.profiles.map((p) => ({ id: p.id, label: p.name.trim() || "Unnamed" }))]}
          color={color}
          onChange={(id) => pickProfile(id || null)}
        />
        <Assist label="Design Prompts" color={color} ask="What Should Your Stories Be Like?" disabled={state.writing.length > 0} run={designPrompts} />
        <BubblyPlus color={color} size={34} aria-label="New Profile" onClick={() => addProfile()} />
      </Row>
      {profile && (
        <Row label="Profile Name">
          <Input className="max-w-md" aria-label="Profile Name" value={profile.name} placeholder="Name This Profile" maxLength={60} spellCheck={false} onChange={(e) => renameProfile(profile.id, e.target.value)} />
          <ConfirmButton key={profile.id} label="Delete Profile" confirmLabel="Delete This Profile?" onConfirm={() => removeProfile(profile.id)}>
            <Trash2 />
          </ConfirmButton>
        </Row>
      )}
      {state.error && <Note error>{state.error}</Note>}
      {state.groups.map((g) => (
        <Group key={g.label} group={g} profile={profile} lost={lost} writing={state.writing} color={color} />
      ))}
    </>
  );
}

/** A dot for a changed prompt, in the warning color while words are missing from it. */
function Dot({ changed, missing, color }: { changed: boolean; missing: boolean; color: string }) {
  if (!changed) return null;
  const c = missing ? "var(--pastel-butter)" : color;
  return <span role="img" aria-label={missing ? "Missing Words" : "Changed"} className="size-2 shrink-0 rounded-full" style={{ background: c, boxShadow: `0 0 10px ${c}` }} />;
}

function Group({ group, profile, lost, writing, color }: { group: PromptGroup; profile: PromptProfile | null; lost: Record<string, string[]>; writing: string[]; color: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="settings-row border-b border-[var(--border)] last:border-b-0">
      <button type="button" aria-expanded={open} onClick={() => setOpen((o) => !o)} className="group flex min-h-16 w-full items-center gap-3 py-4 text-left outline-none">
        <span className={cn("font-display text-[15px] font-medium tracking-wide transition-colors group-hover:text-foreground", !open && "text-foreground/90")}>{group.label}</span>
        <Dot changed={group.prompts.some((p) => isChanged(profile, p))} missing={group.prompts.some((p) => lost[p.id])} color={color} />
        <span className="ml-auto grid size-9 place-items-center rounded-xl text-muted-foreground transition-colors group-hover:bg-white/[0.05] group-hover:text-foreground group-focus-visible:bg-white/[0.05]">
          <ChevronDown className={cn("size-[18px] transition-transform duration-300", open && "rotate-180")} strokeWidth={2.2} />
        </span>
      </button>
      {open && (
        <div className="prompt-list">
          {group.prompts.map((p) => (
            <PromptRow key={p.id} prompt={p} profile={profile} missing={lost[p.id]} busy={writing.includes(p.id)} color={color} />
          ))}
        </div>
      )}
    </div>
  );
}

/** One prompt: its name, and once clicked its text, the wand and the way back to Default. */
function PromptRow({ prompt, profile, missing, busy, color }: { prompt: Prompt; profile: PromptProfile | null; missing?: string[]; busy: boolean; color: string }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const changed = isChanged(profile, prompt);
  const text = profile?.edits[prompt.id] ?? prompt.text;
  return (
    <div className="prompt-item" data-open={open} style={{ "--c": color } as CSSProperties}>
      <div className="flex min-h-12 items-center gap-2 pr-3">
        <button type="button" aria-expanded={open} aria-controls={id} onClick={() => setOpen((o) => !o)} className="prompt-name">
          <span className="truncate">{prompt.label}</span>
          <Dot changed={changed} missing={!!missing} color={color} />
        </button>
        {open && changed && (
          <button type="button" className="assist-btn" aria-label={`Reset ${prompt.label} to Default`} disabled={busy} onClick={() => resetPrompt(prompt)}>
            <RotateCcw strokeWidth={2.1} />
          </button>
        )}
        {open && <Assist label={`Write ${prompt.label}`} color={color} disabled={busy} run={(instructions) => writePrompt(prompt, instructions)} />}
      </div>
      {open && (
        <div className="px-3 pb-3">
          {missing && (
            <div className="mb-2.5 flex flex-wrap items-center gap-1.5 pl-1">
              <span className="mr-1 font-display text-[13px] font-medium tracking-wide text-[var(--pastel-butter)]">Missing</span>
              {missing.map((w) => (
                <code key={w} className="prompt-word">
                  {w}
                </code>
              ))}
            </div>
          )}
          {/* Emptied, it shows Default's words faintly, which is what's used. */}
          <Textarea
            id={id}
            className={cn("prompt-text", busy && "animate-pulse")}
            aria-label={prompt.label}
            value={text}
            placeholder={prompt.text}
            maxLength={prompt.most}
            readOnly={busy}
            spellCheck={false}
            onChange={(e) => editPrompt(prompt, e.target.value)}
            onBlur={() => !text.trim() && resetPrompt(prompt)}
          />
        </div>
      )}
    </div>
  );
}
