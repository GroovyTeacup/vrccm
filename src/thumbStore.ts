import { useCallback, useMemo, useSyncExternalStore } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { thumbsBackfill, thumbsInvalidate, thumbsRequest } from "./api";
import type { Picture, ThumbHit } from "./types";

/**
 * Cache of picture tiles, shared by every surface that shows a picture.
 *
 * Tiles arrive three ways: already attached to a search result, as the reply to
 * `thumbs_request`, or as a `picture-thumbs` event when a background worker
 * finishes one. Cards subscribe to their own path, so a tile that lands only
 * re-renders the cards it belongs to rather than the whole grid.
 */
export type ThumbEntry = {
  /** Absolute path to the tile file, or null while it is still being made. */
  thumb: string | null;
  /** The source cannot be decoded, or the tile failed to load twice. */
  failed: boolean;
  /** Bumps when a tile path is reused after a failed load, so the webview refetches it. */
  version: number;
};

/** Image URL for a tile, with a cache-buster once that path has failed to load. */
export function thumbSrc(thumb: string, version: number): string {
  const src = convertFileSrc(thumb);
  if (version <= 0) {
    return src;
  }
  return `${src}${src.includes("?") ? "&" : "?"}v=${version}`;
}

const entries = new Map<string, ThumbEntry>();
const subscribers = new Map<string, Set<() => void>>();

/** How long a path is left alone after a request, so scrolling does not spam. */
const REQUEST_COOLDOWN_MS = 2000;
/** Fallback polling for builds where Tauri events are inert (browser dev). */
const RETRY_DELAY_MS = 1500;
const MAX_RETRIES = 6;
const lastAsked = new Map<string, number>();
const retries = new Map<string, number>();
/**
 * Pictures whose broken tile is already being replaced.
 *
 * While a path is here, a second surface does not count another failure and a
 * stale reply cannot put the broken file back. `version` on the entry is how
 * many times it has failed, and the cache-buster for the rewritten file.
 */
const retrying = new Set<string>();

function notify(path: string): void {
  const listeners = subscribers.get(path);
  if (!listeners) {
    return;
  }
  for (const listener of listeners) {
    listener();
  }
}

/**
 * Merge one hit into the cache.
 *
 * A null thumb never overwrites a known one: search results and events race,
 * and the stale side is always the one with less information.
 */
function write(path: string, thumb: string | null, failed = false): void {
  const current = entries.get(path);
  // A reply that arrives while the broken file is being replaced still names
  // that file. Drop it. The render that replaces it lands after `retrying` clears.
  if (thumb != null && !retrying.has(path)) {
    const version = current?.version ?? 0;
    if (current && current.thumb === thumb && !current.failed && current.version === version) {
      return;
    }
    entries.set(path, { thumb, failed: false, version });
    retries.delete(path);
    notify(path);
    return;
  }
  if (failed) {
    if (current?.failed && current.thumb == null) {
      return;
    }
    entries.set(path, { thumb: null, failed: true, version: current?.version ?? 0 });
    retries.delete(path);
    notify(path);
    return;
  }
  if (current) {
    return;
  }
  entries.set(path, { thumb: null, failed: false, version: 0 });
  notify(path);
}

export function ingestHits(hits: ThumbHit[]): void {
  for (const hit of hits) {
    write(hit.path, hit.thumb, hit.failed === true);
  }
}

/** Seed the cache from search results, so a warm library paints without a round trip. */
export function seedThumbs(pictures: Picture[]): void {
  for (const picture of pictures) {
    if (picture.thumb) {
      write(picture.path, picture.thumb);
    }
  }
}

/**
 * Forget a tile that failed to load and ask for it to be rendered again.
 *
 * The first failure deletes the row and queues one replacement. The tile name
 * is a hash of the source, so that replacement reuses the path; `version`
 * makes the webview fetch it again. A second failure settles the row as an
 * error. Where thumbnail events are inert, the browser polls for the new tile.
 */
/**
 * An `<img>` error that is still a real failure once the event has settled.
 *
 * Removing the image, or pointing it at a new file, aborts the load in
 * progress and the browser reports that abort as an error too. Counting the
 * abort deletes a good tile and the next paint 404s on it. A microtask later
 * the element is either gone, showing a different file, or still on the src
 * that failed.
 */
export function reportThumbError(path: string, image: HTMLImageElement): void {
  const failedSrc = image.currentSrc || image.src;
  queueMicrotask(() => {
    if (!image.isConnected) {
      return;
    }
    if ((image.currentSrc || image.src) !== failedSrc) {
      return;
    }
    if (image.naturalWidth > 0) {
      return;
    }
    markThumbBroken(path);
  });
}

export function markThumbBroken(path: string): void {
  // The card and the viewer can both be showing this picture. One broken load
  // is one failure, or the second surface would settle it for good.
  if (retrying.has(path) || entries.get(path)?.failed) {
    return;
  }
  retrying.add(path);
  const version = (entries.get(path)?.version ?? 0) + 1;
  const giveUp = version >= 2;
  entries.set(path, { thumb: null, failed: giveUp, version });
  notify(path);
  if (giveUp) {
    retrying.delete(path);
    void thumbsInvalidate(path, true);
    return;
  }
  void thumbsInvalidate(path, false).then(
    () => {
      retrying.delete(path);
      if (!eventsLive) {
        lastAsked.delete(path);
        requestThumbs([path], false);
      }
    },
    () => {
      retrying.delete(path);
    },
  );
}

let listening = false;
/** Set once a real `picture-thumbs` event arrives, meaning misses will be pushed. */
let eventsLive = false;

function ensureListener(): void {
  if (listening) {
    return;
  }
  listening = true;
  // In the browser dev bridge `listen` resolves but never fires, so this is only
  // an accelerator: replies to `thumbs_request` and the retry below still fill
  // the cache.
  void listen<ThumbHit[]>("picture-thumbs", (event) => {
    eventsLive = true;
    ingestHits(event.payload);
  }).catch(() => {
    listening = false;
  });
}

function subscribe(path: string, onChange: () => void): () => void {
  ensureListener();
  let listeners = subscribers.get(path);
  if (!listeners) {
    listeners = new Set();
    subscribers.set(path, listeners);
  }
  listeners.add(onChange);
  return () => {
    listeners.delete(onChange);
    if (listeners.size === 0) {
      subscribers.delete(path);
    }
  };
}

/**
 * Ask for tiles for the pictures that are (or are about to be) on screen.
 *
 * Fire and forget: hits land through the cache. Paths that already have a tile
 * are dropped, and a path asked about recently is left alone so a fling does
 * not turn into a request per frame.
 *
 * `replace` is true for the gallery, which owns the viewport queue, and false
 * for anything else so it cannot cancel the gallery's pending cards.
 */
export function requestThumbs(paths: string[], replace = true): void {
  ensureListener();
  const now = performance.now();
  const wanted: string[] = [];
  const seen = new Set<string>();
  for (const path of paths) {
    if (seen.has(path)) {
      continue;
    }
    seen.add(path);
    const entry = entries.get(path);
    if (entry?.thumb || entry?.failed) {
      continue;
    }
    const askedAt = lastAsked.get(path);
    if (askedAt != null && now - askedAt < REQUEST_COOLDOWN_MS) {
      continue;
    }
    wanted.push(path);
  }
  if (wanted.length === 0) {
    return;
  }
  for (const path of wanted) {
    lastAsked.set(path, now);
  }
  void thumbsRequest(wanted, replace).then(
    (hits) => {
      ingestHits(hits);
      retryMisses(wanted, replace);
    },
    () => {
      // A failed request is retried when the cooldown lapses.
      for (const path of wanted) {
        lastAsked.delete(path);
      }
    },
  );
}

/**
 * Re-ask for tiles that came back as misses.
 *
 * Rust answers a miss right away and emits `picture-thumbs` when the tile is
 * ready. Where events are inert (the browser dev bridge) nothing would arrive,
 * so poll a few times; a tile that never appears leaves the placeholder.
 */
function retryMisses(paths: string[], replace: boolean): void {
  if (eventsLive) {
    return;
  }
  const pending = paths.filter((path) => {
    const entry = entries.get(path);
    return !entry?.thumb && !entry?.failed;
  });
  if (pending.length === 0) {
    return;
  }
  const next: string[] = [];
  for (const path of pending) {
    const tries = (retries.get(path) ?? 0) + 1;
    if (tries <= MAX_RETRIES) {
      retries.set(path, tries);
      next.push(path);
    }
  }
  if (next.length === 0) {
    return;
  }
  window.setTimeout(() => {
    for (const path of next) {
      lastAsked.delete(path);
    }
    requestThumbs(next, replace);
  }, RETRY_DELAY_MS);
}

/**
 * Subscribe to one picture's tile.
 *
 * `initialThumb` comes from the search row, which is already the cached value,
 * so a warm library needs no request to paint correctly.
 */
export function useThumb(path: string, initialThumb: string | null): ThumbEntry {
  const initial = useMemo<ThumbEntry>(
    () => ({ thumb: initialThumb, failed: false, version: 0 }),
    [initialThumb],
  );
  const snapshot = useCallback(() => entries.get(path) ?? initial, [path, initial]);
  const subscribePath = useCallback((onChange: () => void) => subscribe(path, onChange), [path]);
  return useSyncExternalStore(subscribePath, snapshot, snapshot);
}

let backfillHolds = 0;
// Chained so a fast open/close cannot land `true` before `false` on the Rust
// side and leave backfill running while the viewer is up.
let backfillChain: Promise<void> = Promise.resolve();

function setBackfill(enabled: boolean): void {
  backfillChain = backfillChain.then(() => thumbsBackfill(enabled)).catch(() => {});
}

/**
 * Stop background backfill until the returned release is called.
 *
 * Counted rather than boolean so a remount (or two viewers) cannot leave
 * backfill paused; the last release turns it back on.
 */
export function holdBackfill(): () => void {
  backfillHolds += 1;
  if (backfillHolds === 1) {
    setBackfill(false);
  }
  let released = false;
  return () => {
    if (released) {
      return;
    }
    released = true;
    backfillHolds = Math.max(0, backfillHolds - 1);
    if (backfillHolds === 0) {
      setBackfill(true);
    }
  };
}