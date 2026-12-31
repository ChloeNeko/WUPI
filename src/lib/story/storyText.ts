import { invoke } from "@tauri-apps/api/core";
import { messageText, type Chat } from "@/lib/story/chats";
import { speakerParts } from "@/lib/story/speakers";

/** What a story's text file opens with. */
export interface Told {
  title: string;
  /** Who it's played as. */
  who: string;
  /** The World or Scenario it takes place in. */
  setting?: string;
  /** The names of its cast, whose parts are told under their name. */
  cast: string[];
}

/** A story as plain text to read outside WUPI: the versions on screen, the player's own moves
 *  after a ">", an epilogue under its name. Nudges, choices and what was said to the storyteller
 *  after the end aren't part of the story, so they stay out. */
export function storyText(chat: Chat, { title, who, setting, cast }: Told): string {
  const out = [title, [`Played as ${who}`, setting && `Set in ${setting}`, new Date(chat.updatedAt).toLocaleDateString()].filter(Boolean).join(" · "), "* * *"];
  for (const m of chat.messages) {
    const text = messageText(m).replace(/\r\n?/g, "\n").trim();
    if (m.afterword || !text) continue;
    if (m.epilogue) out.push("* * *", "Epilogue");
    if (m.role === "player") out.push(text.replace(/^(?=.)/gm, "> "));
    else for (const p of speakerParts(text, cast)) out.push((p.name ? `${p.name}\n` : "") + text.slice(p.start, p.end));
  }
  return out.join("\n\n") + "\n";
}

/** Asks where to save it, then writes it. False when the player closed the window. */
export const saveStoryText = (title: string, text: string): Promise<boolean> => invoke("story_save_text", { title, text });
