import { X, ZoomIn, ZoomOut } from "lucide-react";
import { useEffect, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import Cropper from "react-easy-crop";
import { Button } from "@/components/common/Button";
import { SaveButton } from "@/components/common/SaveButton";
import { cropImage, type CropArea } from "@/lib/cards/image";

interface ImageCropperProps {
  /** Image to crop, as an object or data URL. */
  src: string;
  /** Width over height. Cards are 3:4. */
  aspect?: number;
  /** The longest side the saved image keeps, in pixels. */
  maxSide?: number;
  color: string;
  onCancel: () => void;
  onSave: (dataUrl: string) => void;
}

/** Pops over everything. Starts at the biggest crop that fits; drag to move, scroll or slide to zoom. */
export function ImageCropper({ src, aspect = 3 / 4, maxSide, color, onCancel, onSave }: ImageCropperProps) {
  const [crop, setCrop] = useState({ x: 0, y: 0 });
  const [zoom, setZoom] = useState(1);
  const [area, setArea] = useState<CropArea | null>(null);
  const [saving, setSaving] = useState(false);
  const [shown, setShown] = useState(false);

  useEffect(() => {
    const raf = requestAnimationFrame(() => setShown(true));
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("keydown", onKey);
    };
  }, [onCancel]);

  const save = async () => {
    if (!area) return;
    setSaving(true);
    try {
      onSave(await cropImage(src, area, maxSide));
    } finally {
      setSaving(false);
    }
  };

  return createPortal(
    <div data-open={shown} inert={!shown} className="cropper-overlay fixed inset-0 z-[60] grid place-items-center p-8">
      <div className="absolute inset-0 bg-[oklch(0.1_0.012_295/70%)] backdrop-blur-sm" onClick={onCancel} />

      <div className="cropper-panel glass-strong relative flex w-[min(560px,100%)] flex-col gap-5 rounded-[2rem] p-5">
        <h2 className="px-2 pt-1 font-display text-xl font-semibold tracking-wide">Crop Image</h2>

        <div className="relative h-[min(560px,60vh)] overflow-hidden rounded-3xl bg-[oklch(0.12_0.012_295)]">
          <Cropper
            image={src}
            crop={crop}
            zoom={zoom}
            minZoom={1}
            maxZoom={4}
            zoomSpeed={0.25}
            aspect={aspect}
            showGrid={false}
            onCropChange={setCrop}
            onZoomChange={setZoom}
            onCropComplete={(_, px) => setArea(px)}
            style={{
              cropAreaStyle: {
                borderRadius: 24,
                border: `2px solid color-mix(in oklch, ${color} 80%, transparent)`,
                color: "oklch(0.1 0.012 295 / 70%)",
              },
            }}
          />
        </div>

        <div className="flex items-center gap-3 px-2">
          <ZoomOut className="size-4 shrink-0 text-muted-foreground" />
          <input
            type="range"
            aria-label="Zoom"
            min={1}
            max={4}
            step={0.01}
            value={zoom}
            onChange={(e) => setZoom(Number(e.target.value))}
            className="zoom-slider flex-1"
            style={{ "--c": color } as CSSProperties}
          />
          <ZoomIn className="size-4 shrink-0 text-muted-foreground" />
        </div>

        <div className="flex items-center justify-end gap-2.5">
          <Button variant="ghost" size="icon" aria-label="Cancel" onClick={onCancel}>
            <X />
          </Button>
          <SaveButton color={color} onClick={save} disabled={!area || saving} />
        </div>
      </div>
    </div>,
    document.body,
  );
}
