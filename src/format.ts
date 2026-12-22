import { instanceAccessTags, type InstanceType } from "./instanceTypes";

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

/**
 * A span of time as the largest two units that matter, e.g. `12h 40m`.
 *
 * Visit lengths range from a few seconds to whole days, so a fixed unit is
 * either noise at the bottom or unreadable at the top. Anything under a minute
 * reads as "<1m" rather than "0h 0m", and whole days are folded into hours so a
 * 26-hour session does not show as "1d".
 */
export function formatDuration(ms: number | null): string {
  if (ms == null || ms <= 0) {
    return "—";
  }
  const totalMinutes = Math.floor(ms / 60_000);
  if (totalMinutes < 1) {
    return "<1m";
  }
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours === 0) {
    return `${minutes}m`;
  }
  if (minutes === 0) {
    return `${hours.toLocaleString()}h`;
  }
  return `${hours.toLocaleString()}h ${minutes}m`;
}

const PLATFORM_LABELS: Record<string, string> = {
  standalonewindows: "PC",
  android: "Quest",
  ios: "iOS",
};

export function platformLabel(platform: string): string {
  return PLATFORM_LABELS[platform] ?? platform;
}

/** The API reports "public"/"private"/"hidden"; the UI reads them capitalised. */
export function releaseStatusLabel(status: string): string {
  if (!status) {
    return "Unknown";
  }
  return status.charAt(0).toUpperCase() + status.slice(1);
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

/** Older visit imports could contain more than the world ID. Never extract a launch target from them. */
export function isCanonicalWorldId(id: string): boolean {
  return /^wrld_[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id);
}

/** The web page for a world, which is what "Copy link" hands out. */
export function worldPageUrl(worldId: string): string {
  return `https://vrchat.com/home/world/${worldId}`;
}

/**
 * A launch URL for a fresh instance of a world.
 *
 * The instance type is the user's persisted preference. Non-public types embed
 * the creator's user id (`~private(<id>)`, `~hidden(<id>)`, …), so without one
 * the launch degrades to a public instance rather than producing an id VRChat
 * would reject.
 *
 * The trailing `attach=1` tells VRChat's launch.exe to attach to the running
 * client instead of cold-starting a second one.
 */
export function instanceLaunchUrl(
  worldId: string,
  userId: string,
  type: InstanceType = "invite+",
): string {
  const instanceNumber = Math.floor(100_000 * Math.random())
    .toString()
    .padStart(5, "0");
  const access = instanceAccessTags(type, userId);
  return `vrchat://launch?ref=vrccm.app&id=${worldId}:${instanceNumber}${access}~region(us)&attach=1`;
}
