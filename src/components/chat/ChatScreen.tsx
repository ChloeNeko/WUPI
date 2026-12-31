import { flushSync } from "react-dom";
import { beforeFlush } from "@/lib/app/disk";
import {
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  CircleUser,
  Crown,
  Feather,
  Flag,
  GitBranch,
  History,
  LoaderCircle,
  Pencil,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  Skull,
  Sparkles,
  Sprout,
  Trash2,
  TriangleAlert,
  Undo2,
  WandSparkles,
  X,
  type LucideIcon,
} from "lucide-react";
import {
  Fragment,
  memo,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { CastRow, CueLine, type CastPerson } from "@/components/chat/CastRow";
import { Journal, type CharacterLibrary, type JournalTab } from "@/components/chat/Journal";
import { NamesContext, PersonCard, useNames, type Picked } from "@/components/chat/People";
import { SceneMenu } from "@/components/chat/SceneMenu";
import { SendIcon } from "@/components/chat/SendIcon";
import { ToolsMenu } from "@/components/chat/ToolsMenu";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { PredictBar, SpellLayer } from "@/components/common/Spell";
import { RETRY_TURN } from "@/components/shell/ApiNotice";
import { asFitted, blankCard, castOf, KIND_BY_ID, membersOf, PLAYER_META, playerLabel, storyLore, type Card, type PlayerCard } from "@/lib/cards/cards";
import { NARRATION_CUE, partsOf, sameName, sceneCard, tintOf } from "@/lib/story/speakers";
import { branchCut, branchedAt, MAX_KEPT_NUDGES, messageText, useChats, versionKey, withText, type Chat, type ChatMessage } from "@/lib/story/chats";
import { fillNames, smartQuotes, snapToWords, toParagraphs, withoutUnwritten, type Mark } from "@/lib/story/chatText";
import { namesIn, type NameHit } from "@/lib/story/names";
import { chime } from "@/lib/story/chime";
import { assistCard, draftOf, fitCharacter, fromDraft, quickStart } from "@/lib/cards/designer";
import { useLibrary } from "@/lib/cards/library";
import { log } from "@/lib/app/log";
import {
  branchStory,
  devKill,
  epilogue,
  narrate,
  RESTART,
  newLife,
  opening,
  draftAhead,
  prewarm,
  readNudge,
  recap,
  rewritePassage,
  storyClosed,
  personCard,
  storyToCard,
  suggestChoices,
  untrack,
  type Fate,
  type NarratorContext,
  withRetries,
} from "@/lib/story/narrator";
import { TEXT_SCALE, usePrefs } from "@/lib/app/prefs";
import { phaseOf, setSkyPhase, setSkyTint } from "@/lib/app/sky";
import { keepPlace, placeOf } from "@/lib/story/storyPlace";
import { cn, composing, showMessage } from "@/lib/utils";

export interface ChatPlayer {
  name: string;
  description: string;
  image: string | null;
  /** Ids of the Codex on their Player Card. */
  codex: string[];
}

interface ChatScreenProps {
  initial: Chat;
  /** The message to open on. Without one, the story opens at its newest. */
  at?: string;
  card: Card;
  player: ChatPlayer;
  /** Opens another story (a New Life). */
  onPlay?: (chatId: string) => void;
}

type Choices = { key: string | null; status: "none" | "loading" | "ready"; list: string[] };
type Selection = { id: string; start: number; end: number; x: number; y: number; note: string; busy: boolean; placed: boolean };
type Pending = { id: string; fresh: boolean } | null;

const POP_HALF = 176;
/** How long an introduction must stay on screen before the world is set up again for it. */
const INTRO_SETTLE_MS = 2000;
/** The same for the first turn being typed: how long its words have to stay as they are before the
    place they set is built ahead of Send. Longer each time they change after all, and hardly any
    for a text pasted in whole. */
const DRAFT_SETTLE_MS = 1500;
const DRAFT_SETTLE_MAX_MS = 8000;
const PASTED_SETTLE_MS = 200;

/* A typo or a rephrase, not a different deed: a few characters changed, at most about a twelfth
   of the message. Those keep what happened without asking. */
function smallEdit(a: string, b: string) {
  if (Math.abs(a.length - b.length) > 20) return false;
  let row = Array.from({ length: b.length + 1 }, (_, j) => j);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) next[j] = Math.min(row[j] + 1, next[j - 1] + 1, row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    row = next;
  }
  const d = row[b.length];
  return d <= Math.min(20, Math.max(3, Math.round(Math.max(a.length, b.length) / 12)));
}

/* What the player does on the play screen, in the session log beside what the engine did
   about it, so a session can be read back step by step. */
const quote = (t: string, max = 200) => {
  const one = t.replace(/\s+/g, " ").trim();
  return `"${one.length > max ? `${one.slice(0, max)}...` : one}"`;
};
const act = (what: string) => log("info", `[player] ${what}`);

function lastIndexWhere<T>(list: T[], test: (x: T) => boolean) {
  for (let i = list.length - 1; i >= 0; i--) if (test(list[i])) return i;
  return -1;
}

function Portrait({ image, icon: Icon, className }: { image: string | null; icon: LucideIcon; className: string }) {
  return (
    <div className={cn("chat-av", className)} aria-hidden>
      {image ? <img src={image} alt="" draggable={false} /> : <Icon strokeWidth={2} />}
    </div>
  );
}

function Dots() {
  return (
    <div className="chat-dots" aria-hidden>
      <span />
      <span />
      <span />
    </div>
  );
}

/* Splitting a message into styled runs walks it letter by letter, and every streamed word
   re-renders the whole story: in a long story that was every message parsed again per token.
   A message only parses again when its own text or highlights change. */
const sameMarks = (a: Mark[] | undefined, b: Mark[] | undefined) =>
  (a?.length ?? 0) === (b?.length ?? 0) && (a ?? []).every((m, i) => m.start === b![i].start && m.end === b![i].end && m.className === b![i].className);
type ParagraphsProps = { text: string; speech: string; marks?: Mark[]; from?: number; to?: number };
const sameText = (p: ParagraphsProps, n: ParagraphsProps) => p.text === n.text && p.speech === n.speech && p.from === n.from && p.to === n.to && sameMarks(p.marks, n.marks);
const sameHits = (a: NameHit[], b: NameHit[]) => a === b || (a.length === b.length && a.every((h, i) => h.start === b[i].start && h.end === b[i].end && h.who === b[i].who));
const Runs = memo(RunsInner, (p, n) => sameText(p, n) && sameHits(p.names, n.names));

/** A message's words. Someone new to know only draws again the messages that name them. */
const Paragraphs = memo(function Paragraphs(props: ParagraphsProps) {
  const known = useContext(NamesContext);
  const { text } = props;
  const names = useMemo(() => (known ? namesIn(text, known) : []), [text, known]);
  return <Runs {...props} names={names} />;
}, sameText);

/** `from` and `to` show only that stretch of the text, with offsets counted in all of it. */
function RunsInner({ text, speech, marks, from, to, names }: ParagraphsProps & { names: NameHit[] }) {
  return (
    <>
      {toParagraphs(text, marks, from, to, names).map((segs, i) => (
        <p key={i}>
          {segs.map((s) => (
            <span key={s.offset} data-o={s.offset} data-who={s.who} className={cn(s.speech && speech, s.act && "chat-act", s.marks)}>
              {s.text}
            </span>
          ))}
        </p>
      ))}
    </>
  );
}

/* The reply being written, kept outside the play screen's state: each streamed word re-renders
   only the message it lands in, not the whole story around it. */
type TextStore = { get: () => string; set: (text: string) => void; subscribe: (on: () => void) => () => void };

function textStore(): TextStore {
  let text = "";
  const subs = new Set<() => void>();
  return {
    get: () => text,
    set: (t) => {
      text = t;
      subs.forEach((on) => on());
    },
    subscribe: (on) => {
      subs.add(on);
      return () => subs.delete(on);
    },
  };
}

function StreamedParagraphs({ store, marks, onGrow }: { store: TextStore; marks: Mark[]; onGrow: () => void }) {
  const text = useSyncExternalStore(store.subscribe, store.get);
  // The story re-renders no more while this grows, so the newest words are kept in view here.
  useLayoutEffect(onGrow, [text, onGrow]);
  return <Paragraphs text={text} speech="chat-speech" marks={marks} />;
}

/* A Group's, a World's and a Scenario's replies come person by person (lib/story/speakers.ts): each
   part under its speaker's own portrait and name, as if each of them answered in turn. The
   scene (before the first name, or after [Scene]) goes under the card, badged with its kind so
   the card's own narration is told apart. Someone with a name but no card (a guard captain the
   story just met) gets a face of their own: their initial, in their own pastel. */
type Face = { name: string; image: string | null; kind: "scene" | "member" | "npc" };
/** The card, its characters, the names a reply can open a part with (the characters first), and
 *  the people a reply with no name lines is split among (its characters and who matters here). */
type Cast = { card: Card; members: Card[]; names: string[]; people: string[] };

interface DraftBoxProps {
  store: TextStore;
  target: RefObject<HTMLTextAreaElement | null>;
  /** What Phrase Prediction learns from. */
  texts: [string, number][];
  designing: boolean;
  queued: boolean;
  /** Something can be sent now. */
  ready: boolean;
  /** Even an empty box can be sent: the moment carries on. */
  bare: boolean;
  onType: () => void;
  onSend: () => void;
  /** The box may have grown or shrunk with its text. */
  onGrow: () => void;
  /** Up, pressed in an empty box. */
  onUp: () => void;
}

/** The message box, with its word suggestions, spelling and Send. Its text is kept in a store like
    a streaming reply's, so a key pressed in a long story doesn't draw every message above it again. */
function DraftBox({ store, target, texts, designing, queued, ready, bare, onType, onSend, onGrow, onUp }: DraftBoxProps) {
  const draft = useSyncExternalStore(store.subscribe, store.get);
  useLayoutEffect(onGrow, [draft, onGrow]);
  return (
    <>
      <PredictBar target={target} value={draft} texts={texts} disabled={queued} />
      <div className="chat-row">
        <textarea
          ref={target}
          className="chat-input"
          rows={1}
          aria-label="Message"
          title={designing ? undefined : "Keep thoughts in your chat and out of story prompts with [private]…[/private]."}
          placeholder={designing ? "What Do You Want to Play?" : "Type a Message..."}
          disabled={queued}
          value={draft}
          onChange={(e) => {
            onType();
            store.set(e.target.value);
          }}
          onKeyDown={(e) => {
            if (composing(e)) return;
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              onSend();
            } else if (e.key === "ArrowUp" && !draft) {
              e.preventDefault();
              onUp();
            }
          }}
        />
        <SpellLayer target={target} value={draft} />
        <button type="button" className="chat-send" aria-label="Send" disabled={!ready || (!bare && !draft.trim())} onClick={onSend}>
          <SendIcon />
        </button>
      </div>
    </>
  );
}

function faceOf(name: string | null, cast: Cast): Face {
  const scene: Face = { name: cast.card.name.trim() || "Untitled", image: cast.card.image, kind: "scene" };
  if (name === null) return scene;
  const member = cast.members.find((c) => sameName(c.name, name));
  if (member) return { name: member.name.trim() || name, image: member.image, kind: "member" };
  if (sameName(cast.card.name, name)) return scene;
  return { name, image: null, kind: "npc" };
}

/** A face's portrait: a character's picture, the card's with its kind's badge for the scene, or
 *  the initial of anyone with no picture, in their own pastel. */
function FaceAvatar({ face, icon: Icon }: { face: Face; icon: LucideIcon }) {
  if (face.kind === "npc" || (face.kind === "member" && !face.image)) {
    return (
      <div className="chat-av is-narrator is-npc" style={{ "--tint": tintOf(face.name) } as CSSProperties} aria-hidden>
        {(face.name.trim()[0] ?? "?").toUpperCase()}
      </div>
    );
  }
  if (face.kind === "member") return <Portrait image={face.image} icon={KIND_BY_ID.character.icon} className="is-narrator" />;
  // A card with no picture already shows its kind's icon, so only a picture gets the badge.
  if (!face.image) return <Portrait image={null} icon={Icon} className="is-narrator" />;
  return (
    <div className="chat-av-wrap">
      <Portrait image={face.image} icon={Icon} className="is-narrator" />
      <span className="chat-av-badge" aria-hidden>
        <Icon strokeWidth={2.2} />
      </span>
    </div>
  );
}

/** The portrait and name at the top of a reply: whoever leads its first part. */
function GroupFace({ text, cast, icon, tools }: { text: string; cast: Cast; icon: LucideIcon; tools: ReactNode }) {
  const first = useMemo(() => partsOf(text, cast.names, cast.people)[0], [text, cast.names, cast.people]);
  const face = faceOf(first?.name ?? null, cast);
  return (
    <>
      <FaceAvatar face={face} icon={icon} />
      <div className="chat-head">
        <div className="chat-name">{face.name}</div>
        <div className="chat-tools">{tools}</div>
      </div>
    </>
  );
}

function StreamedGroupFace({ store, ...rest }: { store: TextStore; cast: Cast; icon: LucideIcon; tools: ReactNode }) {
  const text = useSyncExternalStore(store.subscribe, store.get);
  return <GroupFace text={text} {...rest} />;
}

/** The reply's parts, each after the first opening on its speaker's portrait and name. */
function GroupParagraphs({ text, cast, icon, marks }: { text: string; cast: Cast; icon: LucideIcon; marks?: Mark[] }) {
  const parts = useMemo(() => partsOf(text, cast.names, cast.people), [text, cast.names, cast.people]);
  return (
    <>
      {parts.map((p, i) => {
        const face = i > 0 ? faceOf(p.name, cast) : null;
        return (
          <Fragment key={`${i}:${p.name ?? ""}`}>
            {face && (
              <div className="chat-part-head">
                <FaceAvatar face={face} icon={icon} />
                <span className="chat-name">{face.name}</span>
              </div>
            )}
            <Paragraphs text={text} from={p.start} to={p.end} speech="chat-speech" marks={marks} />
          </Fragment>
        );
      })}
    </>
  );
}

function StreamedGroupParagraphs({ store, cast, icon, marks, onGrow }: { store: TextStore; cast: Cast; icon: LucideIcon; marks: Mark[]; onGrow: () => void }) {
  const text = useSyncExternalStore(store.subscribe, store.get);
  useLayoutEffect(onGrow, [text, onGrow]);
  return <GroupParagraphs text={text} cast={cast} icon={icon} marks={marks} />;
}

function ToolButton({ label, onClick, className, children }: { label: string; onClick: () => void; className?: string; children: ReactNode }) {
  return (
    <button type="button" aria-label={label} className={cn("chat-ib", className)} onClick={onClick}>
      {children}
    </button>
  );
}

/** The play screen: the story so far, the choices drawer and the message box. */
export function ChatScreen({ initial, at, card, player, onPlay }: ChatScreenProps) {
  const { prefs } = usePrefs();
  const { saveChat } = useChats();
  const { cards: saved, codex, players, saveCard } = useLibrary();
  const kind = KIND_BY_ID[card.kind];
  /* Quick Play: the story's card is written from the player's first message (the premise),
     which stays on screen but is never part of the story the AIs read. */
  const quick = !!card.quick;
  const narratorName = card.name.trim() || "Untitled";
  // The solo characters the card brings: a Group's members, or a Scenario's or World's Characters.
  const [chat, setChat] = useState<Chat>(initial);
  const { guests, fitted } = chat;
  const cards = useMemo(() => asFitted(saved, fitted), [saved, fitted]);
  const castCards = useMemo(() => castOf(card, cards, guests), [card, cards, guests]);
  // A Group's, a World's and a Scenario's replies are shown person by person (the backend writes
  // them that way: compose::has_cast).
  const group = useMemo<Cast | null>(
    () =>
      card.kind !== "character" || card.cast === "group"
        ? { card, members: castCards, names: [...castCards.map((c) => c.name), card.name].filter((n) => n.trim()), people: castCards.map((c) => c.name).filter((n) => n.trim()) }
        : null,
    [card, castCards],
  );

  // Everyone's cards as the storyteller reads them: a Group in a World is there beside its members.
  const memberCards = useMemo(() => membersOf(card, cards, guests), [card, cards, guests]);
  // The World or Scenario this character's story is set in.
  const settingId = chat.setting;
  const setting = useMemo(() => (card.kind === "character" && settingId ? (cards.find((c) => c.id === settingId && c.kind !== "character") ?? null) : null), [card.kind, cards, settingId]);

  // The story's Codex: its characters' own, the Player Card's, and the World's around them.
  const playerCodex = (player.codex ?? []).join("\n");
  const lore = useMemo(() => {
    const own = [card, ...memberCards].filter((c) => c.kind === "character").flatMap((c) => c.codex);
    const around = card.kind === "character" ? (setting?.codex ?? []) : card.codex;
    return storyLore(codex, own, playerCodex.split("\n"), around);
  }, [card, memberCards, setting, playerCodex, codex]);

  const [pending, setPending] = useState<Pending>(null);
  const [thinking, setThinking] = useState(false);
  /** The message a reply is streaming into; its words so far are in `streamed`. */
  const [stream, setStream] = useState<string | null>(null);
  const [streamed] = useState(textStore);
  const [choices, setChoices] = useState<Choices>({ key: null, status: "none", list: [] });
  const [picked, setPicked] = useState(-1);
  const [draft] = useState(() => {
    const store = textStore();
    store.set(initial.draft ?? placeOf(initial.id)?.words ?? "");
    return store;
  });
  const setDraft = draft.set;
  // Phrase Prediction learns from this story: the player's own messages count most, so the
  // chips sound like them; the story's words bring its names and places.
  const learnFrom = useMemo<[string, number][]>(
    () => chat.messages.map((m) => [messageText(m), m.role === "player" ? 4 : 1]),
    [chat.messages],
  );
  const [editing, setEditing] = useState<{ id: string; draft: string } | null>(null);
  const [sel, setSel] = useState<Selection | null>(null);
  const [fresh, setFresh] = useState<{ id: string; start: number; end: number } | null>(null);
  const [trashAsk, setTrashAsk] = useState<number | null>(null);
  /* An answered message of the player's was edited: keep what happened, or replay from it. */
  const [editAsk, setEditAsk] = useState<{ i: number; text: string } | null>(null);
  /* A branch was asked for at this message. */
  const [branchAsk, setBranchAsk] = useState<number | null>(null);
  const [replayHot, setReplayHot] = useState(false);
  const [armed, setArmed] = useState<string | null>(null);
  const [fate, setFate] = useState<Fate | null>(null);
  /** Who answers the next turn, in the order picked (CastRow). Sent with the next message. */
  const [cue, setCue] = useState<string[]>([]);
  /** The cast's people the world knows to be elsewhere or dead: dimmed, and out of any cue. A
   *  sync that didn't read it (Undo on a change notice) leaves the last one standing. */
  const [away, setAway] = useState<string[]>([]);
  /** The people who matter the player character can see now, besides the cast (an important NPC). */
  const [here, setHere] = useState<string[]>([]);
  const fateAway = fate?.away;
  const fateHere = fate?.here;
  useEffect(() => {
    const same = (a: string[], b: string[]) => a.length === b.length && a.every((n, i) => n === b[i]);
    if (fateAway) setAway((a) => (same(a, fateAway) ? a : fateAway));
    if (fateHere) setHere((h) => (same(h, fateHere) ? h : fateHere));
  }, [fateAway, fateHere]);
  // A scene can be cued from the setting as well as from its own story.
  const scene = sceneCard(card, setting);
  const worldFace = useMemo<CastPerson | null>(() => {
    if (!scene) return null;
    const { icon, color } = KIND_BY_ID[scene.kind];
    return { name: NARRATION_CUE, image: scene.image, narrator: { label: scene.name.trim() || "Untitled", icon, color } };
  }, [scene]);
  // The portraits beside the message box (CastRow): the world itself on a World or Scenario, the
  // card's characters who are here (or whom the world hasn't placed yet), then anyone else who
  // matters and is here. Nobody away shows.
  const castPeople = useMemo<CastPerson[]>(() => {
    if (!group) return worldFace ? [worldFace] : [];
    const people: CastPerson[] = castCards
      .map((c) => ({ name: c.name.trim() || "Untitled", image: c.image }))
      .filter((p) => !away.some((n) => sameName(n, p.name)));
    for (const n of here) if (n.trim()) people.push({ name: n.trim(), image: null });
    const unique = people.filter((p, i, all) => all.findIndex((q) => sameName(q.name, p.name)) === i);
    return worldFace ? [worldFace, ...unique] : unique;
  }, [group, castCards, away, here, worldFace]);
  // The cast as replies are read: with who matters here, so a reply written with no name lines
  // still shows an important newcomer under their own face (speakers.ts partsOf).
  const speaking = useMemo<Cast | null>(() => (group ? { ...group, people: [...group.people, ...here.filter((n) => !group.people.some((c) => sameName(c, n)))] } : null), [group, here]);
  // Faces for the cue lines under older turns: every character's, here or not.
  const castFaces = useMemo<CastPerson[]>(() => [...(worldFace ? [worldFace] : []), ...castCards.map((c) => ({ name: c.name.trim() || "Untitled", image: c.image }))], [castCards, worldFace]);
  // Someone who left the room leaves the order too.
  useEffect(() => {
    setCue((c) => {
      const left = c.filter((n) => castPeople.some((p) => sameName(p.name, n)));
      return left.length === c.length ? c : left;
    });
  }, [castPeople]);
  const toggleCue = (name: string) => {
    const next = cue.some((n) => sameName(n, name)) ? cue.filter((n) => !sameName(n, name)) : [...cue, name];
    const said = next.map((n) => (n === NARRATION_CUE ? `${worldFace?.narrator?.label ?? narratorName} (the world)` : n));
    act(next.length ? `picked who answers next: ${said.join(", then ")}` : "cleared who answers next");
    setCue(next);
  };
  /* Something failed three times in a row: an error card with a retry. */
  const [failure, setFailure] = useState<{ title: string; retry: () => void; goOn?: () => void } | null>(null);
  // The reply the player chose to go on without a world update for, told to the next run only.
  const skipUpdate = useRef<string | undefined>(undefined);
  // Something wrong with this story's save, as the backend found it (Fate.warning).
  const [warning, setWarning] = useState<string | null>(null);
  const failed = failure?.title;
  // The online storyteller's popup chose the local model: the turn that failed goes again now.
  const failureRef = useRef(failure);
  failureRef.current = failure;
  useEffect(() => {
    const again = () => {
      const f = failureRef.current;
      if (!f) return;
      setFailure(null);
      f.retry();
    };
    window.addEventListener(RETRY_TURN, again);
    return () => window.removeEventListener(RETRY_TURN, again);
  }, []);
  useEffect(() => {
    if (failed) log("warn", `[screen] error card shown: ${failed}`);
  }, [failed]);
  const [choicesNonce, setChoicesNonce] = useState(0);
  const [lifeMenu, setLifeMenu] = useState(false);
  const [starting, setStarting] = useState(false);
  /* "Previously": shown when coming back to a story after time away, until dismissed or the story moves on. */
  const [previously, setPreviously] = useState<{ text: string; at: number } | null>(null);

  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const editRef = useRef<HTMLTextAreaElement>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const stick = useRef(!at && !placeOf(initial.id)?.at);
  const abortRef = useRef<AbortController | null>(null);
  // A narrator run is under way. Set and cleared synchronously, unlike `busy`, so two clicks
  // landing before a render (New Life, Give Up) can't both start one.
  const running = useRef(false);
  const mimicRef = useRef<number | null>(null);
  // The whole choice being typed into the box, while it's still typing.
  const mimicFull = useRef<string | null>(null);
  const followRef = useRef(0);
  // An introduction just flipped to, before the world is set up again for it (setVersion).
  const introSettle = useRef<number | null>(null);
  const cancelIntroSettle = () => {
    if (introSettle.current !== null) window.clearTimeout(introSettle.current);
    introSettle.current = null;
  };
  const baseline = useRef(initial);
  const latest = useRef(chat);
  // Nudges the player took back, so a reading that comes in late doesn't bring one back.
  const withdrawn = useRef(new Set<string>());
  latest.current = chat;
  // Messages already there when the story opened, all but the newest two: they appear at once.
  // Each message fades in with a blur, and a long story starting a thousand of those together
  // stalled the screen on opening.
  const settled = useRef(new Set(initial.messages.slice(0, -2).map((m) => m.id)));
  // The engine's work after a reply (tracking what changed, people's reactions) runs while the
  // player reads and types. Calls still running, and whether any are.
  const syncs = useRef(0);
  const [syncing, setSyncing] = useState(false);
  // A message sent before that work finished waits for it in the backend's queue. Until its
  // reply starts, the box is locked, so nothing else can be sent on top of it.
  const [queued, setQueued] = useState(false);
  /* The change notice: what the engine read from the newest reply, with Undo (Settings > General >
     Story Notifications). It goes when the story moves on, and Undo is only offered until then. */
  const [notice, setNotice] = useState<{ reply: string; lines: string[]; state: "shown" | "undoing" | "undone" | "late" } | null>(null);
  const [noticeHeld, setNoticeHeld] = useState(false);
  const noticesOn = useRef(prefs.changeNotices);
  noticesOn.current = prefs.changeNotices;

  // Each story keeps its own drawer: closed in a new story, as it was left in an old one.
  const drawerOpen = !!chat.choicesOpen;
  // A highlight being rewritten counts too: a reroll, edit or send meanwhile would land in the
  // same version and one of the two would be lost.
  const busy = thinking || stream !== null || starting || !!sel?.busy;
  const messages = chat.messages;
  const last = messages[messages.length - 1];
  const lastNarrator = lastIndexWhere(messages, (m) => m.role === "narrator");
  /* Death: the story stops until the player tries again or gives up. Giving up writes the
     epilogue; after it the player can keep talking, outside the story. */
  const ended = messages.some((m) => m.epilogue);
  const dead = !!fate?.dead && !ended;
  /* An ending the story reached: the player keeps playing in the world, or lets it close with an
     epilogue (then afterword, as after giving up). */
  const ending = fate?.ending && !ended && !dead && chat.endingSeen !== fate.ending.name ? fate.ending : null;

  // Include the debounced edit, but never persist a streaming placeholder.
  // Closing WUPI doesn't wait for a reply: the story is saved without the unwritten one, and
  // a message left unanswered gets its answer when the story opens again (resync's resume).
  useEffect(() => beforeFlush((closing) => {
    const writing = busy || running.current;
    if (writing && !closing) throw new Error("Finish or stop the current reply before continuing.");
    const current = latest.current;
    const messages = writing && pending ? withoutUnwritten(current.messages, pending.id) : current.messages;
    if (messages !== current.messages) {
      flushSync(() => saveChat({ ...current, messages }));
    } else if (current !== baseline.current) {
      flushSync(() => saveChat(current));
      baseline.current = current;
    }
  }), [busy, pending, saveChat]);

  /* Saving: quietly after changes settle, and once more when leaving. */
  useEffect(() => {
    if (busy || chat === baseline.current) return;
    const t = window.setTimeout(() => {
      if (chat === baseline.current) return;
      saveChat(chat);
      baseline.current = chat;
    }, 300);
    return () => window.clearTimeout(t);
  }, [chat, busy, saveChat]);

  useEffect(
    () => () => {
      abortRef.current?.abort();
      if (mimicRef.current !== null) window.clearTimeout(mimicRef.current);
      if (introSettle.current !== null) window.clearTimeout(introSettle.current);
      cancelAnimationFrame(followRef.current);
      if (latest.current !== baseline.current) saveChat(latest.current);
    },
    [saveChat],
  );

  // Leaving while a branch is being made doesn't open it over whatever is on screen by then.
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    // The words the story opened with are in the box now.
    if (latest.current.draft) setChat((c) => ({ ...c, draft: undefined }));
    return () => {
      open.current = false;
    };
  }, []);

  const chatId = chat.id;
  const { pronouns, distance, narration, tracking, systems } = prefs;
  const legacy = chat.legacy;
  const ctxFor = useCallback(
    (history: ChatMessage[], rerollOf?: string): NarratorContext => ({
      rerollOf,
      legacy,
      chatId,
      card,
      setting,
      members: memberCards.map((c) => ({ name: c.name, description: c.description })),
      player: { name: player.name, description: player.description },
      codex: lore,
      profile: { pronouns, distance, narration, tracking },
      systems,
      history: history
        // Quick Play's premise made the card: the story itself opens on the introduction.
        .filter((m) => !m.premise)
        .map((m) => ({ id: m.id, role: m.role, text: messageText(m), afterword: m.afterword, epilogue: m.epilogue, finale: m.finale, opening: m.opening, nudge: m.nudge, cue: m.cue }))
        // A cue with no words is still the player's turn: the moment passed to who they picked.
        .filter((h) => h.text.trim() || (h.role === "player" && h.cue?.length)),
      // Read as the story stands when it's sent, without remaking every job that holds ctxFor.
      kept: latest.current.kept ?? [],
    }),
    [chatId, legacy, card, setting, memberCards, lore, player.name, player.description, pronouns, distance, narration, tracking, systems],
  );

  /* Whenever the story changes without the narrator writing, the backend brings the world in line
     (undoing deleted turns, swapping reroll versions), readies the next turn, and reports fate.
     With `resume` (the story just opened), a newest message of the player's that never got its
     answer gets it now: a turn cut off by the screen reloading or the story being left mid
     reply once sat unanswered with no way forward but deleting it (playtest 3, B04). */
  const resync = useCallback(
    (history: ChatMessage[], resume = false, reworded?: string) => {
      syncs.current += 1;
      setSyncing(true);
      prewarm({ ...ctxFor(history), reworded })
        .finally(() => {
          syncs.current -= 1;
          if (syncs.current === 0) setSyncing(false);
        })
        .then((f) => {
          if (!f) return;
          setFate(f);
          if (f.warning) setWarning(f.warning);
          // The ending they played on past was taken back with its turn: reached again, it's new.
          if (!f.ending) setChat((c) => (c.endingSeen ? { ...c, endingSeen: undefined } : c));
          const now = latest.current.messages;
          const tail = now[now.length - 1];
          // Only while that reply is still the newest message: anything later can't be undone.
          if (f.changes?.lines.length && noticesOn.current && tail?.id === f.changes.reply) {
            setNotice({ reply: f.changes.reply, lines: f.changes.lines, state: "shown" });
          }
          if (resume && !f.dead && !running.current && now === history && tail?.role === "player" && !tail.intro && !tail.premise) actions.current.send();
        })
        .catch(() => setFailure({ title: "Couldn't Update the World", retry: () => actions.current.resync() }));
    },
    [ctxFor],
  );

  /* Retry buttons always act on the story as it is now, not as it was when something failed. */
  const actions = useRef({ resync: () => {}, send: () => {}, reroll: () => {}, rewrite: () => {}, newLife: () => {}, opening: () => {}, design: (_premise: string) => {} });

  /* Opening the story warms its cache; closing it stops its jobs and saves the cache. */
  useEffect(() => {
    const opened0 = latest.current.messages;
    // A Quick Play premise left without its card (the screen closed while it was being written)
    // gets one now.
    const waiting = opened0.length === 1 && opened0[0].premise ? messageText(opened0[0]) : "";
    // A New Life story starts by having the narrator open it.
    if (latest.current.legacy && latest.current.messages.length === 0) actions.current.opening();
    else if (waiting.trim()) actions.current.design(waiting);
    else resync(latest.current.messages, true);
    // Back after time away: a short recap, for the player only.
    setPreviously(null);
    const opened = latest.current.messages;
    let live = true;
    if (opened.length) {
      void recap(ctxFor(opened)).then((text) => {
        if (live && text && latest.current.id === chatId) setPreviously({ text, at: opened.length });
      });
    }
    return () => {
      live = false;
      storyClosed(chatId);
    };
    // Only when the story itself changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chatId]);

  /* The sky behind the story: the card's color, and the hour it is in the story's world. */
  const skyPart = fate?.sky;
  useEffect(() => {
    setSkyTint(kind.color);
    setSkyPhase(phaseOf(skyPart));
  }, [kind.color, skyPart]);

  /* The recap goes once the story moves on (a message sent, deleted or rerolled). */
  useEffect(() => {
    if (previously && (messages.length !== previously.at || busy)) setPreviously(null);
  }, [previously, messages.length, busy]);

  /* Dev builds: window.__wupiDevKill() pretends the player died, to try the death flow. */
  useEffect(() => {
    if (!import.meta.env.DEV) return;
    const w = window as unknown as { __wupiDevKill?: () => void };
    w.__wupiDevKill = () => void devKill(ctxFor(latest.current.messages)).then((f) => f && setFate(f));
    return () => {
      delete w.__wupiDevKill;
    };
  }, [ctxFor]);

  /* Choices: made fresh for every narrator message, only while the drawer is open. Each version
     keeps its own, so cycling back to an older reroll shows its choices without regenerating. */
  const lastVersion = last && last.role === "narrator" ? versionKey(messageText(last)) : null;
  const lastKey = last && lastVersion ? `${last.id}:${lastVersion}` : null;
  useEffect(() => {
    if (!drawerOpen || busy || ended || dead || !lastKey || !lastVersion || choices.key === lastKey) return;
    const target = latest.current.messages[latest.current.messages.length - 1];
    const saved = target?.choices?.[lastVersion];
    setPicked(-1);
    if (saved?.length) {
      setChoices({ key: lastKey, status: "ready", list: saved });
      return;
    }
    const ctrl = new AbortController();
    setChoices({ key: lastKey, status: "loading", list: [] });
    withRetries(() => suggestChoices(ctxFor(latest.current.messages), ctrl.signal), ctrl.signal)
      .then((raw) => {
        const list = raw.map(smartQuotes);
        setChoices((c) => (c.key === lastKey ? { key: lastKey, status: list.length ? "ready" : "none", list } : c));
        if (list.length && target) {
          setChat((c) => ({
            ...c,
            messages: c.messages.map((m) => (m.id === target.id ? { ...m, choices: { ...m.choices, [lastVersion]: list } } : m)),
          }));
        }
      })
      .catch(() => {
        if (ctrl.signal.aborted) return;
        setChoices((c) => (c.key === lastKey ? { key: null, status: "none", list: [] } : c));
        setFailure({ title: "Couldn't Make Choices", retry: () => setChoicesNonce((n) => n + 1) });
      });
    return () => {
      ctrl.abort();
      setChoices((c) => (c.key === lastKey && c.status === "loading" ? { key: null, status: "none", list: [] } : c));
    };
    // choices.key is read, not tracked: new choices are only needed when the story changes.
  }, [drawerOpen, busy, ended, dead, lastKey, lastVersion, ctxFor, choicesNonce]);

  /* Opened from a search: at the message it found. */
  useLayoutEffect(() => {
    if (at) showMessage(at);
  }, [at]);

  /* Back from another page: where it was left. Leaving keeps the words not sent yet and, unless
     it's at the newest message, the message at the top of the screen. */
  useLayoutEffect(() => {
    const was = placeOf(chatId)?.at;
    const box = listRef.current;
    const el = was && !at ? document.getElementById(`turn-${was.id}`) : null;
    if (was && el && box) box.scrollTop += el.getBoundingClientRect().top - box.getBoundingClientRect().top - was.offset;
    return () => {
      const top = box?.getBoundingClientRect().top ?? 0;
      const seen = stick.current ? undefined : [...(box?.querySelectorAll('[id^="turn-"]') ?? [])].find((m) => m.getBoundingClientRect().bottom > top);
      keepPlace(chatId, {
        words: mimicRef.current !== null && mimicFull.current ? mimicFull.current : draft.get(),
        at: seen ? { id: seen.id.slice(5), offset: seen.getBoundingClientRect().top - top } : null,
      });
    };
    // Once, on opening and on leaving.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /* Keep the newest message in view. */
  useLayoutEffect(() => {
    if (!stick.current || editing || sel) return;
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  });
  /* The same while a reply streams in (StreamedParagraphs): nothing can be edited or highlighted then. */
  const keepInView = useCallback(() => {
    const el = listRef.current;
    if (stick.current && el) el.scrollTop = el.scrollHeight;
  }, []);
  /* And while the message box grows, unless a message is being edited or highlighted. */
  const holding = !!editing || !!sel;
  const boxGrew = useCallback(() => {
    if (!holding) keepInView();
  }, [holding, keepInView]);
  const follow = (ms: number) => {
    const end = performance.now() + ms;
    const tick = () => {
      const el = listRef.current;
      if (stick.current && el) el.scrollTop = el.scrollHeight;
      if (performance.now() < end) followRef.current = requestAnimationFrame(tick);
    };
    cancelAnimationFrame(followRef.current);
    followRef.current = requestAnimationFrame(tick);
  };

  /* Place the rewrite popup over the first line of the highlight. */
  useLayoutEffect(() => {
    if (!sel || sel.placed || !wrapRef.current) return;
    const span = wrapRef.current.querySelector(".chat-sel");
    if (!span) return;
    const w = wrapRef.current.getBoundingClientRect();
    const r = span.getClientRects()[0] ?? span.getBoundingClientRect();
    const x = Math.max(POP_HALF, Math.min(Math.max(POP_HALF, w.width - POP_HALF), r.left - w.left + r.width / 2));
    setSel({ ...sel, x, y: r.top - w.top, placed: true });
  }, [sel]);

  /* Esc closes the delete warning, the edit question and the branch question. */
  useEffect(() => {
    if (trashAsk === null && editAsk === null && branchAsk === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setTrashAsk(null);
        setEditAsk(null);
        setBranchAsk(null);
        setReplayHot(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [trashAsk, editAsk, branchAsk]);

  const clearTransient = () => {
    setSel(null);
    setFresh(null);
    setEditing(null);
    setArmed(null);
    setNotice(null);
  };

  /* Unlocked again once the queued message's reply begins: the cursor goes back in the box. */
  const wasQueued = useRef(false);
  useEffect(() => {
    if (wasQueued.current && !queued) inputRef.current?.focus();
    wasQueued.current = queued;
  }, [queued]);

  /* The change notice fades on its own after a while, unless the mouse is resting on it. */
  useEffect(() => {
    if (!notice || noticeHeld || notice.state === "undoing") return;
    const t = window.setTimeout(() => setNotice(null), notice.state === "shown" ? 14000 : 2400);
    return () => window.clearTimeout(t);
  }, [notice, noticeHeld]);
  useEffect(() => {
    if (!prefs.changeNotices) setNotice(null);
  }, [prefs.changeNotices]);
  // A notice that goes while the mouse rests on it never hears the mouse leave: the next one
  // starts unheld.
  const noticeReply = notice?.reply;
  useEffect(() => {
    setNoticeHeld(false);
  }, [noticeReply]);

  /* Undo on the notice: the world forgets what the engine read from that reply. */
  const undoChanges = async () => {
    if (!notice || notice.state !== "shown" || busy) return;
    const n = notice;
    act(`undid what the engine read from reply ${n.reply}: ${n.lines.join("; ")}`);
    setNotice({ ...n, state: "undoing" });
    try {
      const f = await untrack(chatId, n.reply);
      if (f) setFate(f);
      setNotice((x) => (x?.reply === n.reply ? { ...n, state: "undone" } : x));
    } catch (e) {
      log("warn", `[player] the undo came too late: ${String(e)}`);
      setNotice((x) => (x?.reply === n.reply ? { ...n, state: "late" } : x));
    }
  };

  /* Typing a picked choice into the box, like the player would. */
  const stopMimic = () => {
    if (mimicRef.current !== null) {
      window.clearTimeout(mimicRef.current);
      mimicRef.current = null;
    }
    mimicFull.current = null;
  };
  const mimic = (full: string) => {
    stopMimic();
    setDraft("");
    mimicFull.current = full;
    let i = 0;
    const step = () => {
      i += 1;
      setDraft(full.slice(0, i));
      const el = inputRef.current;
      if (el) el.scrollTop = el.scrollHeight;
      if (i >= full.length) {
        mimicRef.current = null;
        mimicFull.current = null;
        if (el) {
          el.focus();
          el.setSelectionRange(full.length, full.length);
        }
        return;
      }
      const ch = full[i - 1];
      let d = 9 + Math.random() * 20;
      if (".!?".includes(ch)) d += 200;
      else if (",;:".includes(ch)) d += 100;
      mimicRef.current = window.setTimeout(step, d);
    };
    mimicRef.current = window.setTimeout(step, 200);
  };

  /* WUPI writing a move for the player (its write_turn tool): typed into the box like a choice,
     for the player to read and send themselves. */
  const typeForWupi = useRef(mimic);
  typeForWupi.current = mimic;
  useEffect(() => {
    const onTurn = (e: Event) => {
      const text = (e as CustomEvent<unknown>).detail;
      if (typeof text === "string" && text.trim()) typeForWupi.current(text.trim());
    };
    window.addEventListener("wupi:turn", onTurn);
    return () => window.removeEventListener("wupi:turn", onTurn);
  }, []);

  /* The narrator writes into a new message, or into a new version of an existing one.
     job "epilogue" writes the epilogue after the player gives up. Returns the finished text
     with the message list it belongs to, so callers needn't wait for a render to see it. */
  const runNarrator = async (
    history: ChatMessage[],
    target: { id: string; fresh: boolean },
    opts: { job?: "reply" | "epilogue" | "opening"; rerollOf?: string; flags?: Partial<ChatMessage>; onFail?: () => void } = {},
  ): Promise<{ text: string; list: ChatMessage[] } | null> => {
    // Only one narrator run at a time. A second one started before the screen caught up (a
    // double click on New Life) cuts the first off, and the first must then count as cancelled,
    // never as finished: its few words once became an epilogue and a New Life of their own.
    abortRef.current?.abort();
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    running.current = true;
    // The turn sets the world up for whatever introduction it opens on (ai_narrate).
    cancelIntroSettle();
    stick.current = true;
    setFailure(null);
    setPending(target);
    let text = "";
    let created = !target.fresh;
    let worldPending = false;
    const ctx: NarratorContext = { ...ctxFor(history, opts.rerollOf), skipUpdate: skipUpdate.current };
    skipUpdate.current = undefined;
    // Up to three tries. A try that errors or writes nothing counts as a failure.
    for (let attempt = 1; attempt <= 3 && !ctrl.signal.aborted; attempt++) {
      text = "";
      setThinking(true);
      setStream(null);
      const gen =
        opts.job === "epilogue" ? epilogue(ctx, ctrl.signal) : opts.job === "opening" ? opening(ctx, ctrl.signal) : narrate(ctx, ctrl.signal, (f) => setFate(f));
      try {
        for await (const chunk of gen) {
          text = chunk === RESTART ? "" : text + chunk;
          if (!text) setThinking(true);
          if (text.trim()) {
            setThinking(false);
            setQueued(false);
            if (!created) {
              created = true;
              setChat((c) => ({ ...c, messages: [...c.messages, { id: target.id, role: "narrator", versions: [""], current: 0, ...opts.flags }] }));
            }
          }
          // The words first, so the message reads them the moment it starts streaming.
          streamed.set(text);
          setStream(target.id);
        }
      } catch (e) {
        text = "";
        // Retry invalid prose once. Never commit the incomplete version.
        if (String(e).includes("invalid narration") && attempt >= 2) break;
        // The tracker has already exhausted its retries. Keep the player's
        // message and offer a manual retry without another round of model calls.
        if (String(e).includes("world update pending")) {
          worldPending = true;
          break;
        }
        // The online storyteller already tried its ten times: asking again here would make it
        // thirty. The popup asks whether the local model takes over (ApiNotice).
        if (String(e).includes("didn't answer after")) break;
      }
      if (text.trim()) break;
      if (attempt < 3 && !ctrl.signal.aborted) await new Promise((r) => setTimeout(r, 400 * attempt));
    }
    if (abortRef.current === ctrl) running.current = false;
    setQueued(false);
    if (ctrl.signal.aborted) {
      // Cut off: whatever it wrote so far goes, and so does the message it opened.
      if (target.fresh && created) setChat((c) => ({ ...c, messages: c.messages.filter((m) => m.id !== target.id) }));
      return null;
    }
    if (prefs.replySound) chime();
    const final = smartQuotes(text.trim());
    setThinking(false);
    setStream(null);
    setPending(null);
    // Work out the finished list now, so the backend hears exactly what ends up on screen.
    const cur = latest.current.messages;
    let next = cur;
    const i = cur.findIndex((m) => m.id === target.id);
    if (i >= 0) {
      const m = cur[i];
      if (!final) {
        if (target.fresh) next = cur.filter((x) => x.id !== target.id);
      } else {
        next = cur.slice();
        next[i] = target.fresh ? withText(m, final) : { ...m, versions: [...m.versions, final], current: m.versions.length };
      }
    }
    setChat((c) => ({ ...c, messages: next }));
    if (!worldPending) resync(next);
    if (!final) {
      const retry = opts.onFail ?? (() => {});
      // The reply the backend couldn't read: the newest one it was sent (Ai::catch_up).
      const behind = worldPending ? ctx.history.filter((h) => h.role === "narrator").pop()?.id : undefined;
      const goOn = behind
        ? () => {
            act(`went on without the world update for ${behind}`);
            skipUpdate.current = behind;
            retry();
          }
        : undefined;
      setFailure({ title: worldPending ? "Couldn't Finish Updating the Previous Turn" : "The Narrator Couldn't Answer", retry, goOn });
    }
    return final ? { text: final, list: next } : null;
  };

  /* Quick Play. Until its card is written, the first message is the premise: the Designer writes
     the card (kind, name, description, a Scenario's goal) and its introduction from it, and the
     story goes on from that introduction like any card's. */
  const designing = quick && messages.every((m) => m.premise);
  const premiseText = messageText(messages.find((m) => m.premise) ?? { id: "", role: "player", versions: [""], current: 0 });
  /* The first turn often sets the scene itself, and building its place was most of the wait for the
     first reply. So it's built while the player types and reads their words over (ai_draft_ahead);
     the turn uses it only if they send those very words. */
  const unplayed = !busy && !designing && !ended && !legacy && systems.world && messages.every((m) => m.role !== "player" || m.premise);
  useEffect(() => {
    if (!unplayed) return;
    let timer = 0;
    let asked = 0;
    let length = draft.get().length;
    const settle = () => {
      window.clearTimeout(timer);
      const text = smartQuotes(draft.get().trim());
      const pasted = draft.get().length - length > 40;
      length = draft.get().length;
      if (!text) return;
      const wait = pasted ? PASTED_SETTLE_MS : Math.min(DRAFT_SETTLE_MS * 1.4 ** asked, DRAFT_SETTLE_MAX_MS);
      timer = window.setTimeout(() => {
        if (mimicRef.current !== null) return;
        asked += 1;
        draftAhead(ctxFor([...messages, { id: "draft", role: "player", versions: [text], current: 0 }]));
      }, wait);
    };
    const stop = draft.subscribe(settle);
    settle();
    return () => {
      stop();
      window.clearTimeout(timer);
    };
  }, [unplayed, messages, draft, ctxFor]);

  // The world is set up for the introduction once the new card has reached ctxFor.
  const designed = useRef(false);
  const cardDescription = card.description;
  useEffect(() => {
    if (!designed.current) return;
    designed.current = false;
    resync(latest.current.messages);
  }, [cardDescription, resync]);

  const designFrom = async (premise: string) => {
    if (running.current) return;
    act(`Quick Play: started a story from ${quote(premise, 400)}`);
    const was = latest.current.messages.find((m) => m.premise);
    const first: ChatMessage = { id: was?.id ?? crypto.randomUUID(), role: "player", versions: [premise], current: 0, premise: true };
    setChat((c) => ({ ...c, messages: [first] }));
    // Saved at once, so a screen closed meanwhile still has it to start from.
    saveChat({ ...latest.current, messages: [first] });
    setDraft("");
    stopMimic();
    clearTransient();
    running.current = true;
    const target = { id: crypto.randomUUID(), fresh: true };
    setFailure(null);
    setPending(target);
    setThinking(true);
    try {
      const d = await quickStart(premise, { name: player.name, description: player.description }, { pronouns, distance });
      const intro = smartQuotes(fillNames(d.introductions[0] ?? "", d.name, player.name).trim());
      if (!intro) throw new Error("no introduction came back");
      log("info", `[player] Quick Play wrote a ${d.kind} called "${d.name}"`);
      designed.current = true;
      saveCard({ ...card, ...fromDraft(d), introductions: d.introductions, quick: true });
      const next: ChatMessage[] = [first, { id: target.id, role: "narrator", versions: [intro], current: 0, intro: true }];
      setChat((c) => ({ ...c, messages: next }));
      saveChat({ ...latest.current, messages: next });
    } catch (e) {
      log("warn", `[designer] Quick Play couldn't start: ${String(e)}`);
      setFailure({ title: "Couldn't Start the Story", retry: () => void designFrom(premise) });
    } finally {
      running.current = false;
      setThinking(false);
      setPending(null);
      if (prefs.replySound) chime();
    }
  };

  /* Quick Play's introduction, written again: a new version, and one more for its card. */
  const rerollIntro = async () => {
    const m = latest.current.messages.find((x) => x.intro);
    if (!m || running.current) return;
    act(`rerolled Quick Play's introduction (${m.id}), now version ${m.versions.length + 1}`);
    running.current = true;
    clearTransient();
    setFailure(null);
    setPending({ id: m.id, fresh: false });
    setThinking(true);
    try {
      const text = await assistCard("introduction", draftOf(card), {
        player: { name: player.name, description: player.description },
        premise: premiseText,
        profile: { pronouns, distance },
      });
      const intro = smartQuotes(fillNames(text, card.name.trim(), player.name).trim());
      if (!intro) throw new Error("no introduction came back");
      const next = latest.current.messages.map((x) => (x.id === m.id ? { ...x, versions: [...x.versions, intro], current: x.versions.length } : x));
      setChat((c) => ({ ...c, messages: next }));
      saveCard({ ...card, introductions: [...card.introductions.filter((t) => t.trim()), text] });
      resync(next);
    } catch (e) {
      log("warn", `[designer] Quick Play's introduction couldn't be written again: ${String(e)}`);
      setFailure({ title: "Couldn't Write a New Opening", retry: () => void rerollIntro() });
    } finally {
      running.current = false;
      setThinking(false);
      setPending(null);
    }
  };

  /* Save as Card: the Designer turns the Quick Play story into a card of its own (what the story
     has established, written to be played fresh), and the story carries on under it. */
  const [journal, setJournal] = useState<{ tab: JournalTab; who?: number } | null>(null);
  /* The names of the people the player character knows open what they know about them. */
  const names = useNames(chatId, systems.world && !designing, fate, messages);
  const [person, setPerson] = useState<Picked | null>(null);
  const hush = busy || !!editing || !!sel;
  useEffect(() => {
    if (hush) setPerson(null);
  }, [hush]);
  const onName = (e: ReactMouseEvent) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>("[data-who]");
    if (!el || hush || !window.getSelection()?.isCollapsed) return;
    setPerson({ who: Number(el.dataset.who), name: el.textContent ?? "", at: el.getBoundingClientRect() });
  };
  const [keeping, setKeeping] = useState(false);
  /* The Chronicle's character library: people met here kept as Character cards, and Character
     cards brought into this story alone. */
  const invited = useRef(guests);
  useEffect(() => {
    if (invited.current === guests) return;
    invited.current = guests;
    // Everyone's cards are in the setup the storyteller reads first: read again now, not on the next turn.
    if (!running.current) actions.current.resync();
  }, [guests]);
  const library = useMemo<CharacterLibrary>(
    () => ({
      cast: memberCards.concat(card.kind === "character" ? card : []).map((c) => c.name.trim()),
      guests: (guests ?? []).flatMap((id) => cards.find((c) => c.id === id) ?? []),
      others: group ? cards.filter((c) => c.kind === "character" && c.cast !== "group" && c.id !== card.id && !memberCards.includes(c)) : [],
      kept: (who) => cards.some((c) => c.met === `${chatId}:${who}`),
      keep: async (who) => {
        const [name, description] = await personCard(chatId, who);
        saveCard({ ...blankCard("character"), name, description, met: `${chatId}:${who}` });
      },
      bring: (id, description) =>
        setChat((c) => ({ ...c, guests: [...(c.guests ?? []).filter((g) => g !== id), id], ...(description === undefined ? {} : { fitted: { ...c.fitted, [id]: description } }) })),
      leave: (id) =>
        setChat((c) => {
          const { [id]: _, ...fitted } = c.fitted ?? {};
          return { ...c, guests: c.guests?.filter((g) => g !== id), fitted: Object.keys(fitted).length ? fitted : undefined };
        }),
      fit: (c) => fitCharacter(c.name, c.description, [card, ...(setting ? [setting] : [])].map(draftOf)),
    }),
    [memberCards, card, setting, guests, cards, group, chatId, saveCard],
  );
  const [keptNote, setKeptNote] = useState(false);
  useEffect(() => {
    if (!keptNote) return;
    const t = window.setTimeout(() => setKeptNote(false), 3200);
    return () => window.clearTimeout(t);
  }, [keptNote]);
  const keepAsCard = async () => {
    if (busy || keeping || !quick) return;
    act("Quick Play: saved the story as a card");
    setKeeping(true);
    setFailure(null);
    try {
      const d = await storyToCard(ctxFor(latest.current.messages));
      const now = Date.now();
      const { quick: _quick, ...base } = card;
      const kept: Card = { ...base, ...fromDraft(d), id: crypto.randomUUID(), members: [], createdAt: now, updatedAt: now };
      saveCard(kept);
      // The story is the new card's now; the Quick Play card goes with nothing left using it (App).
      setChat((c) => ({ ...c, cardId: kept.id }));
      saveChat({ ...latest.current, cardId: kept.id });
      setKeptNote(true);
    } catch (e) {
      log("warn", `[designer] the story couldn't be saved as a card: ${String(e)}`);
      setFailure({ title: "Couldn't Save as a Card", retry: () => void keepAsCard() });
    } finally {
      setKeeping(false);
    }
  };

  const send = () => {
    if (busy || dead) return;
    if (designing) {
      const premise = smartQuotes(draft.get().trim());
      if (premise) void designFrom(premise);
      return;
    }
    // Sent while a picked choice is still typing itself in: the whole choice goes, not the part
    // typed so far (a half-typed "I'll take the deal. I" once went out on its own).
    const text = smartQuotes((mimicRef.current !== null && mimicFull.current ? mimicFull.current : draft.get()).trim());
    const flags = ended ? { afterword: true } : {};
    const chosen = picked >= 0 && choices.list[picked] !== undefined ? (smartQuotes(choices.list[picked].trim()) === text ? ", a choice sent as it was" : ", a choice edited first") : "";
    // Who they picked to answer, in order, minus anyone who has since left the scene.
    const order = ended ? [] : cue.filter((n) => castPeople.some((p) => sameName(p.name, n)));
    const cued = order.length ? { cue: order } : {};
    const to = order.length ? `, answered by ${order.join(", then ")}` : "";
    act(text ? `sent ${quote(text, 400)}${chosen}${to}${ended ? ", after the epilogue" : ""}` : order.length ? `passed the moment to ${order.join(", then ")}` : "sent with an empty box: the moment carries on");
    let history = messages;
    if (text || order.length) {
      // Nudges waiting for this message go with it, and stay with it through rerolls. So does
      // its cue: a reroll asks the same people again.
      const waiting = ended ? [] : (latest.current.nudges ?? []);
      const nudge = waiting.length ? { nudge: waiting.join("\n") } : {};
      history = [...messages, { id: crypto.randomUUID(), role: "player", versions: [text], current: 0, ...flags, ...nudge, ...cued }];
      setCue([]);
      setChat((c) => ({ ...c, messages: history, nudges: waiting.length ? undefined : c.nudges }));
      // Saved at once, not after the reply: if the screen reloads mid reply, the message is
      // still there to be answered when the story opens again.
      saveChat({ ...latest.current, messages: history, nudges: waiting.length ? undefined : latest.current.nudges });
      setDraft("");
    } else if (!last || last.role !== "player") {
      return;
    }
    stopMimic();
    setPicked(-1);
    clearTransient();
    // Sent while the engine is still reading the last reply: the turn waits for it (so nothing
    // that reply changed is lost), and the box stays locked until its own reply begins.
    if (syncs.current > 0) setQueued(true);
    void runNarrator(history, { id: crypto.randomUUID(), fresh: true }, { flags, onFail: () => actions.current.send() }).finally(() => setQueued(false));
  };

  /* The story's background (SceneMenu): saved at once, so the backdrop behind the story
     (App.tsx) changes with it even while a reply is still being written. */
  const setBackground = (background: string | null | undefined) => {
    act(background === undefined ? "set the background back to the card's" : background ? "changed the background" : "removed the background");
    setChat((c) => ({ ...c, background }));
    saveChat({ ...latest.current, background });
  };

  /* A nudge waits for the next message. It's read at once, so the turn finds it ready, and one
     the player asked to last ("from now on") moves to the kept ones, sent every turn. */
  const addNudge = (raw: string) => {
    const text = smartQuotes(raw.trim());
    if (!text) return;
    act(`nudged ${quote(text, 400)}`);
    withdrawn.current.delete(text);
    setChat((c) => ({ ...c, nudges: [...(c.nudges ?? []).filter((t) => t !== text), text] }));
    void readNudge(ctxFor(latest.current.messages), text)
      .then((r) => {
        // Taken back while it was being read: it stays gone.
        if (!r?.keep || withdrawn.current.has(text)) return;
        act(`that nudge is kept from now on: ${quote(text)}`);
        setChat((c) => {
          const nudges = (c.nudges ?? []).filter((t) => t !== text);
          const kept = [...(c.kept ?? []).filter((t) => t !== text), text].slice(-MAX_KEPT_NUDGES);
          return { ...c, nudges: nudges.length ? nudges : undefined, kept };
        });
      })
      // Not read now: the turn reads it when it goes out.
      .catch((e) => log("warn", `[player] the nudge wasn't read yet, the turn will read it: ${String(e)}`));
  };
  const dropNudge = (i: number) => {
    const text = latest.current.nudges?.[i];
    act(`removed a waiting nudge: ${quote(text ?? "")}`);
    if (text) withdrawn.current.add(text);
    setChat((c) => {
      const nudges = (c.nudges ?? []).filter((_, j) => j !== i);
      return { ...c, nudges: nudges.length ? nudges : undefined };
    });
  };
  const dropKept = (i: number) => {
    const text = latest.current.kept?.[i];
    act(`cleared a kept nudge: ${quote(text ?? "")}`);
    if (text) withdrawn.current.add(text);
    setChat((c) => {
      const kept = (c.kept ?? []).filter((_, j) => j !== i);
      return { ...c, kept: kept.length ? kept : undefined };
    });
  };

  const reroll = () => {
    if (busy || !last || last.role !== "narrator") return;
    // Quick Play's introduction is the Designer's, not one of a card's ready-made ones.
    if (last.intro && quick) return void rerollIntro();
    if (last.intro) return;
    act(`rerolled the newest reply (${last.id}), now version ${last.versions.length + 1}`);
    const history = messages.slice(0, -1);
    // Stream separately. Leave the selected version intact until a valid reply arrives.
    stopMimic();
    setPicked(-1);
    clearTransient();
    const job = last.epilogue ? "epilogue" : last.opening ? "opening" : "reply";
    void runNarrator(history, { id: last.id, fresh: false }, { job, rerollOf: last.id, onFail: () => actions.current.reroll() });
  };

  /* Cycling versions of the newest message swaps the world to that version's state too. Flipping
     through a card's introductions before the first turn syncs the story again for the one on
     screen (the narrator's cache and memory; the world itself is only built once the player
     answers one, ai_prewarm), so it waits until the player stops on one. */
  const setVersion = (id: string, j: number) => {
    if (busy) return;
    act(`showed version ${j + 1} of ${messages.find((m) => m.id === id)?.versions.length ?? "?"} of message ${id}`);
    const next = messages.map((m) => (m.id === id ? { ...m, current: j } : m));
    setChat((c) => ({ ...c, messages: next }));
    clearTransient();
    if (next[next.length - 1]?.id !== id) return;
    cancelIntroSettle();
    // Quick Play's premise isn't part of the story: the introduction still opens it.
    const story = next.filter((m) => !m.premise);
    if (story.length === 1 && story[0].intro) {
      introSettle.current = window.setTimeout(() => {
        introSettle.current = null;
        if (!running.current) resync(latest.current.messages);
      }, INTRO_SETTLE_MS);
    } else {
      resync(next);
    }
  };

  /* Try Again: rewind to just before the latest major moment (entering the boss chamber, the
     fight starting), with that move back in the message box to change. */
  const tryAgain = () => {
    if (busy || !fate) return;
    let i = -1;
    for (const id of [fate.checkpoint, fate.deathTurn]) {
      if (!id) continue;
      i = messages.findIndex((m) => m.id === id);
      if (i >= 0) break;
    }
    if (i < 0) i = lastIndexWhere(messages, (m) => m.role === "player");
    while (i > 0 && messages[i].role !== "player") i--;
    if (i < 0 || messages[i].intro || messages[i].premise || messages[i].role !== "player") return;
    const text = messageText(messages[i]);
    act(`Try Again: rewound to before ${messages[i].id}, ${quote(text)} back in the box`);
    setFate(null);
    cutFrom(i);
    // The move goes back in the box to change, after the cut has rendered, with the box ready.
    setDraft(text);
    window.setTimeout(() => {
      if (!draft.get()) setDraft(text);
      inputRef.current?.focus();
    }, 0);
  };

  /* Give Up: the narrator writes what happens after the player's death. */
  const giveUp = () => {
    if (busy || running.current) return;
    act("Give Up: the epilogue is written");
    stopMimic();
    clearTransient();
    void runNarrator(messages, { id: crypto.randomUUID(), fresh: true }, { job: "epilogue", flags: { epilogue: true }, onFail: giveUp });
  };

  const keepPlaying = () => {
    if (!ending) return;
    const name = ending.name;
    act(`kept playing past the ending "${name}"`);
    setChat((c) => ({ ...c, endingSeen: name }));
  };
  const closeStory = () => {
    if (busy || running.current) return;
    act(`closed the story at its ending${ending ? ` "${ending.name}"` : ""}: the finale is written`);
    stopMimic();
    clearTransient();
    void runNarrator(messages, { id: crypto.randomUUID(), fresh: true }, { job: "epilogue", flags: { epilogue: true, finale: true }, onFail: closeStory });
  };

  /* New Life: the epilogue is written (covering however much time the story calls for), then
     a new character starts in the same world that much later, as a new save. */
  const newLifeName = (p: PlayerCard | null) => p?.name.trim() || prefs.callName.trim() || "Traveler";
  const startNewLife = async (p: PlayerCard | null) => {
    if (busy || running.current) return;
    act(`New Life as ${newLifeName(p)}`);
    setLifeMenu(false);
    stopMimic();
    clearTransient();
    const written = await runNarrator(messages, { id: crypto.randomUUID(), fresh: true }, { job: "epilogue", flags: { epilogue: true }, onFail: () => void startNewLife(p) });
    if (written) await continueNewLife(p, written.text, written.list);
  };
  const continueNewLife = async (p: PlayerCard | null, epilogueText: string, list?: ChatMessage[]) => {
    setStarting(true);
    setFailure(null);
    const newId = crypto.randomUUID();
    try {
      // The list comes straight from the finished epilogue: the state behind `latest` hasn't
      // rendered yet, and the retry below runs after it has.
      const { elapsed } = await withRetries(() => newLife(ctxFor(list ?? latest.current.messages), newId, newLifeName(p)));
      const now = Date.now();
      saveChat({
        id: newId,
        cardId: card.id,
        playerId: p?.id ?? null,
        setting: chat.setting,
        guests,
        fitted,
        messages: [],
        legacy: { fromChat: chatId, previousName: player.name, epilogue: epilogueText, elapsed },
        createdAt: now,
        updatedAt: now,
      });
      onPlay?.(newId);
    } catch {
      setFailure({ title: "Couldn't Start a New Life", retry: () => void continueNewLife(p, epilogueText) });
    } finally {
      setStarting(false);
    }
  };
  const openNewLife = () => {
    if (busy) return;
    if (players.length) setLifeMenu((o) => !o);
    else void startNewLife(null);
  };

  /* The opening of a New Life story. */
  const startOpening = () => {
    if (busy) return;
    void runNarrator([], { id: crypto.randomUUID(), fresh: true }, { job: "opening", flags: { opening: true }, onFail: () => actions.current.opening() });
  };

  const stepVersion = (m: ChatMessage, d: number) => setVersion(m.id, (m.current + d + m.versions.length) % m.versions.length);

  const startEdit = (m: ChatMessage) => {
    if (busy) return;
    clearTransient();
    setEditing({ id: m.id, draft: messageText(m) });
  };
  const saveEdit = () => {
    if (!editing) return;
    const text = smartQuotes(editing.draft.trim());
    const i = messages.findIndex((m) => m.id === editing.id);
    const before = messages[i];
    if (!text || !before || text === messageText(before)) {
      setEditing(null);
      return;
    }
    // Quick Play's premise, changed before the story got past its introduction: the card and
    // the introduction are written again from the new words. Once the story is going, the
    // premise is only words on the screen.
    if (before.premise) {
      setEditing(null);
      if (quick && messages.every((m) => m.premise || m.intro)) void designFrom(text);
      else keepWording(before.id, text);
      return;
    }
    // A move of the player's the story already answered: the story after it was written from
    // what those words did. New words that may do something else ask first: keep what happened
    // and change only the words, or replay from here. A typo fix just keeps it.
    const answered = before.role === "player" && !before.afterword && !before.intro && i < messages.length - 1;
    if (answered && !smallEdit(messageText(before), text)) {
      setEditAsk({ i, text });
      return;
    }
    keepWording(before.id, text);
  };
  /* The words change and what happened stays: the turn keeps the outcome it was resolved with. */
  const keepWording = (id: string, text: string) => {
    const was = messages.find((m) => m.id === id);
    act(`edited message ${id} (${was?.role ?? "?"}), keeping what happened: ${quote(was ? messageText(was) : "")} became ${quote(text)}`);
    const next = messages.map((m) => (m.id === id ? withText(m, text) : m));
    setChat((c) => ({ ...c, messages: next }));
    // The story changed without the narrator writing, so the backend hears about it now:
    // it rereads the story from the edit on while the player carries on (left for the next
    // Send, that reread was a silent wait of many seconds after editing an old message),
    // tracks the newest narrator message again as its own version, and starts the world
    // over when it was the introduction that changed before the first turn. A reworded newest
    // reply keeps what its old wording did in the world, with nothing tracked again.
    const newest = next[next.length - 1];
    resync(next, false, newest?.id === id && newest.role === "narrator" && !newest.intro ? id : undefined);
    setEditing(null);
    setEditAsk(null);
    setReplayHot(false);
  };
  /* Replay from the edited move: everything after it goes (the world undoes it), the edited move
     is resolved again from its new words with fresh dice, and the narrator answers it. */
  const replayFrom = (i: number, text: string) => {
    if (busy || running.current) return;
    const m = messages[i];
    if (!m) return;
    act(`Replay From Here on ${m.id}: ${messages.length - i - 1} later message(s) removed, ${quote(messageText(m))} became ${quote(text)}`);
    // A replay starts a new journal entry even when the player returns to an earlier wording.
    const next = [...messages.slice(0, i), { ...withText(m, text), id: crypto.randomUUID() }];
    setChat((c) => ({ ...c, messages: next }));
    saveChat({ ...latest.current, messages: next });
    setEditAsk(null);
    setReplayHot(false);
    setFate(null);
    stopMimic();
    setPicked(-1);
    clearTransient();
    void runNarrator(next, { id: crypto.randomUUID(), fresh: true }, { flags: m.afterword ? { afterword: true } : {}, onFail: () => actions.current.send() });
  };
  /* Branch: the same story as a new save, from this message on, and this one stays as it is. Made
     at one of the player's own moves it picks up right before it, with the move (or `words`, just
     edited in its place) back in the box to change. */
  const branchFrom = async (id: string, words?: string) => {
    const now = latest.current;
    const i = now.messages.findIndex((m) => m.id === id);
    const cut = branchCut(now.messages, i);
    if (cut === null || busy || running.current) return;
    act(`branched the story at ${id}, keeping ${cut} of ${now.messages.length} message(s)`);
    setBranchAsk(null);
    setEditAsk(null);
    stopMimic();
    clearTransient();
    setFailure(null);
    setStarting(true);
    const newId = crypto.randomUUID();
    try {
      const at = await branchStory(chatId, newId, now.messages.slice(0, cut).map((m) => m.id));
      saveChat(branchedAt(now, newId, cut, at?.time, now.messages[i].role === "player" ? now.messages[i] : undefined, words));
      if (open.current) onPlay?.(newId);
    } catch (e) {
      log("warn", `[player] the story couldn't be branched: ${String(e)}`);
      setFailure({ title: "Couldn't Branch the Story", retry: () => void branchFrom(id, words) });
    } finally {
      setStarting(false);
    }
  };

  /* Messages the open question would remove (below a delete, or below a replay being pointed at)
     or leave out of a branch. */
  const doomed = (i: number) =>
    (trashAsk !== null && i >= trashAsk) || (editAsk !== null && replayHot && i > editAsk.i) || (branchAsk !== null && i >= (branchCut(messages, branchAsk) ?? 0));
  const onEditKey = (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (composing(e)) return;
    if (e.key === "Escape") {
      e.preventDefault();
      setEditing(null);
    } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      saveEdit();
    }
  };

  /* Deleting the newest message takes a second click. Anything older asks first, then takes everything below too. */
  const cutFrom = (i: number) => {
    stopMimic();
    act(`deleted ${messages.length - i} message(s) from ${messages[i]?.id ?? "?"} on`);
    const next = messages.slice(0, i);
    setChat((c) => ({ ...c, messages: next }));
    resync(next);
    setTrashAsk(null);
    setPicked(-1);
    clearTransient();
  };
  const trash = (i: number, id: string) => {
    if (busy) return;
    if (i === messages.length - 1) {
      if (armed === id) return cutFrom(i);
      setArmed(id);
      window.setTimeout(() => setArmed((a) => (a === id ? null : a)), 2600);
      return;
    }
    clearTransient();
    setTrashAsk(i);
  };

  /* Highlight to rewrite, on the narrator's newest message. */
  const onSelect = (e: ReactMouseEvent<HTMLDivElement>, m: ChatMessage) => {
    const box = e.currentTarget;
    const s = window.getSelection();
    if (!s || s.rangeCount === 0 || s.isCollapsed) {
      if (sel && !sel.busy) setSel(null);
      return;
    }
    const r = s.getRangeAt(0);
    let a: number | null = null;
    let b = 0;
    for (const sp of Array.from(box.querySelectorAll<HTMLElement>("[data-o]"))) {
      if (!r.intersectsNode(sp)) continue;
      const o = Number(sp.dataset.o);
      const startHere = sp.contains(r.startContainer) && r.startContainer.nodeType === Node.TEXT_NODE ? o + r.startOffset : o;
      const endHere = sp.contains(r.endContainer) && r.endContainer.nodeType === Node.TEXT_NODE ? o + r.endOffset : o + (sp.textContent?.length ?? 0);
      if (a === null) a = startHere;
      b = endHere;
    }
    if (a === null || b <= a) return setSel(null);
    const [start, end] = snapToWords(messageText(m), a, b);
    if (end <= start) return setSel(null);
    s.removeAllRanges();
    setFresh(null);
    setSel({ id: m.id, start, end, x: 0, y: 0, note: "", busy: false, placed: false });
  };
  const onThreadDown = (e: ReactMouseEvent) => {
    if (!sel || sel.busy) return;
    const t = e.target as HTMLElement;
    if (t.closest(".chat-rw") || t.closest(".chat-selectable")) return;
    setSel(null);
  };
  const rewrite = async () => {
    if (!sel || sel.busy) return;
    const s = sel;
    const idx = messages.findIndex((x) => x.id === s.id);
    if (idx < 0) return setSel(null);
    setSel({ ...s, busy: true });
    const full = messageText(messages[idx]);
    const selected = full.slice(s.start, s.end);
    act(`highlighted ${quote(selected)} in ${s.id} to rewrite${s.note.trim() ? `, asking ${quote(s.note)}` : ""}`);
    let rep = selected;
    try {
      rep = smartQuotes(
        (await withRetries(() =>
          rewritePassage(ctxFor(messages.slice(0, idx)), { before: full.slice(0, s.start), selected, after: full.slice(s.end) }, s.note.trim()),
        )) || selected,
      );
    } catch {
      // Keep the highlight so the retry button can run it again.
      setSel({ ...s, busy: false });
      setFailure({ title: "Couldn't Rewrite That", retry: () => actions.current.rewrite() });
      return;
    }
    // The message moved on while the Author worked (another version, an edit): the rewrite was
    // of words that aren't there anymore, so it's dropped rather than pasted over them.
    const now = latest.current.messages.find((x) => x.id === s.id);
    if (!now || messageText(now) !== full) return setSel(null);
    log("info", `[player] the rewrite came back: ${quote(rep, 400)}`);
    const out = full.slice(0, s.start) + rep + full.slice(s.end);
    const next = latest.current.messages.map((x) => (x.id === s.id ? withText(x, out) : x));
    setChat((c) => ({ ...c, messages: next }));
    // A rewritten passage is a new version of the message: the backend rereads and tracks it.
    if (rep !== selected) resync(next);
    setSel(null);
    const mark = { id: s.id, start: s.start, end: s.start + rep.length };
    setFresh(mark);
    window.setTimeout(() => setFresh((f) => (f === mark ? null : f)), 2500);
  };

  /* Choices drawer: opened and closed per story, and remembered with it. */
  const setDrawer = (open: boolean) => {
    if (open === !!latest.current.choicesOpen) return;
    act(`${open ? "opened" : "closed"} the choices drawer`);
    if (!open) {
      stopMimic();
      setPicked(-1);
    }
    setChat((c) => ({ ...c, choicesOpen: open }));
    follow(600);
  };
  const toggleDrawer = () => setDrawer(!drawerOpen);
  /* WUPI switching Suggest Choices for the open story (its change_settings tool). */
  const drawerForWupi = useRef(setDrawer);
  drawerForWupi.current = setDrawer;
  useEffect(() => {
    const onChoices = (e: Event) => {
      const open = (e as CustomEvent<unknown>).detail;
      if (typeof open === "boolean") drawerForWupi.current(open);
    };
    window.addEventListener("wupi:choices", onChoices);
    return () => window.removeEventListener("wupi:choices", onChoices);
  }, []);
  const pick = (i: number) => {
    if (busy || choices.status !== "ready") return;
    act(`picked choice ${i + 1} of ${choices.list.length}: ${quote(choices.list[i] ?? "")}`);
    setPicked(i);
    mimic(choices.list[i]);
  };
  /* The choices by keyboard: Up from an empty box, Up and Down between them, Enter or its number
     to pick one, and Escape, or Down past the last, back to the box. */
  const optsRef = useRef<HTMLDivElement>(null);
  const opts = () => [...(optsRef.current?.querySelectorAll<HTMLElement>(".chat-opt") ?? [])];
  const onOptKey = (e: ReactKeyboardEvent, i: number) => {
    const n = Number(e.key);
    if (e.key === "ArrowUp") opts()[Math.max(0, i - 1)]?.focus();
    else if (e.key === "ArrowDown") (opts()[i + 1] ?? inputRef.current)?.focus();
    else if (e.key === "Escape") inputRef.current?.focus();
    else if (n >= 1 && n <= choices.list.length && !e.ctrlKey && !e.altKey && !e.metaKey) pick(n - 1);
    else return;
    e.preventDefault();
  };

  actions.current = {
    resync: () => resync(latest.current.messages),
    send: () => {
      const l = latest.current.messages[latest.current.messages.length - 1];
      if (l?.role === "player") void runNarrator(latest.current.messages, { id: crypto.randomUUID(), fresh: true }, { flags: l.afterword ? { afterword: true } : {}, onFail: () => actions.current.send() });
    },
    reroll,
    rewrite: () => void rewrite(),
    newLife: () => {},
    opening: startOpening,
    design: (premise: string) => void designFrom(premise),
  };

  const lastIsNarrator = last?.role === "narrator";
  const showShimmer = busy || choices.status === "loading";
  const showChoices = !showShimmer && lastIsNarrator && choices.status === "ready" && choices.key === lastKey;
  // The narrator as prose, the player in bubbles (the Bubbles style for both is retired).
  const mode = "is-story";

  const tools = (m: ChatMessage, i: number) => {
    if (editing?.id === m.id) {
      return (
        <>
          <ToolButton label="Save" className="is-save" onClick={saveEdit}>
            <Save />
          </ToolButton>
          <ToolButton label="Cancel" onClick={() => setEditing(null)}>
            <X strokeWidth={2.4} />
          </ToolButton>
        </>
      );
    }
    if (busy) return null;
    return (
      <>
        {m.role === "narrator" && i === messages.length - 1 && (!m.intro || quick) && (
          <ToolButton label="Reroll" onClick={reroll}>
            <RefreshCw />
          </ToolButton>
        )}
        {!(m.role === "player" && m.cue?.length && !messageText(m).trim()) && (
          <ToolButton label="Edit" onClick={() => startEdit(m)}>
            <Pencil />
          </ToolButton>
        )}
        {onPlay && branchCut(messages, i) !== null && (
          <ToolButton label="Branch" onClick={() => setBranchAsk(i)}>
            <GitBranch />
          </ToolButton>
        )}
        {!m.intro && (
          <ToolButton label="Delete" className={cn("chat-trash", armed === m.id && "is-armed")} onClick={() => trash(i, m.id)}>
            <Trash2 />
          </ToolButton>
        )}
      </>
    );
  };

  const editBox = (extra?: string) =>
    editing && (
      <>
        <textarea
          ref={editRef}
          className={cn("chat-edit", extra)}
          aria-label="Edit Message"
          autoFocus
          value={editing.draft}
          onFocus={(e) => e.currentTarget.setSelectionRange(e.currentTarget.value.length, e.currentTarget.value.length)}
          onChange={(e) => setEditing({ ...editing, draft: e.target.value })}
          onKeyDown={onEditKey}
        />
        <SpellLayer target={editRef} value={editing.draft} />
      </>
    );

  // Attach only a cued scene to the setting. Ordinary character replies
  // and the named parts of group turns keep their own portraits.
  const sceneCast = useMemo<Cast | null>(
    () => (setting && speaking ? { ...speaking, card: setting, names: [...speaking.names, setting.name] } : speaking),
    [setting, speaking],
  );
  const pendingScene = last?.role === "player" && last.cue?.[0] === NARRATION_CUE ? setting : null;
  const writingName = pendingScene ? pendingScene.name.trim() || "Untitled" : narratorName;
  const renderNarrator = (m: ChatMessage, i: number) => {
    const previous = messages[i - 1];
    const cued = previous?.role === "player" ? previous.cue : undefined;
    const replyCard = setting && cued?.includes(NARRATION_CUE) ? setting : card;
    const replyIcon = KIND_BY_ID[replyCard.kind].icon;
    const replyCast = replyCard === card ? speaking : sceneCast;
    const isEditing = editing?.id === m.id;
    const newest = i === lastNarrator;
    const selectable = newest && !busy && !editing;
    const waiting = thinking && pending?.id === m.id && !pending.fresh;
    const streaming = stream === m.id;
    const marks: Mark[] = [];
    if (sel?.id === m.id) marks.push({ start: sel.start, end: sel.end, className: sel.busy ? "chat-sel is-busy" : "chat-sel" });
    if (fresh?.id === m.id) marks.push({ start: fresh.start, end: fresh.end, className: "chat-fresh" });

    return (
      <article
        key={m.id}
        id={`turn-${m.id}`}
        className={cn("chat-msg chat-ai", mode, settled.current.has(m.id) && "is-settled", doomed(i) && "is-doomed", isEditing && "is-editing")}
      >
        {replyCast ? (
          streaming ? (
            <StreamedGroupFace store={streamed} cast={replyCast} icon={replyIcon} tools={tools(m, i)} />
          ) : (
            <GroupFace text={messageText(m)} cast={replyCast} icon={replyIcon} tools={tools(m, i)} />
          )
        ) : (
          <Portrait image={replyCard.image} icon={replyIcon} className="is-narrator" />
        )}
        <div className="chat-body">
          {!replyCast && (
            <div className="chat-head">
              <div className="chat-name">{replyCard.name.trim() || "Untitled"}</div>
              <div className="chat-tools">{tools(m, i)}</div>
            </div>
          )}
          {waiting ? (
            <Dots />
          ) : isEditing ? (
            editBox()
          ) : (
            <div className="chat-textwrap" ref={newest ? wrapRef : undefined}>
              <div className={cn("chat-text", selectable && "chat-selectable")} onMouseUp={selectable ? (e) => onSelect(e, m) : undefined}>
                {streaming ? (
                  replyCast ? (
                    <StreamedGroupParagraphs store={streamed} cast={replyCast} icon={replyIcon} marks={marks} onGrow={keepInView} />
                  ) : (
                    <StreamedParagraphs store={streamed} marks={marks} onGrow={keepInView} />
                  )
                ) : replyCast ? (
                  <GroupParagraphs text={messageText(m)} cast={replyCast} icon={replyIcon} marks={marks} />
                ) : (
                  <Paragraphs text={messageText(m)} speech="chat-speech" marks={marks} />
                )}
              </div>
              {sel?.id === m.id && sel.placed && (
                <div className="chat-rw" style={{ left: Math.round(sel.x), top: Math.round(sel.y) }}>
                  <input
                    className="chat-rw-input"
                    type="text"
                    autoFocus
                    placeholder="Add Instructions (Optional)"
                    aria-label="Rewrite Instructions"
                    value={sel.note}
                    disabled={sel.busy}
                    onChange={(e) => setSel({ ...sel, note: e.target.value })}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void rewrite();
                      } else if (e.key === "Escape") {
                        e.preventDefault();
                        setSel(null);
                      }
                    }}
                  />
                  <button type="button" className="chat-rw-go" aria-label="Rewrite" disabled={sel.busy} onClick={() => void rewrite()}>
                    <WandSparkles strokeWidth={2.1} />
                  </button>
                </div>
              )}
            </div>
          )}
          {m.versions.length > 1 && !isEditing && (
            <div className="chat-cycle">
              <button type="button" className="chat-cy" aria-label="Previous Version" disabled={busy} onClick={() => stepVersion(m, -1)}>
                <ChevronLeft strokeWidth={2.6} />
              </button>
              {m.versions.map((_, j) => (
                <button
                  key={j}
                  type="button"
                  className={cn("chat-dot", j === m.current && "is-on")}
                  aria-label={`Version ${j + 1}`}
                  aria-current={j === m.current}
                  disabled={busy}
                  onClick={() => setVersion(m.id, j)}
                />
              ))}
              <button type="button" className="chat-cy" aria-label="Next Version" disabled={busy} onClick={() => stepVersion(m, 1)}>
                <ChevronRight strokeWidth={2.6} />
              </button>
            </div>
          )}
        </div>
      </article>
    );
  };

  const renderPlayer = (m: ChatMessage, i: number) => {
    const isEditing = editing?.id === m.id;
    // The moment passed to who they picked, with no words: only who, small, on the player's side.
    if (m.cue?.length && !messageText(m).trim() && !isEditing) {
      return (
        <article key={m.id} id={`turn-${m.id}`} className={cn("chat-msg chat-player chat-passed", mode, settled.current.has(m.id) && "is-settled", doomed(i) && "is-doomed")}>
          <div className="chat-tools">{tools(m, i)}</div>
          <CueLine cue={m.cue} people={castFaces} />
        </article>
      );
    }
    return (
      <article
        key={m.id}
        id={`turn-${m.id}`}
        className={cn("chat-msg chat-player", mode, m.premise && "is-premise", settled.current.has(m.id) && "is-settled", doomed(i) && "is-doomed", isEditing && "is-editing")}
      >
        <div className="chat-tools">{tools(m, i)}</div>
        {isEditing ? (
          editBox("is-player")
        ) : (
          <div className="chat-pb chat-text">
            <Paragraphs text={messageText(m)} speech="chat-speech-p" />
            {!!m.cue?.length && <CueLine cue={m.cue} people={castFaces} className="is-under" />}
          </div>
        )}
        <div className="chat-pav" aria-hidden>
          {player.image ? <img src={player.image} alt="" draggable={false} /> : (player.name.trim()[0] ?? "?").toUpperCase()}
        </div>
      </article>
    );
  };

  return (
    <div className="chat-root" style={{ "--c": kind.color, "--chat-scale": TEXT_SCALE[prefs.textSize] ?? 1 } as CSSProperties}>
      {journal && <Journal key={chatId} chatId={chatId} busy={busy} start={journal.tab} person={journal.who} library={library} onClose={() => setJournal(null)} />}
      {person && names && (
        <PersonCard
          key={person.who}
          chatId={chatId}
          picked={person}
          names={names}
          messages={messages}
          image={(name) => castCards.find((c) => sameName(c.name, name))?.image ?? null}
          onChronicle={(who) => {
            setPerson(null);
            setJournal({ tab: "People", who });
          }}
          onClose={() => setPerson(null)}
        />
      )}
      <SceneMenu value={chat.background} cardImage={card.background ?? setting?.background ?? null} color={kind.color} onChange={setBackground} />
      {/* Quick Play, once its card is written: keep the story as a card of its own. */}
      {quick && !designing && (
        <div className="chat-scene chat-keep" style={{ "--c": kind.color } as CSSProperties}>
          <button type="button" aria-label="Save as Card" data-open={keeping} className="chat-scene-btn" disabled={busy || keeping} onClick={() => void keepAsCard()}>
            {keeping ? <LoaderCircle className="animate-spin" strokeWidth={2} /> : <Save strokeWidth={1.9} />}
          </button>
        </div>
      )}
      {keptNote && (
        <aside className="chat-kept glass-strong" role="status">
          <Save strokeWidth={2.2} aria-hidden />
          Saved to Cards
        </aside>
      )}
      <div
        ref={listRef}
        className="chat-scroll"
        onMouseDown={onThreadDown}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
        }}
      >
        <div className="chat-thread">
          <NamesContext value={names}>
            <div className={cn("contents", !hush && "has-names")} onClick={onName}>
              {messages.map((m, i) => (m.role === "narrator" ? renderNarrator(m, i) : renderPlayer(m, i)))}
            </div>
          </NamesContext>
          {previously && !busy && !dead && (
            <aside className="chat-recap" aria-label="Previously">
              <div className="chat-recap-head">
                <History strokeWidth={2.4} aria-hidden />
                Previously
              </div>
              <p className="chat-recap-text">{previously.text}</p>
              <button type="button" className="chat-db" aria-label="Dismiss" onClick={() => setPreviously(null)}>
                <X strokeWidth={2.4} />
              </button>
            </aside>
          )}
          {dead && !busy && (
            <div className="chat-fate" role="group" aria-label="You Have Fallen">
              <Skull className="chat-fate-icon" strokeWidth={2} aria-hidden />
              <div className="chat-fate-title">You Have Fallen</div>
              <div className="chat-fate-row">
                <div className="relative">
                  <button type="button" className="chat-fate-btn is-life" aria-expanded={players.length ? lifeMenu : undefined} onClick={openNewLife}>
                    <Sprout strokeWidth={2.4} />
                    New Life
                  </button>
                  {players.length > 0 && (
                    <div className="chat-life-menu">
                      <PopMenu open={lifeMenu} origin="left" className="relative w-full">
                        <MenuItem icon={CircleUser} label={prefs.callName.trim() || "Traveler"} color="var(--primary)" onClick={() => void startNewLife(null)} />
                        {players.map((p) => (
                          <MenuItem key={p.id} icon={PLAYER_META.icon} label={playerLabel(p)} color={PLAYER_META.color} onClick={() => void startNewLife(p)} />
                        ))}
                      </PopMenu>
                    </div>
                  )}
                </div>
                <button type="button" className="chat-fate-btn is-again" onClick={tryAgain}>
                  <RotateCcw strokeWidth={2.4} />
                  Try Again
                </button>
                <button type="button" className="chat-fate-btn is-end" onClick={giveUp}>
                  <Flag strokeWidth={2.4} />
                  Give Up
                </button>
              </div>
            </div>
          )}
          {ending && !busy && (
            <div className={cn("chat-fate", ending.kind === "bad" || ending.kind === "failure" ? "is-lost" : "is-ending")} role="group" aria-label={ending.name}>
              {ending.kind === "bad" || ending.kind === "failure" ? (
                <Skull className="chat-fate-icon" strokeWidth={2} aria-hidden />
              ) : ending.kind === "secret" ? (
                <Sparkles className="chat-fate-icon" strokeWidth={2} aria-hidden />
              ) : (
                <Crown className="chat-fate-icon" strokeWidth={2} aria-hidden />
              )}
              <div className="chat-fate-title">{ending.name}</div>
              <div className="chat-fate-row">
                <button type="button" className="chat-fate-btn is-again" onClick={keepPlaying}>
                  <Play strokeWidth={2.4} />
                  Keep Playing
                </button>
                <button type="button" className="chat-fate-btn is-life" onClick={closeStory}>
                  <Feather strokeWidth={2.4} />
                  Epilogue
                </button>
              </div>
            </div>
          )}
          {warning && !busy && (
            <div className="chat-fate is-error" role="alert">
              <TriangleAlert className="chat-fate-icon" strokeWidth={2} aria-hidden />
              <div className="chat-fate-title">{warning}</div>
              <div className="chat-dialog-row">
                <button type="button" className="chat-db" aria-label="Dismiss" onClick={() => setWarning(null)}>
                  <X strokeWidth={2.4} />
                </button>
              </div>
            </div>
          )}
          {failure && !busy && (
            <div className="chat-fate is-error" role="alert">
              <TriangleAlert className="chat-fate-icon" strokeWidth={2} aria-hidden />
              <div className="chat-fate-title">{failure.title}</div>
              <div className="chat-dialog-row">
                <button
                  type="button"
                  className="chat-db"
                  aria-label="Retry"
                  onClick={() => {
                    const f = failure;
                    setFailure(null);
                    f.retry();
                  }}
                >
                  <RefreshCw />
                </button>
                {failure.goOn && (
                  <button
                    type="button"
                    className="chat-fate-btn is-again"
                    onClick={() => {
                      const f = failure;
                      setFailure(null);
                      f.goOn?.();
                    }}
                  >
                    <Play strokeWidth={2.4} />
                    Continue Anyway
                  </button>
                )}
                <button type="button" className="chat-db" aria-label="Dismiss" onClick={() => setFailure(null)}>
                  <X strokeWidth={2.4} />
                </button>
              </div>
            </div>
          )}
          {thinking && pending?.fresh && (
            <article className={cn("chat-msg chat-ai", mode)} aria-label={`${writingName} Is Writing`}>
              <Portrait image={(pendingScene ?? card).image} icon={KIND_BY_ID[(pendingScene ?? card).kind].icon} className="is-narrator" />
              <div className="chat-body">
                <div className="chat-head">
                  <div className="chat-name">{writingName}</div>
                </div>
                <Dots />
              </div>
            </article>
          )}
        </div>
      </div>

      {notice && (
        <aside
          className="chat-notice glass-strong"
          aria-label="Changes"
          role="status"
          onMouseEnter={() => setNoticeHeld(true)}
          onMouseLeave={() => setNoticeHeld(false)}
        >
          <ul className="chat-notice-list">
            {notice.lines.map((l, i) => (
              <li key={i} className={notice.state === "undone" ? "is-undone" : undefined}>
                {l}
              </li>
            ))}
          </ul>
          <div className="chat-notice-row">
            {notice.state === "undone" ? (
              <span className="chat-notice-note">Undone</span>
            ) : notice.state === "late" ? (
              <span className="chat-notice-note">Too Late to Undo</span>
            ) : (
              <button type="button" className="chat-db" aria-label="Undo Changes" disabled={notice.state !== "shown" || busy || syncing} onClick={() => void undoChanges()}>
                <Undo2 />
              </button>
            )}
            <button type="button" className="chat-db" aria-label="Dismiss" onClick={() => setNotice(null)}>
              <X strokeWidth={2.4} />
            </button>
          </div>
        </aside>
      )}

      <div className="chat-dock">
        <ToolsMenu
          pending={chat.nudges ?? []}
          kept={chat.kept ?? []}
          nudgeOff={dead || ended || !!ending || designing}
          onAdd={addNudge}
          onDropPending={dropNudge}
          onDropKept={dropKept}
          onJournal={systems.world && !designing ? (tab) => setJournal({ tab }) : null}
          journalOff={busy}
        />
        <div className={cn("chat-unit", drawerOpen && "is-open")}>
          <button type="button" className="chat-tab" aria-label="Choices" aria-expanded={drawerOpen} onClick={toggleDrawer}>
            <ChevronUp strokeWidth={2.8} />
          </button>

          <div className="chat-drawer">
            <div className="chat-clip">
              <div className="chat-inner" ref={optsRef}>
                {drawerOpen && showShimmer && [0, 1, 2].map((k) => <div key={k} className="chat-shim" aria-hidden />)}
                {drawerOpen &&
                  showChoices &&
                  choices.list.map((c, i) => (
                    <button
                      key={`${choices.key}-${i}`}
                      type="button"
                      className={cn("chat-opt", `opt-${i % 3}`, picked === i && "is-picked", picked >= 0 && picked !== i && "is-dim")}
                      onClick={() => pick(i)}
                      onKeyDown={(e) => onOptKey(e, i)}
                    >
                      <span className="chat-gem" aria-hidden />
                      <span>
                        <Paragraphs text={c} speech="chat-speech-o" />
                      </span>
                    </button>
                  ))}
              </div>
            </div>
          </div>

          <DraftBox
            store={draft}
            target={inputRef}
            texts={learnFrom}
            designing={designing}
            queued={queued}
            ready={!busy && !dead}
            bare={!designing && ((cue.length > 0 && !ended) || last?.role === "player")}
            onType={stopMimic}
            onSend={send}
            onGrow={boxGrew}
            onUp={() => opts().at(-1)?.focus()}
          />
        </div>
        <CastRow people={castPeople} picked={cue} disabled={dead || ended || !!ending} onToggle={toggleCue} />
      </div>

      {trashAsk !== null && (
        <div className="chat-modal" onMouseDown={() => setTrashAsk(null)}>
          <div
            className="chat-dialog"
            role="dialog"
            aria-modal="true"
            aria-label="Delete Messages"
            onMouseDown={(e) => e.stopPropagation()}
          >
            <Trash2 className="chat-dialog-icon" strokeWidth={2} aria-hidden />
            <div className="chat-dialog-title">Delete This and Everything Below?</div>
            <div className="chat-dialog-row">
              <button type="button" className="chat-db" aria-label="Cancel" autoFocus onClick={() => setTrashAsk(null)}>
                <X strokeWidth={2.4} />
              </button>
              <button type="button" className="chat-db is-danger" aria-label="Delete" onClick={() => cutFrom(trashAsk)}>
                <Trash2 />
              </button>
            </div>
          </div>
        </div>
      )}

      {editAsk !== null && (
        <div className="chat-modal" onMouseDown={() => setEditAsk(null)}>
          <div className="chat-dialog" role="dialog" aria-modal="true" aria-label="Edit Message" onMouseDown={(e) => e.stopPropagation()}>
            <Pencil className="chat-dialog-icon is-calm" strokeWidth={2} aria-hidden />
            <div className="chat-dialog-title">Change Only the Words, or What Happened?</div>
            <div className="chat-dialog-row">
              <button
                type="button"
                className="chat-db"
                aria-label="Cancel"
                autoFocus
                onClick={() => {
                  setEditAsk(null);
                  setReplayHot(false);
                }}
              >
                <X strokeWidth={2.4} />
              </button>
              <button type="button" className="chat-fate-btn" onClick={() => keepWording(messages[editAsk.i].id, editAsk.text)}>
                <Pencil strokeWidth={2.2} />
                Fix Wording
              </button>
              <button
                type="button"
                className="chat-fate-btn is-again"
                onMouseEnter={() => setReplayHot(true)}
                onMouseLeave={() => setReplayHot(false)}
                onFocus={() => setReplayHot(true)}
                onBlur={() => setReplayHot(false)}
                onClick={() => replayFrom(editAsk.i, editAsk.text)}
              >
                <RotateCcw strokeWidth={2.2} />
                Replay From Here
              </button>
              {onPlay && branchCut(messages, editAsk.i) !== null && (
                <button type="button" className="chat-fate-btn is-life" onClick={() => void branchFrom(messages[editAsk.i].id, editAsk.text)}>
                  <GitBranch strokeWidth={2.2} />
                  Branch
                </button>
              )}
            </div>
          </div>
        </div>
      )}

      {branchAsk !== null && (
        <div className="chat-modal" onMouseDown={() => setBranchAsk(null)}>
          <div className="chat-dialog" role="dialog" aria-modal="true" aria-label="Branch the Story" onMouseDown={(e) => e.stopPropagation()}>
            <GitBranch className="chat-dialog-icon is-calm" strokeWidth={2} aria-hidden />
            <div className="chat-dialog-title">Try Another Path From Here?</div>
            <p className="chat-dialog-note">This story stays in Saves, just as it is.</p>
            <div className="chat-dialog-row">
              <button type="button" className="chat-db" aria-label="Cancel" autoFocus onClick={() => setBranchAsk(null)}>
                <X strokeWidth={2.4} />
              </button>
              <button type="button" className="chat-fate-btn is-again" onClick={() => void branchFrom(messages[branchAsk].id)}>
                <GitBranch strokeWidth={2.2} />
                Branch
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
