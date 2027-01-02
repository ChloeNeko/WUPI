import { toStory, worldTool, type Call, type Refs, type UndoStep } from "@/lib/assistant/assistant";
import { blankCard, blankCodex, blankEntry, blankPlayer, hasCast, KIND_BY_ID, quickCard, settingOf, settingsOf, withCard, type Card, type CardKind, type Codex, type CodexEntry, type PlayerCard } from "@/lib/cards/cards";
import { BIN_DAYS, messageText, newChat, type Chat } from "@/lib/story/chats";
import { THEMES, toggleTheme, type Perspective } from "@/lib/story/themes";
import type { CardsIntent } from "@/pages/CardsPage";
import type { PageId } from "@/lib/app/nav";
import { ASTERISKS, DIALOGUES, groupOn, STORY_TEXTS, SYSTEM_GROUPS, withGroup, type Prefs, type SystemGroup } from "@/lib/app/prefs";
import { openSettingsAt, type SettingsSection } from "@/lib/app/settingsSection";

/**
 * The tools WUPI runs in the app: the library, settings and the screen. Story world tools are
 * passed on to Rust. Every change records how to take it back (UndoStep), and deleting anything
 * asks the user first.
 *
 * The model never sees an id: things are named by short refs (card3, entry12), handed out the
 * first time they're seen and kept for the whole conversation. Rust's schema only lets it write
 * refs that exist, so one it was never shown is a guess that always names something: the lookups
 * below turn those away (a card1 nobody had listed once offered to delete the wrong card).
 */

/** Everything the tools work on. Read fresh at every call, so a step sees the one before it. */
export interface ToolEnv {
  /** Every card, Quick Play's own included so its stories have theirs. Those are never listed. */
  cards: Card[];
  players: PlayerCard[];
  codex: Codex[];
  chats: Chat[];
  prefs: Prefs;
  saveCard: (c: Card) => void;
  deleteCard: (id: string) => void;
  savePlayer: (p: PlayerCard) => void;
  deletePlayer: (id: string) => void;
  saveCodex: (x: Codex) => void;
  deleteCodex: (id: string) => void;
  saveChat: (c: Chat) => void;
  deleteChat: (id: string) => void;
  setPrefs: (patch: Partial<Prefs>) => void;
  page: PageId;
  /** The story on screen. */
  playing: string | null;
  go: (page: PageId) => void;
  play: (chatId: string) => void;
  openCards: (intent: CardsIntent) => void;
  /** Asks the user a yes or no question in the chat. */
  confirm: (question: string) => Promise<boolean>;
}

export interface Outcome {
  ok: boolean;
  result?: unknown;
  error?: string;
  label: string;
  read?: boolean;
  undo: UndoStep[];
}

type Kind = "card" | "codex" | "entry" | "player" | "story";

/** Short names for ids, stable for the whole conversation. */
export class RefBook {
  private toRef = new Map<string, string>();
  private toId = new Map<string, string>();
  private next: Record<Kind, number> = { card: 1, codex: 1, entry: 1, player: 1, story: 1 };

  ref(kind: Kind, id: string): string {
    const key = `${kind}:${id}`;
    let r = this.toRef.get(key);
    if (!r) {
      r = `${kind}${this.next[kind]++}`;
      this.toRef.set(key, r);
      this.toId.set(r, id);
    }
    return r;
  }

  id(ref: unknown): string | undefined {
    return typeof ref === "string" ? this.toId.get(ref) : undefined;
  }
}

/** Every ref that exists now, for Rust's schema. Codex entries get theirs when they're read. */
export function currentRefs(env: ToolEnv, book: RefBook): Refs {
  const byAge = <T extends { createdAt: number }>(l: T[]) => l.slice().sort((a, b) => a.createdAt - b.createdAt);
  const cards = byAge(env.cards.filter((c) => !c.quick));
  return {
    cards: cards.map((c) => book.ref("card", c.id)),
    characters: cards.filter((c) => c.kind === "character").map((c) => book.ref("card", c.id)),
    codex: byAge(env.codex).map((x) => book.ref("codex", x.id)),
    players: byAge(env.players).map((p) => book.ref("player", p.id)),
    stories: byAge(env.chats).map((c) => book.ref("story", c.id)),
  };
}

class Refused extends Error {}
const no = (why: string): never => {
  throw new Refused(why);
};

const str = (a: Record<string, unknown>, k: string) => (typeof a[k] === "string" ? (a[k] as string) : undefined);
const strs = (a: Record<string, unknown>, k: string) => (Array.isArray(a[k]) ? (a[k] as unknown[]).filter((x): x is string => typeof x === "string") : undefined);
const clip = (t: string, n: number) => (t.length > n ? `${t.slice(0, n).trimEnd()}...` : t);
const titled = (s: string) => s.replace(/\b[a-z]/g, (m) => m.toUpperCase());
const named = (n: string) => n.trim() || "Untitled";

const PAGES: Record<string, PageId> = { home: "home", explore: "explore", cards: "cards", codex: "codex", saves: "saves", player: "player", settings: "settings" };

/** The Systems switches by their names in change_settings. */
const SYSTEMS: Record<string, SystemGroup> = { story_recap: "recap", skill_check: "skill", player_tracking: "player", npc_tracking: "npc", world_tracking: "world" };
/** The colors each of these takes. Checked here instead of in Rust's schema, which would turn a
 *  "purple" that isn't there into the "pink" that's spelled closest. */
const COLORS: Record<string, { id: string }[]> = { story_text: STORY_TEXTS, dialogue: DIALOGUES, asterisks: ASTERISKS };
/** The closest there is to ordinary colors some of them don't have, best first. */
const NEAREST: Record<string, string[]> = {
  purple: ["lavender", "lilac"],
  violet: ["lavender", "lilac"],
  blue: ["sky"],
  cyan: ["sky"],
  turquoise: ["teal", "mint"],
  green: ["mint"],
  yellow: ["gold", "cream"],
  orange: ["amber", "peach"],
  red: ["rose"],
  pink: ["rose"],
  grey: ["gray", "silver"],
  gray: ["silver"],
};
/** A Codex up to this many characters of description always comes whole, search or not: about 3K
 *  tokens, a second's reading. WUPI follows up on what it has read far better than on what it hasn't. */
const WHOLE_CODEX = 12_000;
const labelOf = (g: SystemGroup) => SYSTEM_GROUPS.find((x) => x.id === g)!.label;

function ago(ms: number): string {
  const m = Math.round((Date.now() - ms) / 60000);
  if (m < 2) return "just now";
  if (m < 60) return `${m} minutes ago`;
  const h = Math.round(m / 60);
  if (h < 36) return `${h} hour${h === 1 ? "" : "s"} ago`;
  const d = Math.round(h / 24);
  return `${d} day${d === 1 ? "" : "s"} ago`;
}

/** Runs WUPI's calls. One per conversation, so its refs stay stable. */
export class ToolRunner {
  readonly book = new RefBook();
  /** The app as this step sees it: read fresh when a step begins, and kept up to date by the
   *  step's own calls (React only re-renders between steps). */
  private work: ToolEnv | null = null;
  constructor(private env: () => ToolEnv) {}

  /** Starts a step: the app as it is now, and every ref in it. */
  refs(): Refs {
    this.work = { ...this.env() };
    return currentRefs(this.work, this.book);
  }

  /** Refs WUPI has been shown, in a result or in where the user is. */
  private shown = new Set<string>();

  /** The open story's ref, for telling WUPI where the user is. */
  tellStory(id: string): string {
    const ref = this.book.ref("story", id);
    this.shown.add(ref);
    return ref;
  }

  /** The id behind a ref WUPI was shown. */
  private known(ref: unknown, find: string): string | undefined {
    const id = this.book.id(ref);
    if (id && !this.shown.has(ref as string)) no(`${String(ref)} hasn't come up yet: find the right one with ${find} first`);
    return id;
  }

  /* Lookups by ref. */
  private card(env: ToolEnv, ref: unknown): Card {
    const id = this.known(ref, "list_cards");
    return env.cards.find((c) => c.id === id) ?? no(`there's no card ${String(ref)}`);
  }
  private codexOf(env: ToolEnv, ref: unknown): Codex {
    const id = this.known(ref, "list_codex");
    return env.codex.find((x) => x.id === id) ?? no(`there's no Codex ${String(ref)}`);
  }
  private player(env: ToolEnv, ref: unknown): PlayerCard {
    const id = this.known(ref, "list_player_cards");
    return env.players.find((p) => p.id === id) ?? no(`there's no Player Card ${String(ref)}`);
  }
  private chat(env: ToolEnv, ref: unknown): Chat {
    const id = this.known(ref, "list_stories");
    return env.chats.find((c) => c.id === id) ?? no(`there's no story ${String(ref)}`);
  }
  private cardRefs(env: ToolEnv, refs: string[] | undefined): string[] {
    return (refs ?? []).map((r) => this.card(env, r).id);
  }
  /** Who `into` brings: Solo characters in a Group, any character in a Scenario or World. */
  private memberRefs(env: ToolEnv, into: Card, refs: string[] | undefined): string[] {
    const ids = (refs ?? []).map((r) => {
      const c = this.card(env, r);
      if (c.kind !== "character") no(`${named(c.name)} isn't a character`);
      if (into.kind === "character" && c.cast === "group") no(`${named(c.name)} isn't a Solo character`);
      return c.id;
    });
    return [...new Set(ids)].filter((id) => id !== into.id);
  }
  /** Saves a card, with how to take it back, its Characters' moves out of other Worlds included. */
  private keepCard(env: ToolEnv, c: Card, before: Card | null, undo: UndoStep[]): void {
    const next = withCard(env.cards, c);
    for (const old of env.cards) if (old.id !== c.id && !next.includes(old)) undo.push({ kind: "card", id: old.id, before: old });
    undo.push({ kind: "card", id: c.id, before });
    env.saveCard(c);
    env.cards = next;
  }
  private codexRefs(env: ToolEnv, refs: string[] | undefined): string[] {
    return (refs ?? []).map((r) => this.codexOf(env, r).id);
  }

  private cardView(env: ToolEnv, c: Card) {
    return {
      card: this.book.ref("card", c.id),
      kind: c.kind,
      ...(c.kind === "character" ? { cast: c.cast ?? "solo" } : {}),
      name: c.name,
      ...(hasCast(c)
        ? { members: (c.members ?? []).map((m) => env.cards.find((x) => x.id === m)).filter(Boolean).map((m) => ({ card: this.book.ref("card", m!.id), name: m!.name })) }
        : {}),
      ...(c.kind === "character" ? { in: settingsOf(c, env.cards).map((s) => ({ card: this.book.ref("card", s.id), kind: s.kind, name: s.name })) } : {}),

      description: c.description,
      ...(c.kind === "scenario" ? { goal: c.goal ?? "" } : {}),
      introductions: c.introductions,
      codex: c.codex.map((k) => env.codex.find((x) => x.id === k)).filter(Boolean).map((x) => ({ codex: this.book.ref("codex", x!.id), name: x!.name })),
      ...(c.meters?.length ? { meters: c.meters.map((m) => m.label) } : {}),
      has_image: !!c.image,
    };
  }

  private storyName(env: ToolEnv, chat: Chat): string {
    return env.cards.find((c) => c.id === chat.cardId)?.name.trim() || "a deleted card";
  }

  private playedAs(env: ToolEnv, chat: Chat): string {
    const pc = chat.playerId ? env.players.find((p) => p.id === chat.playerId) : undefined;
    return pc?.name.trim() || env.prefs.callName.trim() || "Traveler";
  }

  /** Runs one call. Never throws: a failure comes back as a result WUPI can read. */
  async run(call: Call): Promise<Outcome> {
    // A list of changes, {field, value} each, reads as fields from here on.
    const { changes, ...rest } = (call.args ?? {}) as Record<string, unknown>;
    const a: Record<string, unknown> = { ...rest, ...Object.fromEntries((Array.isArray(changes) ? changes : []).map((c: { field: string; value: unknown }) => [c.field, c.value])) };
    const undo: UndoStep[] = [];
    let label = titled(call.tool.replace(/_/g, " "));
    let read = false;
    try {
      const env = (this.work ??= { ...this.env() });
      const result = await this.dispatch(call.tool, a, env, undo, (l, r = false) => {
        label = l;
        read = r;
      });
      this.show(result);
      return { ok: true, result, label, read, undo };
    } catch (e) {
      const error = e instanceof Error ? e.message : String(e);
      return { ok: false, error, label: `Couldn't ${label}`, read, undo: [] };
    }
  }

  private async dispatch(tool: string, a: Record<string, unknown>, env: ToolEnv, undo: UndoStep[], say: (label: string, read?: boolean) => void): Promise<unknown> {
    switch (tool) {
      // The guides themselves come with the results (tools.rs).
      case "look_up":
        say("Looked Something Up", true);
        return "The guides are here.";

      /* Cards */
      case "list_cards": {
        say("Looked Through Cards", true);
        const kind = str(a, "kind") as CardKind | undefined;
        // None of that kind: all of them, since the one it's after may be of another.
        const all = env.cards.filter((c) => !c.quick);
        const some = all.filter((c) => !kind || c.kind === kind);
        return (some.length ? some : all).map((c) => ({ card: this.book.ref("card", c.id), kind: c.kind, ...(c.kind === "character" ? { cast: c.cast ?? "solo" } : {}), name: c.name, description: clip(c.description, 160) }));
      }
      case "read_card": {
        const c = this.card(env, a.card);
        this.read.add(c.id);
        say(`Read ${named(c.name)}`, true);
        return this.cardView(env, c);
      }
      case "create_card": {
        const kind = (str(a, "kind") ?? "character") as CardKind;
        if (!KIND_BY_ID[kind]) no("kind must be character, scenario or world");
        const c: Card = {
          ...blankCard(kind),
          name: (str(a, "name") ?? "").trim(),
          description: (str(a, "description") ?? "").trim(),
          introductions: (strs(a, "introductions") ?? []).map((t) => t.trim()).filter(Boolean),
          codex: this.codexRefs(env, strs(a, "codex")),
        };
        if (!c.name) no("a card needs a name");
        const goal = str(a, "goal");
        if (goal !== undefined) {
          if (kind !== "scenario") no("only Scenarios have a goal");
          c.goal = goal.trim();
        }
        if (kind === "character") {
          c.cast = str(a, "cast") === "group" ? "group" : "solo";
          c.members = c.cast === "group" ? this.memberRefs(env, c, strs(a, "members")) : [];
        } else {
          if (a.cast) no("only Characters have a cast");
          // A Scenario's or World's Characters.
          c.members = this.memberRefs(env, c, strs(a, "members"));
        }
        if (!c.introductions.length) c.introductions = [""];
        this.keepCard(env, c, null, undo);
        this.read.add(c.id);
        say(`Made ${named(c.name)}`);
        return { card: this.book.ref("card", c.id) };
      }
      case "update_card": {
        const before = this.card(env, a.card);
        if ((a.description !== undefined || a.introductions !== undefined) && !this.read.has(before.id)) no("read_card first, so the rewrite keeps what should stay");
        const c: Card = { ...before, introductions: before.introductions.slice(), codex: before.codex.slice(), members: before.members?.slice() };
        const changed: string[] = [];
        const name = str(a, "name");
        if (name !== undefined) {
          if (!name.trim()) no("the name can't be empty");
          c.name = name.trim();
          changed.push("name");
        }
        const description = str(a, "description");
        if (description !== undefined) {
          c.description = description.trim();
          changed.push("description");
        }
        const intros = strs(a, "introductions");
        if (intros) {
          c.introductions = intros.map((t) => t.trim()).filter(Boolean);
          changed.push("introductions");
        }
        const goal = str(a, "goal");
        if (goal !== undefined) {
          if (c.kind !== "scenario") no("only Scenarios have a goal");
          c.goal = goal.trim();
          changed.push("goal");
        }
        const more = str(a, "add_introduction");
        if (more?.trim()) {
          c.introductions = [...c.introductions.filter((t) => t.trim()), more.trim()];
          changed.push("add_introduction");
        }
        if (!c.introductions.length) c.introductions = [""];
        for (const id of this.codexRefs(env, strs(a, "attach_codex"))) {
          if (!c.codex.includes(id)) c.codex.push(id);
          changed.push("attach_codex");
        }
        const detach = this.codexRefs(env, strs(a, "detach_codex"));
        if (detach.length) {
          c.codex = c.codex.filter((k) => !detach.includes(k));
          changed.push("detach_codex");
        }
        const cast = str(a, "cast");
        if (cast !== undefined) {
          if (c.kind !== "character") no("only Characters have a cast");
          c.cast = cast === "group" ? "group" : "solo";
          if (c.cast === "solo") c.members = [];
          changed.push("cast");
        }
        const members = strs(a, "members");
        if (members) {
          if (!hasCast(c)) no("a Solo character has no members: only a Group, a Scenario or a World does");
          c.members = this.memberRefs(env, c, members);
          changed.push("members");
        }

        if (!changed.length) no("nothing to change: give at least one field");
        this.keepCard(env, c, before, undo);
        say(`Edited ${named(c.name)}`);
        return { card: this.book.ref("card", c.id), name: c.name, changed: [...new Set(changed)] };
      }
      case "delete_card": {
        const c = this.card(env, a.card);
        const stories = env.chats.filter((x) => x.cardId === c.id).length;
        const ok = await env.confirm(
          `Delete ${KIND_BY_ID[c.kind].label} “${named(c.name)}”?${stories ? ` ${stories === 1 ? "Its story" : `Its ${stories} stories`} can't be played without it.` : ""}`,
        );
        say(`${ok ? "Deleted" : "Kept"} ${named(c.name)}`);
        if (!ok) return { deleted: false, why: "the user said no" };
        // Groups that had it as a member get it back on Undo too.
        for (const g of env.cards.filter((x) => x.members?.includes(c.id))) undo.push({ kind: "card", id: g.id, before: g });
        undo.push({ kind: "card", id: c.id, before: c });
        env.deleteCard(c.id);
        env.cards = env.cards.filter((x) => x.id !== c.id);
        return { deleted: c.name };
      }
      case "open_card": {
        const c = this.card(env, a.card);
        env.openCards({ filter: "all", editId: c.id });
        env.page = "cards";
        env.playing = null;
        say(`Opened ${named(c.name)}`, true);
        return { opened: c.name };
      }
      case "play_card": {
        const c = this.card(env, a.card);
        const pc = a.player ? this.player(env, a.player) : null;
        const chat = this.start(env, c, pc);
        say(`Started ${named(c.name)}`);
        return { story: this.book.ref("story", chat.id), started: c.name, playing_as: this.playedAs(env, chat) };
      }
      case "quick_play": {
        const every = THEMES.flat();
        const wanted = (strs(a, "themes") ?? []).map((w) => every.find((t) => t.toLowerCase() === w.trim().toLowerCase()) ?? no(`there's no theme ${w}. The themes are ${every.join(", ")}`));
        const pc = a.player ? this.player(env, a.player) : null;
        // Picked one at a time, as on screen: the ones that never go together stay apart.
        const themes = [...new Set(wanted)].reduce(toggleTheme, []);
        const c: Card = { ...quickCard(), ...(themes.length ? { themes, name: themes.join(", ") } : {}), ...(a.perspective ? { perspective: a.perspective as Perspective } : {}) };
        env.saveCard(c);
        env.cards = [c, ...env.cards];
        const chat = this.start(env, c, pc);
        say("Opened Quick Play");
        const left = [!c.perspective && "a perspective", !themes.length && "a theme"].filter(Boolean);
        return {
          story: this.book.ref("story", chat.id),
          playing_as: this.playedAs(env, chat),
          themes,
          note: left.length ? `the user still picks ${left.join(" and ")} on screen, then begins` : "it waits for the user to write how it begins, or to send it empty and let the themes decide",
        };
      }

      /* Codex */
      case "list_codex": {
        say("Looked Through the Codex", true);
        return env.codex.map((x) => ({
          codex: this.book.ref("codex", x.id),
          name: x.name,
          entries: x.entries.length,
          attached_to: [...env.cards, ...env.players].filter((c) => c.codex.includes(x.id)).map((c) => c.name),
        }));
      }
      case "read_codex": {
        const x = this.codexOf(env, a.codex);
        const long = x.entries.reduce((n, e) => n + e.description.length, 0) > WHOLE_CODEX;
        const search = long ? str(a, "search")?.trim().toLowerCase() : undefined;
        const entries = search
          ? x.entries.filter((e) => e.keywords.some((k) => k.toLowerCase().includes(search)) || e.description.toLowerCase().includes(search))
          : x.entries;
        say(`${search ? "Searched" : "Read"} ${named(x.name)}`, true);
        return {
          codex: this.book.ref("codex", x.id),
          name: x.name,
          ...(search ? { search, total_entries: x.entries.length } : {}),
          entries: entries.map((e) => this.entryView(e)),
          // What else is in there, so a later request about one of these isn't taken for an entry above.
          ...(search ? { other_entries: x.entries.filter((e) => !entries.includes(e)).map((e) => ({ entry: this.book.ref("entry", e.id), keywords: e.keywords })) } : {}),
          attached_to: [
            ...env.cards.filter((c) => c.codex.includes(x.id)).map((c) => ({ card: this.book.ref("card", c.id), name: c.name })),
            ...env.players.filter((p) => p.codex.includes(x.id)).map((p) => ({ player: this.book.ref("player", p.id), name: p.name })),
          ],
        };
      }
      case "create_codex": {
        const x: Codex = { ...blankCodex(), name: (str(a, "name") ?? "").trim(), entries: this.entriesIn(a.entries) };
        if (!x.name) no("a Codex needs a name");
        if (!x.entries.length) no("a Codex needs at least one entry with keywords and a description");
        const attach = this.cardRefs(env, strs(a, "attach_to"));
        env.saveCodex(x);
        env.codex = [x, ...env.codex];
        undo.push({ kind: "codex", id: x.id, before: null });
        for (const id of attach) {
          const c = env.cards.find((k) => k.id === id)!;
          if (c.codex.includes(x.id)) continue;
          undo.push({ kind: "card", id: c.id, before: c });
          const next = { ...c, codex: [...c.codex, x.id] };
          env.saveCard(next);
          env.cards = env.cards.map((k) => (k.id === id ? next : k));
        }
        say(`Made ${named(x.name)}`);
        return { codex: this.book.ref("codex", x.id), name: x.name, entries: x.entries.map((e) => this.entryRef(e)) };
      }
      case "update_codex": {
        const before = this.codexOf(env, a.codex);
        const edits = Array.isArray(a.edit_entries) ? (a.edit_entries as Record<string, unknown>[]) : [];
        const remove = strs(a, "remove_entries") ?? [];
        // Entries are only changed once they've been read. Those WUPI just knows the keywords of are
        // read to it now, and its next try can go ahead.
        const entryOf = (ref: unknown) => {
          const id = this.book.id(ref);
          return before.entries.find((e) => e.id === id) ?? no(id ? `${String(ref)} isn't in ${named(before.name)}` : "read_codex first to find the entry to change");
        };
        const unread = [...edits.map((e) => e.entry), ...remove].map(entryOf).filter((e) => !this.readEntries.has(e.id));
        if (unread.length) no(`nothing was changed, since these weren't read yet: ${JSON.stringify(unread.map((e) => this.entryView(e)))}. If they are the right ones, make the change again`);
        const x: Codex = { ...before, entries: before.entries.map((e) => ({ ...e, keywords: e.keywords.slice() })) };
        const changed: string[] = [];
        const name = str(a, "name");
        if (name !== undefined) {
          if (!name.trim()) no("the name can't be empty");
          x.name = name.trim();
          changed.push("name");
        }
        if (edits.length) {
          for (const raw of edits) {
            const id = this.book.id(raw.entry);
            const e = x.entries.find((k) => k.id === id)!;
            const kw = strs(raw, "keywords");
            if (kw) e.keywords = this.keywords(kw);
            const d = str(raw, "description");
            if (d !== undefined) e.description = d.trim();
          }
          changed.push("edit_entries");
        }
        if (remove.length) {
          const ids = remove.map((r) => this.book.id(r));
          x.entries = x.entries.filter((e) => !ids.includes(e.id));
          changed.push("remove_entries");
        }
        const added = this.entriesIn(a.add_entries);
        if (added.length) {
          x.entries = [...x.entries, ...added];
          changed.push("add_entries");
        }
        if (!changed.length) no("nothing to change: give at least one field");
        env.saveCodex(x);
        env.codex = env.codex.map((k) => (k.id === x.id ? x : k));
        undo.push({ kind: "codex", id: x.id, before });
        say(`Edited ${named(x.name)}`);
        return { codex: this.book.ref("codex", x.id), changed, added: added.map((e) => this.entryRef(e)) };
      }
      case "delete_codex": {
        const x = this.codexOf(env, a.codex);
        const holders = env.cards.filter((c) => c.codex.includes(x.id));
        const players = env.players.filter((p) => p.codex.includes(x.id));
        const users = [...holders, ...players];
        const ok = await env.confirm(`Delete the Codex “${named(x.name)}”?${users.length ? ` It comes off ${users.length === 1 ? named(users[0].name) : `${users.length} cards`} too.` : ""}`);
        say(`${ok ? "Deleted" : "Kept"} ${named(x.name)}`);
        if (!ok) return { deleted: false, why: "the user said no" };
        for (const c of holders) undo.push({ kind: "card", id: c.id, before: c });
        for (const p of players) undo.push({ kind: "player", id: p.id, before: p });
        undo.push({ kind: "codex", id: x.id, before: x });
        env.deleteCodex(x.id);
        env.codex = env.codex.filter((k) => k.id !== x.id);
        const off = <T extends { codex: string[] }>(l: T[]) => l.map((k) => (k.codex.includes(x.id) ? { ...k, codex: k.codex.filter((id) => id !== x.id) } : k));
        env.cards = off(env.cards);
        env.players = off(env.players);
        return { deleted: x.name };
      }

      /* Player Cards */
      case "list_player_cards": {
        say("Looked Through Player Cards", true);
        return env.players.map((p) => ({ player: this.book.ref("player", p.id), name: p.name, description: clip(p.description, 200) }));
      }
      case "read_player_card": {
        const p = this.player(env, a.player);
        this.read.add(p.id);
        say(`Read ${named(p.name)}`, true);
        return {
          player: this.book.ref("player", p.id),
          name: p.name,
          description: p.description,
          codex: env.codex.filter((x) => p.codex.includes(x.id)).map((x) => ({ codex: this.book.ref("codex", x.id), name: x.name })),
        };
      }
      case "create_player_card": {
        const p: PlayerCard = { ...blankPlayer(), name: (str(a, "name") ?? "").trim(), description: (str(a, "description") ?? "").trim(), codex: this.codexRefs(env, strs(a, "codex")) };
        if (!p.name) no("a Player Card needs a name");
        env.savePlayer(p);
        env.players = [p, ...env.players];
        this.read.add(p.id);
        undo.push({ kind: "player", id: p.id, before: null });
        say(`Made ${named(p.name)}`);
        return { player: this.book.ref("player", p.id) };
      }
      case "update_player_card": {
        const before = this.player(env, a.player);
        // The list shows only the start of a description: a rewrite from that would lose the rest.
        if (a.description !== undefined && !this.read.has(before.id)) no("read_player_card first, so the rewrite keeps what should stay");
        const p = { ...before };
        const name = str(a, "name");
        if (name !== undefined) {
          if (!name.trim()) no("the name can't be empty");
          p.name = name.trim();
        }
        const d = str(a, "description");
        if (d !== undefined) p.description = d.trim();
        const attach = this.codexRefs(env, strs(a, "attach_codex"));
        const detach = this.codexRefs(env, strs(a, "detach_codex"));
        if (attach.length || detach.length) p.codex = [...new Set([...before.codex, ...attach])].filter((k) => !detach.includes(k));
        if (name === undefined && d === undefined && !attach.length && !detach.length) no("nothing to change: give at least one field");
        env.savePlayer(p);
        env.players = env.players.map((k) => (k.id === p.id ? p : k));
        undo.push({ kind: "player", id: p.id, before });
        say(`Edited ${named(p.name)}`);
        return { player: this.book.ref("player", p.id) };
      }
      case "delete_player_card": {
        const p = this.player(env, a.player);
        const ok = await env.confirm(`Delete the Player Card “${named(p.name)}”?`);
        say(`${ok ? "Deleted" : "Kept"} ${named(p.name)}`);
        if (!ok) return { deleted: false, why: "the user said no" };
        undo.push({ kind: "player", id: p.id, before: p });
        env.deletePlayer(p.id);
        env.players = env.players.filter((k) => k.id !== p.id);
        return { deleted: p.name };
      }

      /* Settings */
      case "get_settings": {
        say("Checked Settings", true);
        const p = env.prefs;
        const open = env.playing ? env.chats.find((c) => c.id === env.playing) : undefined;
        return {
          name: p.callName,
          pronouns: p.pronouns,
          description: p.description,
          measurement: p.distance === "kilometers" ? "metric" : "imperial",
          // Each story keeps its own choices drawer; there's only an answer while one is open.
          ...(open ? { suggest_choices: !!open.choicesOpen } : {}),
          story_notifications: p.changeNotices,
          reply_sound: p.replySound,
          autocorrect: p.autocorrect,
          phrase_prediction: p.prediction,
          ...Object.fromEntries(Object.entries(SYSTEMS).map(([k, g]) => [k, groupOn(p.systems, g)])),
          show_wupi: !p.assistantHidden,
          reduce_motion: p.reduceMotion,
          background: p.background,
          story_text: p.storyText,
          dialogue: p.dialogue,
          asterisks: p.asterisk,
          text_size: p.textSize,
          automatic_backups: p.autoBackup,
          updates: p.updateMode,
          update_alerts: p.updateAlerts,
        };
      }
      case "change_settings": {
        const map: Record<string, keyof Prefs> = {
          name: "callName",
          pronouns: "pronouns",
          description: "description",
          measurement: "distance",
          story_notifications: "changeNotices",
          reply_sound: "replySound",
          autocorrect: "autocorrect",
          phrase_prediction: "prediction",
          reduce_motion: "reduceMotion",
          background: "background",
          story_text: "storyText",
          dialogue: "dialogue",
          asterisks: "asterisk",
          text_size: "textSize",
          automatic_backups: "autoBackup",
          updates: "updateMode",
          update_alerts: "updateAlerts",
        };
        // Suggest Choices belongs to the open story, not to the app.
        const choices = a.suggest_choices;
        if (typeof choices === "boolean" && !env.playing) no("Suggest Choices is kept per story: open the story first, then change it");
        const patch: Partial<Prefs> = {};
        const before: Partial<Prefs> = {};
        const notes: string[] = [];
        for (const [k, key] of Object.entries(map)) {
          if (a[k] === undefined) continue;
          let v = typeof a[k] === "string" ? (a[k] as string).trim() : a[k];
          if (COLORS[k]) {
            const asked = String(v).toLowerCase();
            const has = (c: string) => COLORS[k].some((x) => x.id === c);
            const color = has(asked) ? asked : (NEAREST[asked]?.find(has) ?? no(`there is no ${asked} for ${k}, so nothing was changed yet. Make the change again with the closest of these: ${COLORS[k].map((c) => c.id).join(", ")}`));
            if (color !== asked) notes.push(`there is no ${asked} for ${k}, so it is ${color} now, the closest`);
            v = color;
          }
          // Saved as the unit it's told in (prefs DISTANCES).
          if (k === "measurement") v = v === "metric" ? "kilometers" : "miles";
          (patch as Record<string, unknown>)[key] = v;
          (before as Record<string, unknown>)[key] = env.prefs[key];
        }
        if (typeof a.show_wupi === "boolean") {
          patch.assistantHidden = !a.show_wupi;
          before.assistantHidden = env.prefs.assistantHidden;
        }
        let systems = env.prefs.systems;
        for (const [k, g] of Object.entries(SYSTEMS)) if (typeof a[k] === "boolean") systems = withGroup(systems, g, a[k] as boolean);
        if (systems !== env.prefs.systems) {
          patch.systems = systems;
          before.systems = env.prefs.systems;
        }
        // One switched on over another that's off does nothing until that one is on too.
        Object.entries(SYSTEMS).forEach(([k, g]) => {
          const needs = a[k] === true ? (SYSTEM_GROUPS.find((x) => x.id === g)!.needs ?? []).filter((n) => !groupOn(systems, n)) : [];
          notes.push(...needs.map((n) => `${labelOf(g)} rests until ${labelOf(n)} is on`));
        });
        if (!Object.keys(patch).length && typeof choices !== "boolean") no("nothing to change: give at least one setting");
        // First, as the only one that can fail: nothing else has changed by then.
        if (typeof choices === "boolean" && env.playing) {
          const open = env.chats.find((c) => c.id === env.playing);
          if (!(await toStory(env.playing, "choices", choices))) no("the story isn't on screen yet, so Suggest Choices stayed as it was");
          undo.push({ kind: "choices", chatId: env.playing, before: !!open?.choicesOpen });
        }
        if (Object.keys(patch).length) {
          env.setPrefs(patch);
          env.prefs = { ...env.prefs, ...patch };
          undo.push({ kind: "prefs", before });
        }
        say("Changed Settings");
        return { changed: Object.keys(a), ...(notes.length ? { note: notes.join("; ") } : {}) };
      }

      /* Moving around */
      case "go_to": {
        const page = PAGES[str(a, "page") ?? ""] ?? no("pages are home, explore, cards, codex, saves, player and settings");
        const section = page === "settings" ? (str(a, "section") as SettingsSection | undefined) : undefined;
        if (section) openSettingsAt(section);
        env.go(page);
        env.page = page;
        env.playing = null;
        say(`Went to ${titled(section ?? page)}`, true);
        return { now_on: page, ...(section ? { section } : {}) };
      }

      /* Stories */
      case "list_stories": {
        say("Looked Through Saves", true);
        return env.chats
          .slice()
          .sort((x, y) => y.updatedAt - x.updatedAt)
          .map((c) => ({
            story: this.book.ref("story", c.id),
            card: this.storyName(env, c),
            ...(env.cards.some((k) => k.id === c.cardId && k.quick) ? { quick_play: true } : {}),
            playing_as: this.playedAs(env, c),
            messages: c.messages.length,
            last_played: ago(c.updatedAt),
            open_now: c.id === env.playing,
            ...(c.messages.some((m) => m.epilogue) ? { ended: true } : {}),
            ...(env.cards.some((k) => k.id === c.cardId) ? {} : { playable: false }),
          }));
      }
      case "read_story": {
        const c = this.chat(env, a.story);
        const n = Math.max(1, Math.min(30, typeof a.last === "number" ? a.last : 8));
        const narrator = this.storyName(env, c);
        const player = this.playedAs(env, c);
        say(`Read ${narrator}`, true);
        return {
          story: this.book.ref("story", c.id),
          messages_in_all: c.messages.length,
          messages: c.messages.slice(-n).map((m) => ({
            by: m.role === "narrator" ? narrator : player,
            text: clip(messageText(m), 1500),
            ...(m.cue?.length ? { answered_by: m.cue } : {}),
          })),
        };
      }
      case "open_story": {
        const c = this.chat(env, a.story);
        if (!env.cards.some((k) => k.id === c.cardId)) no("its card was deleted, so it can't be played");
        env.play(c.id);
        env.playing = c.id;
        say(`Opened ${this.storyName(env, c)}`, true);
        return { opened: this.storyName(env, c) };
      }
      case "delete_story": {
        const c = this.chat(env, a.story);
        const name = this.storyName(env, c);
        const ok = await env.confirm(`Delete the story “${name}” played as ${this.playedAs(env, c)}? It can be restored from the bin in Saves for ${BIN_DAYS} days.`);
        say(`${ok ? "Deleted" : "Kept"} ${name}`);
        if (!ok) return { deleted: false, why: "the user said no" };
        if (env.playing === c.id) {
          env.go("saves");
          env.playing = null;
        }
        env.deleteChat(c.id);
        env.chats = env.chats.filter((k) => k.id !== c.id);
        return { deleted: name, note: `it's in the bin in Saves for ${BIN_DAYS} days, where the user can restore it` };
      }
      case "write_turn": {
        const text = (str(a, "text") ?? "").trim();
        const open = env.playing ?? no("no story is open: open one first");
        if (!text) no("the move is empty");
        if (!(await toStory(open, "turn", text))) no("the story isn't on screen yet, so nothing was typed");
        say("Wrote a Move", true);
        return { typed: true, note: "it's in the message box for the player to send" };
      }
    }

    /* Inside a story's world: Rust does these. A person, memory, thread or item is only acted
       on once it has come up in a result: a number from anywhere else is a guess (a person's
       id read as a memory's once rewrote the wrong memory in the lab). */
    const chat = this.chat(env, a.story);
    const { story: _story, ...args } = a;
    const seen = (this.seen[chat.id] ??= { person: new Set(), memory: new Set(), thread: new Set(), item: new Set() });
    for (const key of Object.keys(seen) as (keyof typeof seen)[]) {
      const n = args[key];
      if (typeof n === "number" && !seen[key].has(n)) no(`${key} ${n} hasn't come up yet: ${HINT[key]}`);
    }
    const rewrites = ["description", "personality", "goals", "doing", "feels", "intends"].some((k) => args[k] !== undefined);
    if (tool === "change_person" && rewrites && !this.read.has(`${chat.id}/${String(args.person)}`)) no("read_person first, so the change keeps what should stay");
    const out = await worldTool(chat.id, tool, args);
    this.harvest(chat.id, out.result);
    if (tool === "read_person") this.read.add(`${chat.id}/${String(args.person)}`);
    for (const u of out.undo ?? []) undo.push({ kind: "world", chatId: chat.id, tool: u.tool, args: u.args });
    say(worldLabel(tool, args, out.result), WORLD_READS.has(tool));
    return out.result;
  }

  /** Starts a story with a card and puts it on screen. */
  private start(env: ToolEnv, c: Card, pc: PlayerCard | null): Chat {
    const chat = newChat(c, pc, env.prefs.callName, settingOf(c, env.cards));
    env.saveChat(chat);
    env.chats = [chat, ...env.chats];
    env.play(chat.id);
    env.playing = chat.id;
    return chat;
  }

  /** The Codex entries WUPI has read: a search in a long Codex shows just the matching ones whole. */
  private readEntries = new Set<string>();
  private entryRef(entry: CodexEntry): string {
    this.readEntries.add(entry.id);
    return this.book.ref("entry", entry.id);
  }
  private entryView(e: CodexEntry) {
    return { entry: this.entryRef(e), keywords: e.keywords, description: e.description };
  }

  /** Cards, Player Cards and people (chat/person) WUPI has read whole, so it may rewrite them. */
  private read = new Set<string>();

  /** Ids each story's results have shown, by kind. */
  private seen: Record<string, Record<"person" | "memory" | "thread" | "item", Set<number>>> = {};

  /** Notes every ref a result holds. */
  private show(v: unknown): void {
    if (typeof v === "string") {
      if (this.book.id(v)) this.shown.add(v);
    } else if (v && typeof v === "object") Object.values(v).forEach((x) => this.show(x));
  }

  /** Notes every person, memory, thread and item id a result mentions. */
  private harvest(chatId: string, v: unknown) {
    const seen = this.seen[chatId];
    const walk = (x: unknown) => {
      if (Array.isArray(x)) return x.forEach(walk);
      if (!x || typeof x !== "object") return;
      for (const [k, val] of Object.entries(x)) {
        if (typeof val === "number" && k in seen) seen[k as keyof typeof seen].add(val);
        else walk(val);
      }
    };
    walk(v);
  }

  private keywords(list: string[]): string[] {
    return [...new Set(list.map((k) => k.trim()).filter(Boolean))];
  }

  private entriesIn(raw: unknown): CodexEntry[] {
    if (!Array.isArray(raw)) return [];
    return raw
      .map((r) => {
        const o = r as Record<string, unknown>;
        return { ...blankEntry(), keywords: this.keywords(strs(o, "keywords") ?? []), description: (str(o, "description") ?? "").trim() };
      })
      .filter((e) => e.keywords.length && e.description);
  }
}

const WORLD_READS = new Set(["story_status", "list_people", "read_person", "search_memory"]);

const HINT = {
  person: "find them with list_people or story_status first",
  memory: "find it with search_memory first",
  thread: "find it with story_status first",
  item: "find it with story_status first",
};

function worldLabel(tool: string, args: Record<string, unknown>, result: unknown): string {
  const r = (result ?? {}) as Record<string, unknown>;
  switch (tool) {
    case "story_status":
      return "Checked the Story";
    case "list_people":
      return "Looked Through People";
    case "read_person":
      return `Read ${typeof r.name === "string" ? r.name : "Someone"}`;
    case "change_person":
      return `Changed ${typeof r.name === "string" ? r.name : "Someone"}`;
    case "search_memory":
      return "Searched Memory";
    case "add_memory":
      return "Added a Memory";
    case "edit_memory":
      return "Edited a Memory";
    case "forget_memory":
      return "Forgot a Memory";
    case "add_thread":
      return `Added ${titled(String(args.kind ?? "a Thread"))}`;
    case "settle_thread":
      return `Marked a Thread ${titled(String(args.status ?? ""))}`;
    case "give_item":
      return `Gave ${String(args.name ?? "an Item")}`;
    case "take_item":
      return `Took ${typeof r.name === "string" ? r.name : "an Item"}`;
    case "change_money":
      return args.direction === "take" ? "Took Coins" : "Gave Coins";
    default:
      return titled(tool.replace(/_/g, " "));
  }
}

/** Takes back what an answer changed, newest first. Returns what couldn't be undone. */
export async function undoSteps(steps: UndoStep[], env: ToolEnv): Promise<string[]> {
  const failed: string[] = [];
  for (const s of steps.slice().reverse()) {
    try {
      switch (s.kind) {
        case "card":
          if (s.before) env.saveCard(s.before);
          else env.deleteCard(s.id);
          break;
        case "codex":
          if (s.before) env.saveCodex(s.before);
          else env.deleteCodex(s.id);
          break;
        case "player":
          if (s.before) env.savePlayer(s.before);
          else env.deletePlayer(s.id);
          break;
        case "prefs":
          env.setPrefs(s.before);
          break;
        case "choices": {
          // The open story takes it on screen; a closed one gets it in its save.
          if (env.playing === s.chatId) await toStory(s.chatId, "choices", s.before);
          else {
            const chat = env.chats.find((c) => c.id === s.chatId);
            if (chat) env.saveChat({ ...chat, choicesOpen: s.before });
          }
          break;
        }
        case "world":
          await worldTool(s.chatId, s.tool, s.args);
          break;
      }
    } catch (e) {
      failed.push(e instanceof Error ? e.message : String(e));
    }
  }
  return failed;
}
