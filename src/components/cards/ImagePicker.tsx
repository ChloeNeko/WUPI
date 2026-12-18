import { ImagePlus, ImageUp, Trash2 } from "lucide-react";
import { useRef, useState, type CSSProperties } from "react";
import { ImageCropper } from "@/components/common/ImageCropper";
import { cn } from "@/lib/utils";

interface ImagePickerProps {
  value: string | null;
  onChange: (dataUrl: string | null) => void;
  color: string;
  className?: string;
  /** Width over height of the crop and the frame. Cards are 3:4. */
  aspect?: number;
  /** The longest side the cropped image keeps, in pixels. */
  maxSide?: number;
  /** What the empty frame says. */
  label?: string;
}

/** Click or drop an image. Shows the art with change and remove icons on hover. */
export function ImagePicker({ value, onChange, color, className, aspect = 3 / 4, maxSide, label = "Add Image" }: ImagePickerProps) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [over, setOver] = useState(false);
  const [cropping, setCropping] = useState<string | null>(null);

  const take = (file: File | undefined) => {
    if (!file || !file.type.startsWith("image/")) return;
    setCropping(URL.createObjectURL(file));
  };
  const endCrop = () => {
    if (cropping) URL.revokeObjectURL(cropping);
    setCropping(null);
  };

  const pick = () => inputRef.current?.click();

  return (
    <div
      className={cn(
        "image-picker group relative w-full overflow-hidden rounded-[2rem] border transition-[border-color,box-shadow] duration-300",
        over ? "border-[color-mix(in_oklch,var(--c)_60%,transparent)]" : "border-[var(--border)]",
        className,
      )}
      style={{ "--c": color, aspectRatio: String(aspect) } as CSSProperties}
      onDragOver={(e) => {
        e.preventDefault();
        setOver(true);
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => {
        e.preventDefault();
        setOver(false);
        take(e.dataTransfer.files[0]);
      }}
    >
      <input
        ref={inputRef}
        type="file"
        accept="image/*"
        className="hidden"
        onChange={(e) => {
          take(e.target.files?.[0]);
          e.target.value = "";
        }}
      />

      {value ? (
        <>
          <img src={value} alt="" draggable={false} className="absolute inset-0 size-full object-cover" />
          <div className="absolute inset-0 flex items-end justify-center gap-2 bg-gradient-to-t from-black/60 via-black/10 to-transparent p-5 opacity-0 transition-opacity duration-300 group-hover:opacity-100">
            <button
              type="button"
              onClick={pick}
              aria-label="Change Image"
              className="grid size-10 place-items-center rounded-2xl border border-[var(--border-strong)] bg-[oklch(0.15_0.014_295/80%)] text-muted-foreground outline-none hover:bg-[oklch(0.2_0.016_295/90%)] hover:text-foreground"
            >
              <ImageUp className="size-4" />
            </button>
            <button
              type="button"
              onClick={() => onChange(null)}
              aria-label="Remove Image"
              className="grid size-10 place-items-center rounded-2xl border border-[var(--border-strong)] bg-[oklch(0.15_0.014_295/80%)] text-muted-foreground outline-none hover:bg-[oklch(0.2_0.016_295/90%)] hover:text-destructive"
            >
              <Trash2 className="size-4" />
            </button>
          </div>
        </>
      ) : (
        <button
          type="button"
          onClick={pick}
          className="glass absolute inset-0 flex flex-col items-center justify-center gap-4 rounded-[2rem] border-0 outline-none"
        >
          <span
            aria-hidden
            className="absolute inset-0 opacity-40 transition-opacity duration-300 group-hover:opacity-70"
            style={{ background: `radial-gradient(70% 55% at 50% 40%, color-mix(in oklch, ${color} 22%, transparent), transparent)` }}
          />
          <span
            className="relative grid size-16 place-items-center rounded-full transition-transform duration-300 [transition-timing-function:var(--ease-spring)] group-hover:scale-110"
            style={{
              color,
              background: `color-mix(in oklch, ${color} 14%, transparent)`,
              boxShadow: `0 0 0 1px color-mix(in oklch, ${color} 30%, transparent), 0 0 30px -6px color-mix(in oklch, ${color} 50%, transparent)`,
            }}
          >
            <ImagePlus className="size-7" strokeWidth={1.8} />
          </span>
          <span className="relative font-display text-[15px] font-medium tracking-wide text-muted-foreground">{label}</span>
        </button>
      )}
      {cropping && (
        <ImageCropper
          src={cropping}
          aspect={aspect}
          maxSide={maxSide}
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
