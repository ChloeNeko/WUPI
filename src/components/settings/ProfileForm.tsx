import { useState, type ReactNode } from "react";
import { Assist } from "@/components/common/Assist";
import { Chips } from "@/components/common/Chips";
import { assistPerson } from "@/lib/designer";
import { Input, Textarea, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { Divider } from "@/components/settings/parts";
import { Row, SystemsForm } from "@/components/settings/SystemsForm";
import { DISTANCES, PRONOUNS, RESPONSE_LENGTHS, usePrefs } from "@/lib/prefs";

/** One question: label on top (with the Designer's wand at its end, if any), answer below, divider between. */
function Question({ label, htmlFor, action, children }: { label: string; htmlFor?: string; action?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-3 border-b border-[var(--border)] py-5 last:border-b-0">
      <div className="flex items-center gap-2">
        <label htmlFor={htmlFor} className="flex-1 font-display text-[15px] font-semibold tracking-wide">
          {label}
        </label>
        {action}
      </div>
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

      {/* How the WUPI assistant knows the user, in its chat. */}
      <Question
        label="Description"
        htmlFor="profile-description"
        action={
          <Assist
            label="Tidy Description"
            color={color}
            run={async (instructions) => {
              const before = prefs.description;
              const text = await assistPerson("profile", prefs.callName, prefs.description, instructions);
              setPrefs({ description: text.slice(0, 4000) });
              return () => setPrefs({ description: before });
            }}
          />
        }
      >
        <Textarea
          id="profile-description"
          value={prefs.description}
          placeholder="How the WUPI Assistant describes you."
          maxLength={4000}
          onChange={(e) => setPrefs({ description: e.target.value })}
        />
      </Question>
    </>
  );
}

/**
 * General: how the narrator writes for this player (sent with every story as its <style>, so a
 * change here takes effect from the next message on; the card's own description sets the tone),
 * the story notifications, and the engine's systems.
 */
export function GeneralForm({ color }: { color: string }) {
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

      <Question label="Response Length">
        <Segmented
          className="self-start"
          value={prefs.length}
          onChange={(length) => setPrefs({ length })}
          options={RESPONSE_LENGTHS.map((l) => ({ ...l, color }))}
        />
      </Question>

      <Question label="Measurement">
        <Segmented
          className="self-start"
          value={prefs.distance}
          onChange={(distance) => setPrefs({ distance })}
          options={DISTANCES.map((d) => ({ ...d, color }))}
        />
      </Question>

      {/* After each reply, a small notice of what the story picked up from it (time passing, an
          item taken, someone arriving), with Undo. */}
      <Row label="Story Notifications">
        <Toggle label="Story Notifications" checked={prefs.changeNotices} onChange={(changeNotices) => setPrefs({ changeNotices })} />
      </Row>

      {/* Two soft notes when a reply is ready while another window is in use (lib/chime). */}
      <Row label="Reply Sound">
        <Toggle label="Reply Sound" checked={prefs.replySound} onChange={(replySound) => setPrefs({ replySound })} />
      </Row>

      {/* A magenta squiggle under misspelled words; right click one for fixes (SpellLayer). */}
      <Row label="Autocorrect">
        <Toggle label="Autocorrect" checked={prefs.autocorrect} onChange={(autocorrect) => setPrefs({ autocorrect })} />
      </Row>

      {/* Five word chips above the message box, like a phone keyboard (PredictBar). */}
      <Row label="Phrase Prediction">
        <Toggle label="Phrase Prediction" checked={prefs.prediction} onChange={(prediction) => setPrefs({ prediction })} />
      </Row>

      <Divider>Systems</Divider>
      <SystemsForm />
    </>
  );
}
