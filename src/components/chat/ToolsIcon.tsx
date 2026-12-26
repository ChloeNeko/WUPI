/**
 * The tools button's icon: a sleepy cat, eyes shut until the cursor comes, then wide open with a
 * slit in each (index.css). Filled, with the same small shine as the send triangle (SendIcon).
 */
export function ToolsIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden className={className}>
      <g fill="currentColor">
        <path className="cat-ear is-left" d="M3.6 12.4L3.3 4.6Q3.3 2.9 4.8 3.7L10.4 7.2Z" />
        <path className="cat-ear is-right" d="M20.4 12.4L20.7 4.6Q20.7 2.9 19.2 3.7L13.6 7.2Z" />
        <path d="M12 6.2C17.4 6.2 21.2 9.3 21.2 13.6C21.2 18.2 17.2 20.8 12 20.8C6.8 20.8 2.8 18.2 2.8 13.6C2.8 9.3 6.6 6.2 12 6.2Z" />
      </g>
      <path d="M6.1 10.6Q7.4 8.7 9.8 8.2" fill="none" stroke="white" strokeOpacity={0.55} strokeWidth={1.4} strokeLinecap="round" />
      <g className="cat-shut" fill="none" stroke="var(--cat-ink)" strokeWidth={1.6} strokeLinecap="round">
        <path d="M6.2 13.6Q7.9 15.2 9.6 13.6" />
        <path d="M14.4 13.6Q16.1 15.2 17.8 13.6" />
      </g>
      <g className="cat-open" fill="var(--cat-ink)">
        <ellipse cx="7.9" cy="13.6" rx="2" ry="2.3" />
        <ellipse cx="16.1" cy="13.6" rx="2" ry="2.3" />
        <ellipse cx="7.9" cy="13.6" rx="0.6" ry="1.8" fill="currentColor" />
        <ellipse cx="16.1" cy="13.6" rx="0.6" ry="1.8" fill="currentColor" />
      </g>
      <path d="M11 16.7H13L12 17.8Z" fill="var(--cat-ink)" stroke="var(--cat-ink)" strokeWidth={0.7} strokeLinejoin="round" />
    </svg>
  );
}
