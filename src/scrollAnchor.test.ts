import { describe, expect, it } from "vitest";

import {
  anchorOffset,
  anchorScrollTop,
  captureScroll,
  drawnRow,
  drawnTop,
  itemAnchorScrollTop,
  reflowAnchor,
  restoreScroll,
  clampAnchorOffset,
} from "./scrollAnchor";

/** A stand-in for a scroller: only the three numbers the helpers read. */
function scroller(scrollTop: number, scrollHeight: number, clientHeight: number): HTMLElement {
  return { scrollTop, scrollHeight, clientHeight } as unknown as HTMLElement;
}

describe("virtualized anchors", () => {
  // A virtualizer measures in its own content space, but rows are translated
  // down by the list's pad. Capture and restore both have to agree on which
  // space they use, or every visit to a step moves the list by that pad.
  it("round-trips with the pad applied exactly once", () => {
    for (const pad of [0, 10, 24]) {
      for (const start of [0, 137, 4096]) {
        for (const top of [0, 250, 3200]) {
          const offset = anchorOffset(start, pad, top);
          expect(anchorScrollTop(drawnTop(start, pad), offset)).toBe(top);
        }
      }
    }
  });

  it("puts a row back the same distance below the top edge", () => {
    const start = 880;
    const pad = 10;
    const offset = anchorOffset(start, pad, 3000);
    const next = anchorScrollTop(drawnTop(start, pad), offset);
    expect(drawnTop(start, pad) - next).toBe(offset);
  });

  it("does not add the pad twice", () => {
    // The regression this guards: restore once took the raw virtualizer offset
    // and added the pad itself, so a list captured at 4200 came back at 4210.
    const start = 4200;
    expect(anchorScrollTop(drawnTop(start, 10), 0)).toBe(4210);
    // A row already drawn at its final position must not move at all.
    expect(anchorScrollTop(4210, 0)).toBe(4210);
  });

  it("never returns a negative scroll", () => {
    expect(anchorScrollTop(20, 900)).toBe(0);
  });
});

describe("itemAnchorScrollTop", () => {
  const items = ["first", "second", "third"];
  const keyOf = (value: string) => value;
  const missing = { key: "removed", offset: -3, index: 2, scrollTop: 620 };

  it("bounds a missing item's index at both ends of a variable-height list", () => {
    const tops = [0, 84, 202];
    expect(itemAnchorScrollTop({ ...missing, index: -1 }, items, keyOf, 1, tops)).toBe(3);
    expect(itemAnchorScrollTop({ ...missing, index: 40 }, items, keyOf, 1, tops)).toBe(205);
  });

  it("uses the saved pixel if the resolved row has no drawn top", () => {
    expect(itemAnchorScrollTop(missing, items, keyOf, 2, [10])).toBe(620);
  });
});

describe("plain scrollers", () => {
  it("captures an offset and puts it back", () => {
    const panel = scroller(640, 4000, 800);
    const anchor = captureScroll(panel);
    expect(anchor.scrollTop).toBe(640);
    panel.scrollTop = 0;
    expect(restoreScroll(panel, anchor)).toBe(true);
    expect(panel.scrollTop).toBe(640);
  });

  it("clamps to the content that is actually there", () => {
    // The panel shrank since the step was recorded, so the old offset no longer
    // exists. Restoring it must leave the panel at its end, not at 0.
    const panel = scroller(0, 1200, 800);
    expect(restoreScroll(panel, { key: "", offset: 0, index: 0, scrollTop: 2400 })).toBe(true);
    expect(panel.scrollTop).toBe(400);
  });

  it("refuses to restore into a panel with no layout", () => {
    // A hidden view reports clientHeight 0. Writing scrollTop there is silently
    // clamped to 0, so the caller has to be told to try again later.
    const hidden = scroller(0, 0, 0);
    expect(restoreScroll(hidden, { key: "", offset: 0, index: 0, scrollTop: 900 })).toBe(false);
    expect(hidden.scrollTop).toBe(0);
  });

  it("handles a null anchor and a null element", () => {
    const panel = scroller(320, 2000, 800);
    expect(restoreScroll(panel, null)).toBe(true);
    expect(panel.scrollTop).toBe(0);
    expect(restoreScroll(null, null)).toBe(false);
    expect(captureScroll(null).scrollTop).toBe(0);
  });
});

describe("reflow", () => {
  const seen = { key: "wrld_a1447383", offset: 0, index: 42, scrollTop: 6000 };

  // A reflow keeps the pixel scroll while the rows change height and count, so
  // the item at the top edge is what has to be put back, not the pixel.
  it("returns the seen anchor when the signature changes", () => {
    expect(reflowAnchor("gallery|220|1604", "gallery|400|1604", 6000, seen)).toEqual(seen);
  });

  it("returns null when the signature is unchanged", () => {
    expect(reflowAnchor("gallery|220|1604", "gallery|220|1604", 6000, seen)).toBeNull();
  });

  it("returns null at the top of the list", () => {
    expect(reflowAnchor("gallery|220|1604", "gallery|400|1604", 0, seen)).toBeNull();
  });

  it("returns null when either signature is empty", () => {
    expect(reflowAnchor("", "gallery|400|1604", 6000, seen)).toBeNull();
    expect(reflowAnchor("gallery|220|1604", "", 6000, seen)).toBeNull();
  });

  it("returns null with no seen anchor", () => {
    expect(reflowAnchor("gallery|220|1604", "gallery|400|1604", 6000, null)).toBeNull();
  });
});

describe("clampAnchorOffset", () => {
  // The offset is the pixel depth of the row at the top edge, and the behaviour
  // asked for is that it does not move when the layout does. It only has to
  // give way when the row shrank under it: a 124px depth into a 104px row puts
  // the row entirely above the edge, so the card it names is gone and the list
  // looks like it jumped to the next one.
  it("keeps a depth that still fits inside the new row", () => {
    expect(clampAnchorOffset(-66, 170, 104)).toBe(-66);
    expect(clampAnchorOffset(-104, 170, 104)).toBe(-104);
  });

  it("rescales a depth the new row cannot hold", () => {
    expect(clampAnchorOffset(-131, 170, 104)).toBeCloseTo(-80.1, 1);
  });

  it("returns the offset unchanged when the row height is unknown", () => {
    // The list has variable-height rows and no single extent to compare.
    expect(clampAnchorOffset(-124, 0, 104)).toBe(-124);
    expect(clampAnchorOffset(-124, 170, 0)).toBe(-124);
  });

  it("leaves a row that starts at or below the edge alone", () => {
    expect(clampAnchorOffset(0, 170, 104)).toBe(0);
    expect(clampAnchorOffset(12, 170, 104)).toBe(12);
  });
});

describe("drawnRow", () => {
  // The row that starts at or above the scroll offset is the one crossing the
  // top edge. Its start is a drawn position (pad included).
  it("finds the row crossing the top edge", () => {
    const tops = [10, 180, 350, 520];
    expect(drawnRow(tops, 0)).toBe(0);
    expect(drawnRow(tops, 10)).toBe(0);
    expect(drawnRow(tops, 179)).toBe(0);
    expect(drawnRow(tops, 180)).toBe(1);
    expect(drawnRow(tops, 400)).toBe(2);
    expect(drawnRow(tops, 5000)).toBe(3);
  });

  it("has no row for an empty list", () => {
    expect(drawnRow([], 6000)).toBe(-1);
  });
});
