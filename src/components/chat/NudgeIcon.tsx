/**
 * The nudge button's icon: a chubby paw giving the story a little boop, tipped forward with a
 * sparkle where it lands. Filled, with the same small shine as the send triangle (SendIcon).
 */
export function NudgeIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden className={className}>
      <g transform="rotate(-16 11 14)" fill="currentColor">
        {/* The pad */}
        <path d="M11 11.2C13.9 11.2 17 13.9 17 16.6C17 18.3 15.7 19.3 14.1 19.3C12.9 19.3 12.1 18.8 11 18.8C9.9 18.8 9.1 19.3 7.9 19.3C6.3 19.3 5 18.3 5 16.6C5 13.9 8.1 11.2 11 11.2Z" />
        {/* The toe beans */}
        <ellipse cx="5.2" cy="10.4" rx="1.75" ry="2.15" transform="rotate(-24 5.2 10.4)" />
        <ellipse cx="8.6" cy="6.9" rx="1.85" ry="2.35" transform="rotate(-8 8.6 6.9)" />
        <ellipse cx="13.4" cy="6.9" rx="1.85" ry="2.35" transform="rotate(8 13.4 6.9)" />
        <ellipse cx="16.8" cy="10.4" rx="1.75" ry="2.15" transform="rotate(24 16.8 10.4)" />
        {/* Its shine */}
        <path d="M8 15.4Q8.7 13.6 10.5 13.1" fill="none" stroke="white" strokeOpacity={0.55} strokeWidth={1.5} strokeLinecap="round" />
      </g>
      {/* The sparkle where it lands */}
      <path d="M20.2 2.6L20.85 4.15L22.4 4.8L20.85 5.45L20.2 7L19.55 5.45L18 4.8L19.55 4.15Z" fill="currentColor" className="nudge-spark" />
    </svg>
  );
}
