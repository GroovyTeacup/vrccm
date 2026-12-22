import type { HistoryAnchor } from "./navigation";

/**
 * Scroll capture and restore for a plain scroller (a drawer or panel).
 *
 * Lists with their own virtualizer capture by item identity instead; this is
 * for the surfaces where a pixel offset is the whole truth. A hidden view
 * clamps `scrollTop` to 0, so a restore that is asked for while the panel is
 * not on screen is retried by the caller once it is.
 */
export function captureScroll(element: HTMLElement | null): HistoryAnchor {
  return { key: "", offset: 0, index: 0, scrollTop: element?.scrollTop ?? 0 };
}

/**
 * Put a panel back where it was. Returns false when the element has no layout
 * yet (a hidden view), which means the restore needs to happen again later.
 */
export function restoreScroll(element: HTMLElement | null, anchor: HistoryAnchor | null): boolean {
  if (!element) {
    return false;
  }
  if (element.clientHeight <= 0) {
    return false;
  }
  const max = Math.max(0, element.scrollHeight - element.clientHeight);
  element.scrollTop = Math.min(max, Math.max(0, anchor?.scrollTop ?? 0));
  return true;
}

/**
 * Where a virtualizer row is actually drawn.
 *
 * A virtualizer measures in its own content space, but the row is translated
 * down by the list's pad. `scrollTop` and the user's eye see the drawn position,
 * so every anchor calculation starts from this rather than from the raw offset.
 */
export function drawnTop(itemStart: number, pad: number): number {
  return itemStart + pad;
}

/**
 * The saved distance from the top of the viewport for a drawn row.
 *
 * Paired with `anchorScrollTop` below, this round-trips exactly. It once did
 * not: capture measured from the raw virtualizer offset while restore went
 * through the drawn one, so the two differed by the pad and every visit to a
 * step nudged the list another 10px down.
 */
export function anchorOffset(itemStart: number, pad: number, scrollTop: number): number {
  return drawnTop(itemStart, pad) - scrollTop;
}

/**
 * Where a scroller must sit to draw `top` the saved `offset` below its edge.
 *
 * `top` is a drawn position — already including any pad. Adding one here as
 * well would double it, which is exactly the bug documented above.
 */
export function anchorScrollTop(top: number, offset: number): number {
  return Math.max(0, top - offset);
}

/** A world anchor records an item index, not a row in the old column layout. */
export function itemAnchorScrollTop<T>(
  anchor: HistoryAnchor,
  items: readonly T[],
  keyOf: (item: T) => string,
  columns: number,
  tops: readonly number[],
): number {
  // Empty captures and TOP_ANCHOR have no item. In particular, the top of
  // the gallery is pixel zero, not the first card's padded top.
  if (!items.length || (!anchor.key && anchor.index === 0)) {
    return anchor.scrollTop;
  }
  const match = anchor.key ? items.findIndex((item) => keyOf(item) === anchor.key) : -1;
  const index = match >= 0 ? match : Math.max(0, Math.min(anchor.index, items.length - 1));
  const top = tops[Math.floor(index / columns)];
  return top === undefined ? anchor.scrollTop : anchorScrollTop(top, anchor.offset);
}

/**
 * The item to put back after a reflow, or null when nothing moved.
 *
 * A reflow (a size change, a resize, a layout switch) leaves the browser with
 * the pixel `scrollTop` it had while the rows underneath become a different
 * height and count, so a different item ends up at the top edge. The signature
 * says which layout the drawn rows came from; when it changed, the answer is
 * the item that was actually at the top, not the pixel. An empty signature is
 * a view with no layout at all (hidden), which is not a reflow.
 */
export function reflowAnchor(
  previous: string,
  next: string,
  scrollTop: number,
  seen: HistoryAnchor | null,
): HistoryAnchor | null {
  if (!previous || !next || previous === next) {
    return null;
  }
  if (scrollTop <= 0 || !seen) {
    return null;
  }
  return seen;
}

/**
 * The saved offset, kept exactly unless it would hide the item.
 *
 * The offset is the pixel depth of the row at the top edge, and the asked-for
 * behaviour is that this pixel does not move when the layout does. It only has
 * to give way when the row shrank under it: a 124px depth into a 104px row puts
 * the whole row above the edge, so the item it names is gone and the list looks
 * like it jumped to the next one. There the same *fraction* of the row is kept
 * instead. `previous` or `next` of 0 is a layout without one row height to
 * compare (the variable-height list), where the pixel is kept as it was.
 */
export function clampAnchorOffset(offset: number, previous: number, next: number): number {
  if (offset >= 0 || next <= 0 || offset >= -next) {
    return offset;
  }
  if (previous <= 0) {
    return offset;
  }
  return offset * (next / previous);
}

/**
 * The row crossing the top edge, as an index into `tops`.
 *
 * `tops` holds the drawn top of every row, pad included, so this is the last
 * row that starts at or above the scroll offset. Read arithmetically rather
 * than from the virtualizer on purpose: inside a scroll listener the
 * virtualizer's drawn range still describes the tick before the one being
 * handled, so a fling or a jump would capture an empty anchor and replay the
 * jump the anchor exists to prevent.
 */
export function drawnRow(tops: readonly number[], scrollTop: number): number {
  if (tops.length === 0) {
    return -1;
  }
  let low = 0;
  let high = tops.length - 1;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (tops[middle]! <= scrollTop) {
      low = middle;
    } else {
      high = middle - 1;
    }
  }
  return low;
}
