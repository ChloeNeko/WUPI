import { invoke } from "@tauri-apps/api/core";
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Meters } from "@/components/common/Meters";
import type { Card } from "@/lib/cards/cards";
import { soundMeters, type Meter } from "@/lib/story/meters";
import type { Happened } from "@/lib/story/narrator";
import { showMessage } from "@/lib/utils";
import { JournalMap, type Route } from "./JournalMap";
import "./journal.css";

type Named = [number, string];

type Routine = { actor: number; name: string; place: number; destination: string; hour: number; task: string };
type Settings = { pace: string; counters: Meter[]; routines: Routine[] };
type JournalData = {
  revision: number; options: Settings; values: { at: number; level: string }[]; people: Named[]; places: Named[];
  sightings: { owner: number; at: string; source: string; text: string }[];
  routes: Route[]; here: number | null;
  threads: { text: string; due: string | null; note: string }[];
  settled: { text: string; status: string; at: string | null; note: string }[];
  /** The place on the Map page, and what the player has seen happen there. */
  spot: number | null; there: Happened[];
  now: { at: string; weather: string; place: string | null };
  items: { id: number; name: string; count: number; worn: boolean }[];
  purse: string; property: string[];
  company: { id: number; name: string; hired: boolean; doing: string }[];
  timeline: Happened[]; history: Happened[];
  evidence: { owner: number; name: string; source: string; original: string; at: string; excluded: boolean }[];
};
const sections = ["Story", "People", "Map", "Belongings", "Settings"] as const;
export type JournalTab = (typeof sections)[number];
const kinds: Record<string, string> = { scene: "Arrival", item: "Belongings", thread: "Commitment", sighting: "Seen", change: "Meter", death: "Death" };
/** 'Heard Wren say (claim): “…”' is how the world files it. The player only needs the words. */
const spoken = (text: string) => text.replace(/^Heard .{1,80}? say \([^)]*\):\s*/, "");
const ends: Record<string, string> = { done: "Done", failed: "Failed", dropped: "Let go" };
const hours = Array.from({ length: 24 }, (_, h) => new Date(2000, 0, 1, h).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }));
const weathers: Record<string, string> = { clear: "Clear", cloudy: "Cloudy", rain: "Rain", storm: "Storm", fog: "Fog", windy: "Windy" };
const paces = { "": "Natural", slow: "Slow burn", slice: "Slice of life", agency: "High agency", cinematic: "Cinematic", fast: "Fast paced", simulation: "Simulation" };

/** The player's Character cards, as the Chronicle's People page uses them. */
export interface CharacterLibrary {
  /** Everyone whose card is in this story. */
  cast: string[];
  /** Characters brought into this story alone, and the ones that could be. */
  guests: Card[];
  others: Card[];
  /** Whether someone met here is already a Character card, and making them one. */
  kept: (who: number) => boolean;
  keep: (who: number) => Promise<void>;
  /** `description` is what their card says in this story, when it was changed for it. */
  bring: (id: string, description?: string) => void;
  leave: (id: string) => void;
  /** Their description, rewritten to belong in this story's world. */
  fit: (character: Card) => Promise<string>;
}

/** The Chronicle: what the world remembers of this story. Opened from the tools menu (ToolsMenu), and there only while open. */
export function Journal({ chatId, busy, start, person, library, onClose }: { chatId: string; busy: boolean; start: JournalTab; person?: number; library: CharacterLibrary; onClose: () => void }) {
  const modal = useRef<HTMLDialogElement>(null);
  const [tab, setTab] = useState<JournalTab>(start);
  const [data, setData] = useState<JournalData>();
  const [draft, setDraft] = useState<Settings>();
  const [page, setPage] = useState(0);
  const [search, setSearch] = useState("");
  const [input, setInput] = useState("");
  /** The person whose history is open, or null for everyone. */
  const [who, setWho] = useState<number | null>(person ?? null);
  const [loading, setLoading] = useState(false);
  const [notice, setNotice] = useState("");
  /** Someone about to be brought in, with what their card will say here. */
  const [guest, setGuest] = useState<{ card: Card; words: string } | null>(null);
  const [writing, setWriting] = useState(false);
  const request = useRef(0);

  async function load(index = 0, query = "", change?: object, person = who, place: number | null = null) {
    const token = ++request.current;
    setLoading(true);
    setNotice("");
    try {
      const result = await invoke<JournalData>("ai_journal", { chatId, search: query, page: index, who: person, place, change: change ?? null });
      if (token !== request.current) return;
      setPage(index);
      setSearch(query);
      setWho(person);
      setData(result);
      if (!draft || change && "options" in change) setDraft(result.options);
      if (change) setNotice("Saved.");
      modal.current?.querySelector("main")?.scrollTo(0, 0);
    } catch (err) {
      if (token === request.current) setNotice(String(err));
    } finally {
      if (token === request.current) setLoading(false);
    }
  }

  useEffect(() => {
    if (!modal.current?.open) modal.current?.showModal();
    void load();
    return () => { ++request.current; };
    // Once: it's made anew each time it opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function source(turn: string) {
    if (showMessage(turn)) modal.current?.close();
    else setNotice("This message is unavailable in the current chat.");
  }
  const entries = tab === "Story" ? data?.timeline : data?.evidence;
  const paged = tab === "Story" || tab === "People";
  const met = data?.people.find(([id]) => id === who)?.[1];
  const seen = data?.sightings.filter(x => who === null || x.owner === who) ?? [];
  const happened = (x: Happened, i: number) => <section key={i}>
    <small>{x.at} · {kinds[x.kind] ?? x.kind}</small><p>{x.text}</p><button onClick={() => source(x.turn)}>Show message</button>
  </section>;
  return (
    <dialog ref={modal} aria-label="Chronicle" className="story-journal" onKeyDown={e => e.stopPropagation()} onClose={onClose}>
      <header><h2>Chronicle</h2><button aria-label="Close" onClick={() => modal.current?.close()}><X size={18}/></button></header>
      <nav>{sections.map(label => <button key={label} aria-pressed={label === tab} disabled={loading}
        onClick={() => { setTab(label); setNotice(""); modal.current?.querySelector("main")?.scrollTo(0, 0); }}>{label}</button>)}</nav>
      {paged && <form onSubmit={e => { e.preventDefault(); void load(0, input); }}>
        <input type="search" aria-label="Search" placeholder={tab === "Story" ? "Search events" : "Search what they heard"} value={input} maxLength={100} onChange={e => setInput(e.target.value)} />
        <button disabled={loading}>Search</button>
      </form>}
      {(notice || loading || writing) && <p role="status">{loading ? "Reading…" : writing ? "Writing…" : notice}</p>}
      {data && <main aria-busy={loading}>
        {tab === "Story" && <>
          {!search && page === 0 && <p className="journal-now">{[data.now.at, data.now.place, weathers[data.now.weather]].filter(Boolean).join(" · ")}</p>}
          {!search && page === 0 && <div className="journal-meters">{data.options.counters.map((c, i) => {
            const { at, level } = data.values[i];
            const how = level || `${at} of ${c.max}`;
            return c.enabled && <div key={c.id}>
              <small>{c.label}</small><small>{how}</small>
              <meter min={c.min} max={c.max} value={at} aria-label={`${c.label}: ${how}`} />
            </div>;
          })}</div>}
          {!search && page === 0 && <><h3>Open threads</h3>
            {data.threads.map((t, i) => <p key={i}>{t.text}{(t.due || t.note) && <small className="journal-aside">{[t.due, t.note].filter(Boolean).join(" · ")}</small>}</p>)}
            {!data.threads.length && <p>No open commitments.</p>}
            {!!data.settled.length && <details><summary>Settled</summary>
              {data.settled.map((t, i) => <p key={i}>{t.text}<small className="journal-aside">{[ends[t.status], t.at, t.note].filter(Boolean).join(" · ")}</small></p>)}
            </details>}</>}
          <h3>What happened</h3>
          {data.timeline.slice(0, 40).map(happened)}
        </>}
        {tab === "People" && <>
          {who === null && !!data.company.length && <><h3>Your company</h3>
            {data.company.map(c => <p key={c.id}>{c.name}{c.hired && ", hired"} · {c.doing}</p>)}</>}
          <h3>Known people</h3>
          <div className="journal-chips">{data.people.map(([id, n]) => <button key={id} aria-pressed={id === who} disabled={loading}
            onClick={() => void load(0, search, undefined, id === who ? null : id)}>{n}</button>)}</div>
          {!data.people.length && <p>No one identified yet.</p>}
          {who !== null && met && !library.cast.some(n => n.toLowerCase() === met.toLowerCase()) && <p>
            <button disabled={loading || library.kept(who)} onClick={() => {
              setLoading(true);
              library.keep(who).then(() => setNotice(`${met} is now one of your Characters.`), err => setNotice(String(err))).finally(() => setLoading(false));
            }}>
              {library.kept(who) ? "In your Characters" : "Save to Characters"}</button>
          </p>}
          {who === null && !!(library.guests.length || library.others.length) && <>
            <h3>Bring someone in</h3>
            {!!library.guests.length && <div className="journal-chips">{library.guests.map(c => <button key={c.id} aria-pressed disabled={busy}
              aria-label={`Take ${c.name} out`} onClick={() => library.leave(c.id)}>{c.name} <X size={13} /></button>)}</div>}
            {!!library.others.length && <select aria-label="Bring someone in" value={guest?.card.id ?? ""} disabled={busy || loading} onChange={e => {
              const card = library.others.find(c => c.id === e.target.value);
              setGuest(card ? { card, words: card.description } : null);
              setNotice("");
            }}>
              <option value="" disabled>Choose a character</option>
              {library.others.map(c => <option key={c.id} value={c.id}>{c.name.trim() || "Untitled"}</option>)}
            </select>}
            {guest && <Guest name={guest.card.name.trim() || "Untitled"} words={guest.words} disabled={busy || loading || writing}
              edit={words => setGuest({ ...guest, words })}
              fit={() => {
                const { card, words } = guest;
                setWriting(true);
                setNotice("");
                library.fit({ ...card, description: words }).then(words => setGuest(g => g?.card.id === card.id ? { ...g, words } : g), () => setNotice("Couldn't write that. Try again.")).finally(() => setWriting(false));
              }}
              bring={() => {
                library.bring(guest.card.id, guest.words === guest.card.description ? undefined : guest.words);
                setGuest(null);
              }}
              close={() => setGuest(null)} />}
          </>}
          {!!seen.length && <details key={who} open={who !== null}><summary>Last seen</summary>
            {seen.map(x => <section key={x.owner}>
              <small>{x.at}</small><p>{x.text}</p><button onClick={() => source(x.source)}>Show message</button>
            </section>)}
          </details>}
          {!!data.history.length && <><h3>What happened with {met}</h3>{data.history.map(happened)}</>}
          <h3>What {met ?? "they"} heard from you</h3>
          {data.evidence.slice(0, 40).map((x, i) => <section key={i}>
            <small>{x.at} · {x.name}{x.excluded && " · Forgotten"}</small><p>{spoken(x.original)}</p>
            <button onClick={() => source(x.source)}>Show message</button>
            <button disabled={busy || loading} onClick={() => void load(page, search, {
              op: "dispute", owner: x.owner, source: x.source, original: x.original, exclude: !x.excluded
            })}>{x.excluded ? "Restore memory" : "Make them forget"}</button>
          </section>)}
        </>}
        {paged && !entries?.length && <p>No entries found.</p>}
        {paged && (page > 0 || (entries?.length ?? 0) > 40) && <footer>
          <button disabled={!page || loading} onClick={() => void load(page - 1, search)}>Newer</button>
          <small>Page {page + 1}</small>
          <button disabled={loading || (entries?.length ?? 0) <= 40} onClick={() => void load(page + 1, search)}>Older</button>
        </footer>}
        {tab === "Map" && <>
          <JournalMap places={data.places} routes={data.routes} here={data.here} onPick={id => void load(page, search, undefined, who, id)} />
          {!!data.there.length && <><h3>What happened at {data.places.find(([id]) => id === data.spot)?.[1]}</h3>{data.there.map(happened)}</>}
        </>}
        {tab === "Belongings" && <>
          <h3>Purse</h3><p>{data.purse}</p>
          <h3>Carried items</h3>
          {data.items.map(x => <p key={x.id}>{x.name}{x.count > 1 && ` × ${x.count}`}{x.worn && " · In use"}</p>)}
          {!data.items.length && <p>Nothing carried.</p>}
          {!!data.property.length && <><h3>Property</h3>{data.property.map((p, i) => <p key={i}>{p}</p>)}</>}

        </>}
        {tab === "Settings" && draft && <SettingsEditor data={data} draft={draft} edit={setDraft} disabled={busy || loading}
          save={() => void load(page, search, { op: "save", revision: data.revision, options: { ...draft, counters: soundMeters(draft.counters) } })} />}
      </main>}
    </dialog>
  );
}

/** What someone's card will say in this story: as it is, or changed to fit. The card keeps its own words. */
function Guest({ name, words, disabled, edit, fit, bring, close }: {
  name: string; words: string; disabled: boolean; edit: (words: string) => void; fit: () => void; bring: () => void; close: () => void;
}) {
  return <section aria-label={name} className="journal-guest">
    <textarea aria-label={`What ${name}'s card says in this story`} rows={9} value={words} disabled={disabled} onChange={e => edit(e.target.value)} />
    <button className="journal-save" disabled={disabled} onClick={bring}>Bring in</button>
    <button disabled={disabled} onClick={fit}>Fit to this world</button>
    <button onClick={close}>Cancel</button>
  </section>;
}

function SettingsEditor({ data, draft, edit, save, disabled }: {
  data: JournalData; draft: Settings; edit: (value: Settings) => void; save: () => void; disabled: boolean;
}) {
  const { routines, counters } = draft;
  function routine(i: number, patch: Partial<Routine>) {
    edit({ ...draft, routines: routines.map((r, j) => i === j ? { ...r, ...patch } : r) });
  }
  const plain = counters.find(c => c.label.trim() && !c.rises && !c.falls);
  return <fieldset disabled={disabled}>
    <h3>Pace</h3>
    <select aria-label="Pace" value={draft.pace} onChange={e => edit({ ...draft, pace: e.target.value })}>
      {Object.entries(paces).map(([id, title]) => <option key={id} value={id}>{title}</option>)}
    </select>
    <h3>Daily routines</h3>
    {routines.map((r, i) => <section key={i}>
      <div className="journal-controls">
        <label>Person<select value={r.actor} onChange={e => routine(i, { actor: +e.target.value, name: e.target.selectedOptions[0].text })}>
          {data.people.map(([id, n]) => <option key={id} value={id}>{n}</option>)}</select></label>
        <label>Destination<select value={r.place} onChange={e => routine(i, { place: +e.target.value, destination: e.target.selectedOptions[0].text })}>
          {data.places.map(([id, n]) => <option key={id} value={id}>{n}</option>)}</select></label>
        <label>Time<select value={r.hour} onChange={e => routine(i, { hour: +e.target.value })}>
          {hours.map((h, n) => <option key={n} value={n}>{h}</option>)}</select></label>
        <label>Activity<input maxLength={36} value={r.task} onChange={e => routine(i, { task: e.target.value })}/></label>
      </div>
      <button onClick={() => edit({ ...draft, routines: routines.filter((_, j) => j !== i) })}>Remove routine</button>
    </section>)}
    <button disabled={!data.people.length || !data.places.length || routines.length >= 24} onClick={() => edit({ ...draft, routines: [...routines, {
      actor: data.people[0][0], name: data.people[0][1], place: data.places[0][0], destination: data.places[0][1], hour: 9, task: "Work"
    }] })}>Add routine</button>
    <h3>Meters</h3>
    {plain && <p>Write “I spend 2 {plain.label.trim().toLowerCase()}” to use one.</p>}
    <Meters value={counters} onChange={counters => edit({ ...draft, counters })} inUse={data.options.counters.map(c => c.id)} />
    <footer><button className="journal-save" onClick={save}>Save settings</button></footer>
  </fieldset>;
}
