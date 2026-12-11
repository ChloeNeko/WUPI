import { ChevronLeft, Trash2, type LucideIcon } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import { SaveButton } from "@/components/common/SaveButton";
import { Page, PageHeader } from "@/components/common/Page";
import { ImagePicker } from "@/components/cards/ImagePicker";

interface EditorShellProps {
  title: string;
  icon: LucideIcon;
  color: string;
  /** Leave out image and onImage for editors without art; children then render full width. */
  image?: string | null;
  onImage?: (img: string | null) => void;
  canSave: boolean;
  onSave: () => void;
  onBack: () => void;
  onDelete?: () => void;
  /** Extra controls under the art, like the Solo or Group switch. */
  belowImage?: ReactNode;
  children: ReactNode;
}

/** Shared layout for creating and editing cards: art on the left, fields on the right. */
export function EditorShell({ title, icon, color, image, onImage, canSave, onSave, onBack, onDelete, belowImage, children }: EditorShellProps) {
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    if (!confirming) return;
    const t = window.setTimeout(() => setConfirming(false), 3000);
    return () => window.clearTimeout(t);
  }, [confirming]);

  return (
    <Page>
      <PageHeader
        leading={
          <Button variant="glass" size="icon" aria-label="Back" className="mr-1" onClick={onBack}>
            <ChevronLeft />
          </Button>
        }
        title={title}
        icon={icon}
        color={color}
        actions={
          <>
            {onDelete && (
              <Button
                variant="ghost"
                size="icon"
                aria-label={confirming ? "Confirm Delete" : "Delete"}
                className={
                  confirming
                    ? "bg-[color-mix(in_oklch,var(--destructive)_18%,transparent)] text-destructive hover:bg-[color-mix(in_oklch,var(--destructive)_26%,transparent)] hover:text-destructive"
                    : "hover:text-destructive"
                }
                onClick={() => (confirming ? onDelete() : setConfirming(true))}
              >
                <Trash2 className={confirming ? "animate-pulse" : undefined} />
              </Button>
            )}
            <SaveButton color={color} disabled={!canSave} onClick={onSave} />
          </>
        }
      />

      {onImage ? (
        <div className="grid grid-cols-[320px_1fr] items-start gap-6">
          <div className="sticky top-6 flex flex-col gap-5" data-tour="card-art">
            <ImagePicker value={image ?? null} onChange={onImage} color={color} />
            {belowImage}
          </div>
          <div className="glass flex flex-col gap-6 rounded-[2rem] p-8">{children}</div>
        </div>
      ) : (
        children
      )}
    </Page>
  );
}
