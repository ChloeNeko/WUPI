/** The themes a Quick Play story can be given before it opens, from Chloe's Narrative Simulator: in
 *  the lines they're shown in, each about as long as the next. */
export const THEMES = [
  ["Action", "Adult", "Adventure", "Antiquity", "Arena", "Celebrity", "Comedy", "Cosmic Horror"],
  ["Crime", "Cult", "Cyberpunk", "Dark Fantasy", "Dark Romance", "Deep Space", "Detective", "Drama"],
  ["Dystopian", "Ecchi", "Espionage", "Expedition", "Fairy Tale", "Futuristic", "Grimdark", "Heist"],
  ["High Fantasy", "High Society", "Historical", "Horror", "Isekai", "Island", "Lost Civilization", "Mecha"],
  ["Medical", "Medieval", "Military", "Modern", "Mystery", "Mythology", "Paranormal", "Pirate", "Political"],
  ["Post Apocalyptic", "Road Trip", "Romance", "School", "Science Fiction", "Sengoku", "Shifter Fiction"],
  ["Steampunk", "Superhero", "Supernatural", "Survival", "Suspense", "Thriller", "Time Travel", "Trapped"],
  ["Urban Fantasy", "Vacation", "Vigilante", "Virtual Reality", "Western", "Wilderness", "Workplace"],
];

/** How a Quick Play story is told (prompts.rs, QUICK_PERSPECTIVE). */
export const PERSPECTIVES = [
  ["first", "First Person"],
  ["second", "Second Person"],
  ["third", "Third Person"],
] as const;

export type Perspective = (typeof PERSPECTIVES)[number][0];

const GROWN = ["Adult", "Ecchi"];

/** The picked themes with this one turned on or off. School never goes with a sexual one: picking
 *  either puts the other back. */
export function toggleTheme(picked: string[], theme: string): string[] {
  if (picked.includes(theme)) return picked.filter((t) => t !== theme);
  const apart = theme === "School" ? GROWN : GROWN.includes(theme) ? ["School"] : [];
  return [...picked.filter((t) => !apart.includes(t)), theme];
}
