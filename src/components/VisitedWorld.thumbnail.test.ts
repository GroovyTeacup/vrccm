import { act, createElement, type ComponentProps, type ReactElement, type RefObject } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";
import type { RecentVisit } from "../types";
import { Thumb } from "./Thumb";
import { VisitedWorld } from "./VisitedWorld";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(), convertFileSrc: (path: string) => `asset://${path}` }));
const worldThumbnail = vi.mocked(invoke);

const visit: RecentVisit = {
  worldId: "wrld_00000000-0000-4000-8000-000000000001", worldName: "Fixture", lastAt: "", count: 1,
  inLibrary: true, thumbnailPath: "old.jpg", thumbnailImageUrl: "https://example.invalid/thumb", totalMs: 0, photoCount: 0,
};
let root: Root;
let image: { src?: string; onError(): void };
let visibility: Set<(visible: boolean) => void>;

// Mount both components' hooks and exercise the passed props without loading assets.
function ImageProbe(props: ComponentProps<typeof Thumb>) {
  image = Thumb(props).props;
  return null;
}

function CardProbe({ row }: { row: RecentVisit }) {
  const card = VisitedWorld({
    visit: row, style: {}, selected: false, adding: false,
    onSelect() {}, onOpenInGame() {}, onAdd() {},
  });
  const ref: RefObject<HTMLDivElement | null> = card.props.ref;
  ref.current ??= {} as HTMLDivElement;
  const thumb: ReactElement<ComponentProps<typeof Thumb>> = card.props.children[0].props.children[0];
  return createElement(ImageProbe, { ...thumb.props, key: thumb.key });
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("window", Object.assign(new EventTarget(), { HTMLIFrameElement: class {} }));
  const ownerDocument = { nodeType: 9, defaultView: window, addEventListener() {} };
  root = createRoot({ nodeType: 1, tagName: "DIV", ownerDocument, addEventListener() {} } as unknown as Element);
  visibility = new Set();
  vi.stubGlobal("IntersectionObserver", class {
    constructor(private callback: (entries: { isIntersecting: boolean }[]) => void) {}
    notify = (visible: boolean) => this.callback([{ isIntersecting: visible }]);
    observe() { visibility.add(this.notify); }
    disconnect() { visibility.delete(this.notify); }
  });
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

const render = (patch: Partial<RecentVisit> = {}) =>
  act(async () => root.render(createElement(CardProbe, { row: { ...visit, ...patch } })));
const visible = (value: boolean) => act(async () => { for (const notify of visibility) notify(value); });
const fail = () => act(async () => image.onError());

it.each(["new.png", "old.jpg"])("resolves a failed saved path once when visible, including %s", async (result) => {
  worldThumbnail.mockResolvedValue(result);
  await render();
  await visible(true);
  expect(image.src).toBe("asset://old.jpg");
  expect(worldThumbnail).not.toHaveBeenCalled();
  await fail();
  expect(image.src).toBe(visit.thumbnailImageUrl);
  await visible(false);
  expect(worldThumbnail).not.toHaveBeenCalled();
  await visible(true);
  expect(worldThumbnail).toHaveBeenCalledWith("world_thumbnail", { id: visit.worldId, repair: true });
  expect(image.src).toBe(`asset://${result}`);
  await fail();
  expect(image.src).toBe(visit.thumbnailImageUrl);
  await fail();
  await render();
  await visible(false);
  await visible(true);
  expect(image.src).toBeUndefined();
  expect(worldThumbnail).toHaveBeenCalledTimes(1);
});

it("keeps the remote fallback and does not loop after a failed repair", async () => {
  worldThumbnail.mockRejectedValue(new Error("offline"));
  await render();
  await fail();
  await visible(true);
  await visible(false);
  await visible(true);
  expect(worldThumbnail).toHaveBeenCalledTimes(1);
  expect(image.src).toBe(visit.thumbnailImageUrl);
});

it("discards an outstanding repair when the visit changes", async () => {
  let complete!: (path: string) => void;
  worldThumbnail.mockReturnValueOnce(new Promise<string>((resolve) => { complete = resolve; }));
  await render();
  await fail();
  await visible(true);
  expect(worldThumbnail).toHaveBeenCalledTimes(1);
  await render({ worldId: "wrld_00000000-0000-4000-8000-000000000002", thumbnailPath: "other.jpg" });
  await act(async () => complete("late.jpg"));
  expect(image.src).toBe("asset://other.jpg");
});

it("skips a queued repair that left the viewport without consuming its one attempt", async () => {
  let release!: (path: string | null) => void;
  const first = new Promise<string | null>((resolve) => { release = resolve; });
  worldThumbnail.mockReturnValueOnce(first).mockResolvedValueOnce("fixed.png");
  const other = { ...visit, worldId: "wrld_00000000-0000-4000-8000-000000000002" };
  try {
    await render();
    await fail();
    await visible(true);
    expect(worldThumbnail).toHaveBeenCalledTimes(1);
    await render(other);
    await fail();
    await visible(true);
    expect(worldThumbnail).toHaveBeenCalledTimes(1);
    await visible(false);
    await act(async () => release(null));
    expect(worldThumbnail).toHaveBeenCalledTimes(1);
    await visible(true);
    expect(worldThumbnail).toHaveBeenLastCalledWith("world_thumbnail", { id: other.worldId, repair: true });
    expect(image.src).toBe("asset://fixed.png");
  } finally {
    release(null);
  }
});

it("still retries an ordinary visible miss on re-entry, but not an invalid key", async () => {
  worldThumbnail.mockResolvedValueOnce(null).mockResolvedValueOnce("found.png");
  const missing = { thumbnailPath: null, thumbnailImageUrl: null };
  await render({ ...missing, worldId: "bad-key" });
  await visible(true);
  expect(worldThumbnail).not.toHaveBeenCalled();
  await render(missing);
  await visible(true);
  expect(image.src).toBeUndefined();
  await visible(false);
  await visible(true);
  expect(image.src).toBe("asset://found.png");
  expect(worldThumbnail).toHaveBeenLastCalledWith("world_thumbnail", { id: visit.worldId });
  expect(worldThumbnail).toHaveBeenCalledTimes(2);
});
