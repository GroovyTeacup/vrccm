/** The instance privacy types VRChat accepts in a legacy instance id. */
export type InstanceType = "public" | "friends+" | "friends" | "invite+" | "invite";

export const INSTANCE_TYPES: { id: InstanceType; label: string }[] = [
  { id: "public", label: "Public" },
  { id: "friends+", label: "Friends+" },
  { id: "friends", label: "Friends" },
  { id: "invite+", label: "Invite+" },
  { id: "invite", label: "Invite" },
];

export function isInstanceType(value: string): value is InstanceType {
  return INSTANCE_TYPES.some((type) => type.id === value);
}

export function instanceTypeLabel(type: InstanceType): string {
  return INSTANCE_TYPES.find((entry) => entry.id === type)?.label ?? type;
}

/**
 * The access tags for an instance type, in the order VRChat expects them.
 *
 * Every non-public type carries the creator's user id, which is why a launch
 * cannot be anything but public without it. `public` has no tags at all.
 */
export function instanceAccessTags(type: InstanceType, userId: string): string {
  if (type === "public") {
    return "";
  }
  // Without a user id no non-public instance can be formed, so degrade to public
  // rather than emitting an id VRChat would reject.
  if (!userId) {
    return "";
  }
  switch (type) {
    case "friends+":
      // Friends+ is "hidden": friends of friends can join.
      return `~hidden(${userId})`;
    case "friends":
      return `~friends(${userId})`;
    case "invite+":
      // Private plus the request-invite flag is what makes invite+.
      return `~private(${userId})~canRequestInvite`;
    case "invite":
      return `~private(${userId})`;
  }
}
