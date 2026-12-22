/**
 * A small bounded cache for this session.
 *
 * History restores a step's context, not its data: the library rows are always
 * current, but VRChat search pages and world previews are remote and expensive.
 * Caching them here means going Back to a remote search shows the page you
 * actually saw, without a refetch, and without growing forever — the oldest
 * entry is dropped once the cache is full.
 */
export type SessionCache<T> = {
  get: (key: string) => T | undefined;
  set: (key: string, value: T) => void;
  delete: (key: string) => void;
  clear: () => void;
};

export function createSessionCache<T>(limit = 12): SessionCache<T> {
  const entries = new Map<string, T>();
  return {
    get(key) {
      // Re-inserting keeps the entry at the young end, so the limit evicts
      // what has genuinely not been looked at.
      const value = entries.get(key);
      if (value === undefined) {
        return undefined;
      }
      entries.delete(key);
      entries.set(key, value);
      return value;
    },
    set(key, value) {
      entries.delete(key);
      entries.set(key, value);
      while (entries.size > limit) {
        const oldest = entries.keys().next();
        if (oldest.done) {
          break;
        }
        entries.delete(oldest.value);
      }
    },
    delete(key) {
      entries.delete(key);
    },
    clear() {
      entries.clear();
    },
  };
}
