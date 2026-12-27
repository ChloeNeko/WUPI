/**
 * The tools button's icon: a sleepy cat, eyes shut until the cursor comes, then wide open with a
 * slit in each (index.css).
 */
export function ToolsIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden className={className}>
      <g fill="currentColor">
        <path className="cat-ear is-left" d="M2.9 12.6L3.2 4.6Q3.3 2.9 4.8 3.7L10.6 7Z" />
        <path className="cat-ear is-right" d="M21.1 12.6L20.8 4.6Q20.7 2.9 19.2 3.7L13.4 7Z" />
        <path d="M12 6.2C17.4 6.2 21.2 9.3 21.2 13.6C21.2 18.2 17.2 20.8 12 20.8C6.8 20.8 2.8 18.2 2.8 13.6C2.8 9.3 6.6 6.2 12 6.2Z" />
      </g>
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
