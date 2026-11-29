import { useEffect, useState } from "react";

import { ownUserId } from "./api";

/**
 * The signed-in user's id, needed to build non-public instance ids.
 *
 * Cached at module level because the value never changes while the app runs and
 * both the drawer and the grid need it: without the cache, opening a drawer and
 * then launching from the grid would each cost an API round trip.
 *
 * A failure is not fatal. An empty string means "unknown", and the launch URL
 * falls back to a public instance rather than building an id VRChat rejects.
 */
let cached: Promise<string> | null = null;

function load(): Promise<string> {
  if (!cached) {
    cached = ownUserId().catch((reason: unknown) => {
      // Let a later attempt retry instead of caching the failure forever.
      cached = null;
      console.error("could not read the signed-in user", reason);
      return "";
    });
  }
  return cached;
}

export function useOwnUserId(): string {
  const [id, setId] = useState("");

  useEffect(() => {
    let cancelled = false;
    load().then((value) => {
      if (!cancelled) {
        setId(value);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  return id;
}

/** Forget the cached id, e.g. after the cookie changes. */
export function resetOwnUserId(): void {
  cached = null;
}
