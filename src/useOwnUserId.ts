import { useEffect, useState } from "react";

import { ownUserId } from "./api";
import { isInstanceType, type InstanceType } from "./instanceTypes";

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

const INSTANCE_TYPE_KEY = "vrccm.instanceType";
const INSTANCE_TYPE_EVENT = "vrccm:instance-type";

function readInstanceType(): InstanceType {
  try {
    const stored = localStorage.getItem(INSTANCE_TYPE_KEY);
    if (stored && isInstanceType(stored)) {
      return stored;
    }
  } catch {
    // Storage can be unavailable; the default still applies.
  }
  return "invite+";
}

/**
 * The instance privacy type to launch with, shared by every launch button.
 *
 * Kept in `localStorage` rather than the app's config file because it is a view
 * preference, and kept in sync across components with a window event: the drawer
 * owns the dropdown, but the card and row buttons read the same value and would
 * otherwise launch with a stale type until they remounted.
 */
export function useInstanceType(): [InstanceType, (next: InstanceType) => void] {
  const [type, setType] = useState<InstanceType>(readInstanceType);

  useEffect(() => {
    const sync = () => setType(readInstanceType());
    window.addEventListener(INSTANCE_TYPE_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(INSTANCE_TYPE_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);

  const choose = (next: InstanceType) => {
    setType(next);
    try {
      localStorage.setItem(INSTANCE_TYPE_KEY, next);
    } catch {
      // The choice still applies for this session.
    }
    window.dispatchEvent(new Event(INSTANCE_TYPE_EVENT));
  };

  return [type, choose];
}
