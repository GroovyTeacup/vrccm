import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { World } from "./types";

export type WorldSelection = {
  /** World ids currently selected. */
  selected: Set<string>;
  /** The id a shift-click ranges from. */
  anchorId: string | null;
  /** Whether anything is selected. */
  active: boolean;
  toggle: (id: string) => void;
  selectRange: (id: string) => void;
  selectAll: () => void;
  clear: () => void;
  /** Replace the selection wholesale, e.g. when history restores a step. */
  restore: (ids: Iterable<string>, anchorId: string | null) => void;
};

/**
 * Multi-selection for the world library.
 *
 * Ranges follow the order of `worlds`, not the DOM, because the list layout
 * renders through a virtualizer that mounts only the visible rows.
 *
 * The selection is pruned whenever the filter result changes. A bulk action must
 * only touch rows the user can see, so the count in the action bar always
 * describes the visible list. A history restore passes `prune: false` until the
 * rows it describes have actually arrived, because pruning against the previous
 * filter's rows would empty the selection that step was about to restore.
 */
export function useWorldSelection(worlds: World[], prune = true): WorldSelection {
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [anchorId, setAnchorId] = useState<string | null>(null);

  // Read the current order inside callbacks without giving them a new identity
  // on every keystroke in the search box.
  const orderRef = useRef<string[]>([]);
  orderRef.current = worlds.map((world) => world.id);

  useEffect(() => {
    if (!prune) {
      return;
    }
    setSelected((current) => {
      if (current.size === 0) {
        return current;
      }
      const live = new Set(worlds.map((world) => world.id));
      const next = new Set([...current].filter((id) => live.has(id)));
      return next.size === current.size ? current : next;
    });
  }, [worlds, prune]);

  const toggle = useCallback((id: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
    setAnchorId(id);
  }, []);

  const selectRange = useCallback(
    (id: string) => {
      setSelected((current) => {
        const order = orderRef.current;
        const to = order.indexOf(id);
        if (to < 0) {
          return current;
        }
        const from = anchorId ? order.indexOf(anchorId) : -1;
        const next = new Set(current);
        if (from < 0) {
          next.add(id);
          return next;
        }
        const start = Math.min(from, to);
        const end = Math.max(from, to);
        for (let index = start; index <= end; index += 1) {
          next.add(order[index]);
        }
        return next;
      });
    },
    [anchorId],
  );

  const selectAll = useCallback(() => {
    setSelected(new Set(orderRef.current));
    setAnchorId(orderRef.current[0] ?? null);
  }, []);

  const clear = useCallback(() => {
    setSelected(new Set());
    setAnchorId(null);
  }, []);

  const restore = useCallback((ids: Iterable<string>, anchor: string | null) => {
    const next = new Set(ids);
    setSelected((current) => {
      if (current.size === next.size && [...next].every((id) => current.has(id))) {
        return current;
      }
      return next;
    });
    setAnchorId(next.size === 0 ? null : anchor);
  }, []);

  return useMemo(
    () => ({
      selected,
      anchorId,
      active: selected.size > 0,
      toggle,
      selectRange,
      selectAll,
      clear,
      restore,
    }),
    [selected, anchorId, toggle, selectRange, selectAll, clear, restore],
  );
}
