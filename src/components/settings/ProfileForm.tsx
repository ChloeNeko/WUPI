import { useState, type ReactNode } from "react";
import { Chips } from "@/components/common/Chips";
import { Input } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { PRONOUNS, usePrefs, type Profile } from "@/lib/prefs";

/** One question: label on top, answer below, divider between. */
function Question({ label, htmlFor, children }: { label: string; htmlFor?: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-3 border-b border-[var(--border)] py-5 first:pt-0 last:border-b-0">
      <label htmlFor={htmlFor} className="font-display text-[15px] font-semibold tracking-wide">
        {label}
      </label>
      {children}
    </div>
  );
}

/** Who the user is and how they like their stories. Changes save as you go. */
export function ProfileForm({ color }: { color: string }) {
  const { prefs: draft, setPrefs } = usePrefs();
  const [otherPronouns, setOtherPronouns] = useState(
    () => draft.pronouns !== "" && !(PRONOUNS as readonly string[]).includes(draft.pronouns),
  );
  const patch = (p: Partial<Profile>) => setPrefs(p);

  const pronounChoice = otherPronouns ? "Other" : draft.pronouns;

  return (
    <div className="pt-4 pb-2">
      <Question label="Name" htmlFor="profile-name">
        <Input
          id="profile-name"
          value={draft.callName}
          placeholder="Traveler"
          maxLength={40}
          onChange={(e) => patch({ callName: e.target.value })}
        />
      </Question>

      <Question label="Pronouns">
        <Chips
          options={[...PRONOUNS, "Other"]}
          value={pronounChoice ? [pronounChoice] : []}
          color={color}
          onToggle={(o) => {
            if (o === "Other") {
              setOtherPronouns(true);
              patch({ pronouns: "" });
            } else {
              setOtherPronouns(false);
              patch({ pronouns: draft.pronouns === o ? "" : o });
            }
          }}
        />
        {otherPronouns && (
          <Input aria-label="Pronouns" value={draft.pronouns} maxLength={30} autoFocus onChange={(e) => patch({ pronouns: e.target.value })} />
        )}
      </Question>

      <Question label="Perspective">
        <Segmented
          className="self-start"
          value={draft.perspective}
          onChange={(perspective) => patch({ perspective })}
          options={[
            { id: "first", label: "First Person", color },
            { id: "second", label: "Second Person", color },
            { id: "third", label: "Third Person", color },
          ]}
        />
      </Question>

      <Question label="Tone">
        <Segmented
          className="self-start"
          value={draft.tone}
          onChange={(tone) => patch({ tone })}
          options={[
            { id: "light", label: "Lighthearted", color },
            { id: "balanced", label: "Balanced", color },
            { id: "dark", label: "Dark", color },
          ]}
        />
      </Question>

      <Question label="Response Length">
        <Segmented
          className="self-start"
          value={draft.length}
          onChange={(length) => patch({ length })}
          options={[
            { id: "short", label: "Short", color },
            { id: "medium", label: "Medium", color },
            { id: "long", label: "Long", color },
          ]}
        />
      </Question>

    </div>
  );
}
