import { useState, type ReactNode } from "react";
import { Chips } from "@/components/common/Chips";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { PRONOUNS, usePrefs } from "@/lib/prefs";

/** One question: label on top, answer below, divider between. */
function Question({ label, htmlFor, children }: { label: string; htmlFor?: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-3 border-b border-[var(--border)] py-5 last:border-b-0">
      <label htmlFor={htmlFor} className="font-display text-[15px] font-semibold tracking-wide">
        {label}
      </label>
      {children}
    </div>
  );
}

/** Who the user is. Changes save as you go. */
export function ProfileForm({ color }: { color: string }) {
  const { prefs, setPrefs } = usePrefs();
  const [otherPronouns, setOtherPronouns] = useState(
    () => prefs.pronouns !== "" && !(PRONOUNS as readonly string[]).includes(prefs.pronouns),
  );
  const pronounChoice = otherPronouns ? "Other" : prefs.pronouns;

  return (
    <>
      <Question label="Name" htmlFor="profile-name">
        <Input
          id="profile-name"
          value={prefs.callName}
          placeholder="Traveler"
          maxLength={40}
          onChange={(e) => setPrefs({ callName: e.target.value })}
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
              setPrefs({ pronouns: "" });
            } else {
              setOtherPronouns(false);
              setPrefs({ pronouns: prefs.pronouns === o ? "" : o });
            }
          }}
        />
        {otherPronouns && (
          <Input aria-label="Pronouns" value={prefs.pronouns} maxLength={30} autoFocus onChange={(e) => setPrefs({ pronouns: e.target.value })} />
        )}
      </Question>
    </>
  );
}

/**
 * How the narrator writes for this player: sent with every story as its <style>, so a change
 * here takes effect from the next message on.
 */
export function StoryForm({ color }: { color: string }) {
  const { prefs, setPrefs } = usePrefs();
  return (
    <>
      <Question label="Perspective">
        <Segmented
          className="self-start"
          value={prefs.perspective}
          onChange={(perspective) => setPrefs({ perspective })}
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
          value={prefs.tone}
          onChange={(tone) => setPrefs({ tone })}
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
          value={prefs.length}
          onChange={(length) => setPrefs({ length })}
          options={[
            { id: "short", label: "Short", color },
            { id: "medium", label: "Medium", color },
            { id: "long", label: "Long", color },
          ]}
        />
      </Question>

      <Question label="Show Changes">
        <Toggle label="Show Changes" checked={prefs.changeNotices} onChange={(changeNotices) => setPrefs({ changeNotices })} />
      </Question>
    </>
  );
}
