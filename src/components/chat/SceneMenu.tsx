import { Image as Picture, ImageOff, ImageUp, Undo2 } from "lucide-react";
import { useCallback, useRef, useState, type CSSProperties } from "react";
import { ImageCropper } from "@/components/common/ImageCropper";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { useDismiss } from "@/lib/hooks";

interface SceneMenuProps {
  /** The story's own background: a picture, null for none on purpose, or undefined to use the card's. */
  value: string | null | undefined;
  /** The card's background, used while the story has none of its own. */
  cardImage: string | null;
  /** The card's pastel. */
  color: string;
  onChange: (background: string | null | undefined) => void;
}

/**
 * The story's background, from the top right of the play screen, across from the paw: a
 * picture of the player's own behind the story (cropped wide), the card's, or none. Quiet until
 * the cursor comes to it, so the story keeps the screen.
 */
export function SceneMenu({ value, cardImage, color, onChange }: SceneMenuProps) {
  const [open, setOpen] = useState(false);
  const [cropping, setCropping] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(rootRef, open, close);

  const shown = value === undefined ? cardImage : value;
  const endCrop = () => {
    if (cropping) URL.revokeObjectURL(cropping);
    setCropping(null);
  };

  return (
    <div ref={rootRef} className="chat-scene" style={{ "--c": color } as CSSProperties}>
      <button type="button" aria-label="Background" aria-expanded={open} data-open={open} className="chat-scene-btn" onClick={() => setOpen((o) => !o)}>
        <Picture strokeWidth={1.9} />
      </button>
      <PopMenu open={open} origin="right" className="top-[calc(100%+8px)] right-0 w-64">
        <MenuItem
          icon={ImageUp}
          label="Change Background"
          color={color}
          onClick={() => {
            setOpen(false);
            fileRef.current?.click();
          }}
        />
        {shown && (
          <MenuItem
            icon={ImageOff}
            label="Remove Background"
            color="var(--pastel-pink)"
            onClick={() => {
              setOpen(false);
              // With the card's own underneath, the story keeps none on purpose.
              onChange(cardImage ? null : undefined);
            }}
          />
        )}
        {value !== undefined && cardImage && (
          <MenuItem
            icon={Undo2}
            label="Use the Card's Background"
            color="var(--pastel-mint)"
            onClick={() => {
              setOpen(false);
              onChange(undefined);
            }}
          />
        )}
      </PopMenu>
      <input
        ref={fileRef}
        type="file"
        accept="image/*"
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file && file.type.startsWith("image/")) setCropping(URL.createObjectURL(file));
        }}
      />
      {cropping && (
        <ImageCropper
          src={cropping}
          aspect={16 / 9}
          maxSide={1920}
          color={color}
          onCancel={endCrop}
          onSave={(url) => {
            onChange(url);
            endCrop();
          }}
        />
      )}
    </div>
  );
}
