export interface AssistantMessage {
  id: string;
  role: "assistant" | "user";
  text: string;
}

/**
 * TODO: route to the local model through the Rust backend once llama.cpp is wired up.
 * Until then the assistant has no brain, so this returns null and nothing is shown.
 */
export async function askAssistant(_history: AssistantMessage[]): Promise<string | null> {
  return null;
}
