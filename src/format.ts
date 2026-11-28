export function formatWhen(value: string | null): string {
  if (!value) {
    return "Unknown";
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return value;
  }
  return date.toLocaleString();
}

export function formatCount(value: number | null): string {
  if (value == null) {
    return "Unknown";
  }
  return value.toLocaleString();
}

/** Your own visit count, paired with when you were last there. */
export function visitText(world: { visitCount: number; lastVisitedAt: string | null }): string {
  if (world.visitCount <= 0) {
    return "Never";
  }
  const times = world.visitCount === 1 ? "Once" : `${world.visitCount.toLocaleString()} times`;
  if (!world.lastVisitedAt) {
    return times;
  }
  return `${times} · last ${formatWhen(world.lastVisitedAt)}`;
}

const PLATFORM_LABELS: Record<string, string> = {
  standalonewindows: "PC",
  android: "Quest",
  ios: "iOS",
};

export function platformLabel(platform: string): string {
  return PLATFORM_LABELS[platform] ?? platform;
}

export const PLATFORM_FILTERS = [
  { id: "standalonewindows", label: "PC" },
  { id: "android", label: "Quest" },
  { id: "ios", label: "iOS" },
];

export const RELEASE_FILTERS = ["Public", "Private", "Hidden"];

export function youtubeUrl(id: string | null): string | null {
  if (!id || !/^[A-Za-z0-9_-]{6,32}$/.test(id)) {
    return null;
  }
  return `https://www.youtube.com/watch?v=${id}`;
}

export function instanceLaunchUrl(worldId: string): string {
  const instanceNumber = Math.floor(100_000 * Math.random())
    .toString()
    .padStart(5, "0");
  return `vrchat://launch?ref=vrccm.app&id=${worldId}:${instanceNumber}~region(us)&attach=1`;
}
