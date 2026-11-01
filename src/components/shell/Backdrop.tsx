const NOISE =
  "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='160' height='160'><filter id='n'><feTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='3' stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 0 0 0.5 0'/></filter><rect width='100%' height='100%' filter='url(%23n)'/></svg>\")";

/** Soft pastel ambience behind every glass surface. */
export function Backdrop() {
  return (
    <div aria-hidden className="pointer-events-none fixed inset-0 -z-10 overflow-hidden bg-background">
      <div
        className="blob-a absolute -left-[12vw] -top-[18vh] size-[55vw] rounded-full opacity-[0.16] blur-[110px]"
        style={{ background: "var(--primary)" }}
      />
      <div
        className="blob-b absolute -right-[14vw] top-[8vh] size-[48vw] rounded-full opacity-[0.13] blur-[120px]"
        style={{ background: "var(--pastel-sky)" }}
      />
      <div
        className="blob-a absolute -bottom-[26vh] left-[22vw] size-[52vw] rounded-full opacity-[0.12] blur-[120px]"
        style={{ background: "var(--pastel-lavender)", animationDelay: "-12s" }}
      />
      <div
        className="blob-b absolute -bottom-[20vh] -right-[8vw] size-[30vw] rounded-full opacity-[0.08] blur-[100px]"
        style={{ background: "var(--pastel-mint)", animationDelay: "-20s" }}
      />
      <div className="absolute inset-0 opacity-[0.035] mix-blend-overlay" style={{ backgroundImage: NOISE }} />
      <div
        className="absolute inset-0"
        style={{ background: "radial-gradient(120% 90% at 50% 10%, transparent 40%, oklch(0.1 0.01 295 / 70%) 100%)" }}
      />
    </div>
  );
}
