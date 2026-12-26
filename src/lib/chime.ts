/** Two soft notes, for a reply that's ready while the player is in another window. Made here, so
 *  there's no sound file, and nothing holds on to the speakers between replies. */
export function chime() {
  if (document.hasFocus()) return;
  try {
    const ctx = new AudioContext();
    const out = ctx.createGain();
    out.gain.value = 0.12;
    out.connect(ctx.destination);
    const start = ctx.currentTime + 0.05;
    [659.25, 987.77].forEach((pitch, i) => {
      const at = start + i * 0.16;
      const note = ctx.createOscillator();
      const loud = ctx.createGain();
      note.type = "sine";
      note.frequency.value = pitch;
      loud.gain.setValueAtTime(0, at);
      loud.gain.linearRampToValueAtTime(1, at + 0.02);
      loud.gain.exponentialRampToValueAtTime(0.001, at + 1.1);
      note.connect(loud).connect(out);
      note.start(at);
      note.stop(at + 1.15);
      if (i) note.onended = () => void ctx.close();
    });
  } catch {
    /* no sound on this PC: the reply is there all the same */
  }
}
