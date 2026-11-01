/** A chubby rounded triangle with a little shine, used to send. */
export function SendIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden className={className}>
      <path d="M7.5 5.2L18.6 11.1Q20 12 18.6 12.9L7.5 18.8Q5.8 19.7 5.8 17.8L5.8 6.2Q5.8 4.3 7.5 5.2Z" fill="currentColor" />
      <path d="M8.1 7.7Q8.1 7 8.8 7.4L12.4 9.3" fill="none" stroke="white" strokeOpacity={0.55} strokeWidth={1.6} strokeLinecap="round" />
    </svg>
  );
}
