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
