import paw from "@/assets/paw.png";
import { cn } from "@/lib/utils";

/** The WUPI app icon. */
export function PawLogo({ className }: { className?: string }) {
  return <img src={paw} alt="" draggable={false} className={cn("size-9 select-none", className)} />;
}
