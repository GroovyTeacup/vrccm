import { useEffect, useState, useSyncExternalStore } from "react";

import { ownUserId } from "./api";
import { isInstanceType, type InstanceType } from "./instanceTypes";

/**
 * The signed-in user's id, needed to build non-public instance ids.
 *
 * Cached at module level while the cookie is unchanged so the drawer and the
 * grid share one lookup: without the cache, opening a drawer and then launching
 * from the grid would each cost an API round trip.
 *
 * A failure is not fatal. An empty string means "unknown", and the launch URL
 * falls back to a public instance rather than building an id VRChat rejects.
 */
let pending: Promise<string> | null = null;
let identity = "";
let generation = 0;
let suspensions = 0;
let retryAt = 0;
let delay = 60_000;
let timer: ReturnType<typeof setTimeout> | undefined;
const consumers = new Set<() => void>();
const listeners = new Set<() => void>();

// IPC returns just a string: even a nonempty log id may be temporary. Rust
// caches confirmed accounts, so rechecking those does not hit the network.
function scheduleRetry() {
  if (!suspensions && consumers.size && !pending && timer === undefined) {
    timer = setTimeout(() => {
      timer = undefined;
      void loadOwnUserId();
    }, Math.max(0, retryAt - Date.now()));
  }
}

export function loadOwnUserId(): Promise<string> {
  if (suspensions) return Promise.resolve("");
  if (pending) return pending;
  if (Date.now() < retryAt) return Promise.resolve(identity);

  const requested = generation;
  pending = ownUserId()
    .catch((reason: unknown) => {
      console.error("could not read the signed-in user", reason);
      return "";
    })
    .then((value) => {
      if (requested !== generation) return "";
      pending = null;
      retryAt = Date.now() + delay;
      delay = Math.min(delay * 2, 300_000);
      scheduleRetry();
      // Keep a useful log fallback through transient failures, never a reset.
      if (value && value !== identity) {
        identity = value;
        for (const notify of consumers) notify();
      }
      return identity;
    });
  return pending;
}

/** Credential changes only; routine launch-id refreshes do not invalidate searches. */
export function subscribeOwnUserId(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function subscribeLaunchId(notify: () => void) {
  consumers.add(notify);
  void loadOwnUserId();
  scheduleRetry();
  return () => {
    consumers.delete(notify);
    if (!consumers.size) {
      clearTimeout(timer);
      timer = undefined;
    }
  };
}

export function useOwnUserId(): string {
  return useSyncExternalStore(subscribeLaunchId, () => identity);
}

function clearLaunchId() {
  generation += 1;
  identity = "";
  pending = null;
  retryAt = 0;
  delay = 60_000;
  clearTimeout(timer);
  timer = undefined;
  for (const notify of consumers) notify();
}

/** Clear before dispatch, but don't announce a credential change until it's confirmed. */
export async function withLaunchIdSuspended(action: () => Promise<void>): Promise<void> {
  suspensions += 1;
  try {
    clearLaunchId();
    await action();
  } finally {
    suspensions -= 1;
    // Read the actual local session even if persistence or remote logout failed.
    if (!suspensions && consumers.size) void loadOwnUserId();
  }
}

/** Forget the cached id and wake mounted consumers, e.g. after a cookie change. */
export function resetOwnUserId(): void {
  clearLaunchId();
  if (consumers.size) void loadOwnUserId();
  for (const listener of listeners) {
    listener();
  }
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
