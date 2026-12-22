export type TagCategory = {
  /** Marker text and stable key. */
  id: string;
  /** Accessible name reads `${label} tags`. */
  label: string;
  /** Explicit marker color; the styles mix it with the chip color. */
  color: string;
  /** Full hierarchical user tags, using the app's forward-slash convention. */
  tags: string[];
};

/**
 * Curated child tags for the preset picker. Sugar over ordinary user tags:
 * the picker never emits a tag outside this list.
 */
export const TAG_CATEGORIES: TagCategory[] = [
  {
    id: "mood",
    label: "Mood",
    color: "#c792ea",
    tags: [
      "Mood/Peaceful",
      "Mood/Cozy",
      "Mood/Playful",
      "Mood/Nostalgic",
      "Mood/Dreamy",
      "Mood/Meditative",
      "Mood/Ethereal",
      "Mood/Grand",
      "Mood/Awe",
      "Mood/Lively",
      "Mood/Romantic",
      "Mood/Lonely",
      "Mood/Melancholic",
      "Mood/Mysterious",
      "Mood/Eerie",
      "Mood/Dramatic",
      "Mood/Tense",
      "Mood/Oppressive",
      "Mood/Whimsical",
      "Mood/Introspective"
    ],
  },
  {
    id: "setting",
    label: "Setting",
    color: "#5fd1a4",
    tags: [
      "Setting/Landscape",
      "Setting/Forest",
      "Setting/Mountain",
      "Setting/Desert",
      "Setting/Coastal",
      "Setting/Aquatic",
      "Setting/Urban",
      "Setting/Rural",
      "Setting/Interior",
      "Setting/Industrial",
      "Setting/Underground",
      "Setting/Aerial",
      "Setting/Celestial",
      "Setting/Otherworldly",
    ],
  },
  {
    id: "style",
    label: "Style",
    color: "#f7768e",
    tags: [
      "Style/Realistic",
      "Style/Stylized",
      "Style/Anime",
      "Style/Low Poly",
      "Style/Retro",
      "Style/Painterly",
      "Style/Minimalist",
      "Style/Abstract",
      "Style/Surreal",
      "Style/Cinematic",
      "Style/Photogrammetry",
    ],
  },
  {
    id: "theme",
    label: "Theme",
    color: "#d19a66",
    tags: [
      "Theme/Contemporary",
      "Theme/Historical",
      "Theme/Fantasy",
      "Theme/Sci-Fi",
      "Theme/Horror",
      "Theme/Post-apocalyptic",
      "Theme/Mythological",
      "Theme/Cyberpunk",
      "Theme/Military",
      "Theme/Liminal",
    ],
  },
  {
    id: "time",
    label: "Time",
    color: "#7aa2f7",
    tags: [
      "Time/Dawn",
      "Time/Morning",
      "Time/Day",
      "Time/Dusk",
      "Time/Sunset",
      "Time/Golden Hour",
      "Time/Blue Hour",
      "Time/Night",
    ],
  },
  {
    id: "lighting",
    label: "Lighting",
    color: "#f2c14e",
    tags: [
      "Lighting/Soft",
      "Lighting/Hard",
      "Lighting/Warm",
      "Lighting/Cool",
      "Lighting/High-Contrast",
      "Lighting/Neon",
      "Lighting/Bright",
      "Lighting/Dim",
      "Lighting/Volumetric",
    ],
  },
  {
    id: "season",
    label: "Season",
    color: "#a3be8c",
    tags: ["Season/Spring", "Season/Summer", "Season/Autumn", "Season/Winter"],
  },
  {
    id: "weather",
    label: "Weather",
    color: "#56b6c2",
    tags: [
      "Weather/Clear",
      "Weather/Cloudy",
      "Weather/Overcast",
      "Weather/Foggy",
      "Weather/Rainy",
      "Weather/Snowy",
      "Weather/Stormy",
      "Weather/Windy",
      "Weather/Dusty",
      "Weather/Hazy",
    ],
  },
  {
    id: "activities",
    label: "Activities",
    color: "#ff9e64",
    tags: [
      "Activities/Social",
      "Activities/Exploration",
      "Activities/Photography",
      "Activities/Relax",
      "Activities/Games",
      "Activities/Roleplay",
      "Activities/Music",
      "Activities/Creative",
      "Activities/Interactive",
      "Activities/Watching",
      "Activities/Performances",
      "Activities/Learning",
    ],
  },
];

function sameTag(left: string, right: string): boolean {
  return left.trim().toLowerCase() === right.trim().toLowerCase();
}

/** Applied state is case-insensitive, so a manually typed tag reads as checked. */
export function isTagApplied(tags: string[], tag: string): boolean {
  return tags.some((item) => sameTag(item, tag));
}

/** Adds the exact preset tag, or removes every case-insensitive match. */
export function toggleTag(tags: string[], tag: string): string[] {
  return isTagApplied(tags, tag) ? tags.filter((item) => !sameTag(item, tag)) : [...tags, tag];
}

export function appliedCount(tags: string[], category: TagCategory): number {
  return category.tags.filter((tag) => isTagApplied(tags, tag)).length;
}

/** Children are shown by their leaf name; the category is already the marker. */
export function leafName(tag: string): string {
  const parts = tag
    .split("/")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? tag;
}
