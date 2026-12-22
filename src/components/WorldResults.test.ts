import { act, createElement, createRef, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { TOP_ANCHOR } from "../navigation";
import { WorldResults, type WorldResultsHandle } from "./WorldResults";

// Keep the component's real effects, geometry and imperative handle. No cards
// need to be mounted to restore an offscreen item.
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: () => ({ getVirtualItems: () => [], getTotalSize: () => 0, measure() {}, scrollToIndex() {} }),
}));

const worlds = Array.from({ length: 11 }, (_, i) => ({
  worldId: `item-${i}`, worldName: "Test", lastAt: "", count: 1, inLibrary: false,
  thumbnailPath: null, thumbnailImageUrl: null, totalMs: 0, photoCount: 0,
}));
const anchor = { key: "item-7", index: 7, offset: -7, scrollTop: 49 };
const ref = createRef<WorldResultsHandle>();
const frames = new Map<number, FrameRequestCallback>();
let root: Root;
let props: ComponentProps<typeof WorldResults>;
const list = Object.assign(new EventTarget(), {
  clientWidth: 520, clientHeight: 80, scrollHeight: 170, scrollTop: 0,
});

beforeEach(() => {
  let id = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("window", Object.assign(new EventTarget(), {
    HTMLIFrameElement: class {},
    requestAnimationFrame(callback: FrameRequestCallback) { frames.set(++id, callback); return id; },
    cancelAnimationFrame(frame: number) { frames.delete(frame); },
  }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("Element", class {});
  vi.stubGlobal("HTMLElement", class {});
  const ownerDocument = {
    nodeType: 9, defaultView: window, addEventListener() {}, querySelector: () => null,
    createElement: () => ({ style: {}, setAttribute() {} }),
  };
  vi.stubGlobal("document", ownerDocument);
  vi.stubGlobal("getComputedStyle", () => ({ overflowY: "auto" }));
  root = createRoot({
    nodeType: 1, tagName: "DIV", ownerDocument, addEventListener() {}, appendChild() {}, removeChild() {},
  } as unknown as Element);
  Object.assign(list, { clientWidth: 520, clientHeight: 80, scrollHeight: 170, scrollTop: 0 });
  props = {
    ref, scrollRef: { current: list as unknown as HTMLDivElement }, worlds, layout: "list", cardSize: 150, active: true,
    addingId: null, selectedId: null, lastSelectedId: null, picked: new Set(), busyIds: new Set(), paletteId: null,
    paletteControls: "", onAdd() {}, onSelect() {}, onFilterAuthor() {}, onFilterTag() {}, onOpenInGame() {},
    onFavorite() {}, onEditTags() {}, onContextMenu() {},
  };
});

afterEach(async () => {
  await act(async () => root.unmount());
  frames.clear();
  vi.unstubAllGlobals();
});

async function render(patch: Partial<typeof props> = {}) {
  props = { ...props, ...patch };
  await act(async () => root.render(createElement(WorldResults, props)));
}

function grow() {
  list.scrollHeight = 1100;
  for (const [id, callback] of [...frames]) {
    frames.delete(id);
    callback(performance.now());
  }
}

it.each([
  ["wheel", () => list.dispatchEvent(Object.assign(new Event("wheel"), { deltaY: 50 }))],
  ["touch pan", () => list.dispatchEvent(new Event("touchmove"))],
  ["scrollbar press", () => list.dispatchEvent(Object.assign(new Event("pointerdown"), { offsetX: 524, button: 0 }))],
  ["page key", () => window.dispatchEvent(Object.assign(new Event("keydown"), { key: "PageDown" }))],
  ["selection", () => ref.current!.scrollToWorld(1)],
  ["scroll without a pointer event", () => { list.scrollTop = 62; list.dispatchEvent(new Event("scroll")); }],
] as const)("a newer %s supersedes both frame and layout retries", async (_, input) => {
  await render();
  ref.current!.restoreAnchor(anchor);
  expect(frames.size).toBe(1);
  input();
  expect(frames.size).toBe(0);
  const position = list.scrollTop;
  grow();
  await render({ worlds: [...worlds] });
  expect(list.scrollTop).toBe(position);
  expect(frames.size).toBe(0);
});

it("ignores a scroll already in flight when the restore began", async () => {
  await render();
  list.scrollTop = 62;
  ref.current!.restoreAnchor(anchor);
  list.dispatchEvent(new Event("scroll"));
  grow();
  expect(list.scrollTop).toBe(595);
});

it("respects a scrollbar move before its scroll event reaches the pending frame", async () => {
  await render();
  ref.current!.restoreAnchor(anchor);
  list.scrollTop = 62;
  grow();
  expect(list.scrollTop).toBe(62);
});

it("does not mistake a delayed write echo or an unrelated key for newer intent", async () => {
  await render();
  ref.current!.restoreAnchor({ ...anchor, key: "item-1", offset: 0 });
  expect(list.scrollTop).toBe(84);
  ref.current!.restoreAnchor(anchor);
  list.dispatchEvent(new Event("scroll"));
  window.dispatchEvent(Object.assign(new Event("keydown"), { key: "f" }));
  window.dispatchEvent(Object.assign(new Event("keydown"), { key: "PageDown", ctrlKey: true }));
  list.dispatchEvent(Object.assign(new Event("pointerdown"), { offsetX: 33, button: 0 }));
  grow();
  expect(list.scrollTop).toBe(595);
});

it.each(["clientHeight", "clientWidth"] as const)("ignores a hidden %s clamp and retries when visible", async (dimension) => {
  await render();
  ref.current!.restoreAnchor(anchor);
  list[dimension] = 0;
  list.dispatchEvent(new Event("scroll"));
  list.dispatchEvent(new Event("wheel"));
  grow();
  expect(list.scrollTop).toBe(0);
  list[dimension] = dimension === "clientWidth" ? 520 : 80;
  await render({ worlds: [...worlds] });
  expect(list.scrollTop).toBe(595);
});

it("prefers the live ID, then clamps the saved item before converting to the current gallery row", async () => {
  list.scrollHeight = 1100;
  await render({ layout: "gallery" });
  // Three cards per row, 10px inset, 110px stride. The old pixel is unrelated.
  expect(ref.current!.columns()).toBe(3);
  ref.current!.restoreAnchor({ ...anchor, key: "item-4" });
  expect(list.scrollTop).toBe(127);
  ref.current!.restoreAnchor({ ...anchor, key: "gone" });
  expect(list.scrollTop).toBe(237);
  ref.current!.restoreAnchor({ ...anchor, key: "gone", index: 99 });
  expect(list.scrollTop).toBe(347);
  ref.current!.restoreAnchor(TOP_ANCHOR);
  expect(list.scrollTop).toBe(0);
});

it("uses the saved list index for a removed world and pixels only without rows", async () => {
  list.scrollHeight = 1100;
  await render();
  ref.current!.restoreAnchor({ ...anchor, key: "gone" });
  expect(list.scrollTop).toBe(595);
  await render({ worlds: [] });
  ref.current!.restoreAnchor(anchor);
  expect(list.scrollTop).toBe(49);
});

it("keeps the watched item across repacks even when a scroll echo names another row leader", async () => {
  list.scrollHeight = 1100;
  await render({ layout: "gallery" });
  list.scrollTop = 237;
  list.dispatchEvent(new Event("scroll"));
  expect(ref.current!.captureAnchor().index).toBe(6);
  await render({ cardSize: 110 });
  expect(ref.current!.captureAnchor().index).toBe(4);
  list.dispatchEvent(new Event("scroll"));
  await render({ cardSize: 150 });
  expect(list.scrollTop).toBe(237);
});
