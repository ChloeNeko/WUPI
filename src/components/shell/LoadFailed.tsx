import { RefreshCw, TriangleAlert } from "lucide-react";
import { useChats } from "@/lib/story/chats";
import { useLibrary } from "@/lib/cards/library";

/**
 * Cards or stories couldn't be read from storage. Until they can, the app would look empty and
 * nothing made in it would be kept, so this covers it and offers Retry instead.
 */
export function LoadFailed() {
  const library = useLibrary();
  const chats = useChats();
  if (!library.failed && !chats.failed) return null;
  const retry = () => {
    if (library.failed) library.retry();
    if (chats.failed) chats.retry();
  };
  return (
    <div className="fixed inset-0 z-[90] grid place-items-center bg-[oklch(0.1_0.012_295/70%)] p-8 backdrop-blur-sm">
      <div className="chat-fate is-error max-w-md text-center" role="alertdialog" aria-label="Couldn't Open Your Library">
        <TriangleAlert className="chat-fate-icon" strokeWidth={2} aria-hidden />
        <div className="chat-fate-title">Couldn't Open Your Library</div>
        <p className="text-[15px] text-muted-foreground">
          {library.failed && chats.failed ? "Your cards and stories" : library.failed ? "Your cards" : "Your stories"} couldn't be read, so
          nothing would be saved. Closing other WUPI windows and trying again usually helps.
        </p>
        <button type="button" className="chat-db" aria-label="Retry" onClick={retry} autoFocus>
          <RefreshCw />
        </button>
      </div>
    </div>
  );
}
