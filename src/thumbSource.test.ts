import { act, createElement, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import { Thumb } from "./components/Thumb";

import { worldThumbSource } from "./thumbSource";

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (path: string) => `asset://${path}` }));

describe("world thumbnail sources", () => {
  it("prefers the local cache and falls back to the remote image once", () => {
    expect(worldThumbSource("local", "remote", null, null)).toBe("local");
    expect(worldThumbSource("local", "remote", "local", null)).toBe("remote");
    expect(worldThumbSource("local", "remote", "local", "remote")).toBe("");
    expect(worldThumbSource("local", "remote", "old-local", null)).toBe("local");
    expect(worldThumbSource("", "remote", null, null)).toBe("remote");
    expect(worldThumbSource("", "", null, null)).toBe("");
  });

  it.each(["refresh", "reconnect"])("retries the same paths once after %s on a mounted card", async (retry) => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.stubGlobal("window", Object.assign(new EventTarget(), { HTMLIFrameElement: class {} }));
    const ownerDocument = { nodeType: 9, defaultView: window, addEventListener() {} };
    const root = createRoot({ nodeType: 1, tagName: "DIV", ownerDocument, addEventListener() {} } as unknown as Element);
    const world = {
      id: "fixture", name: "Test", thumbnailPath: "tile.png", thumbnailImageUrl: "https://example.invalid/tile",
      lastRefreshedAt: "2026-01-01T00:00:00Z",
    };
    // Exercise the mounted hooks and error handlers without loading any images.
    let image!: { src?: string; onError(): void };
    function Probe(props: ComponentProps<typeof Thumb>) {
      image = Thumb(props).props;
      return null;
    }
    const render = () => act(async () => root.render(createElement(Probe, { world: { ...world } })));
    try {
      await render();
      expect(image.src).toBe("asset://tile.png");
      await act(async () => image.onError());
      expect(image.src).toBe(world.thumbnailImageUrl);
      await act(async () => image.onError());
      await render();
      expect(image.src).toBeUndefined();
      if (retry === "refresh") {
        world.lastRefreshedAt = "2026-01-01T00:01:00Z";
        await render();
      } else {
        await act(async () => { window.dispatchEvent(new Event("online")); });
      }
      expect(image.src).toBe("asset://tile.png");
      await act(async () => image.onError());
      expect(image.src).toBe(world.thumbnailImageUrl);
      await act(async () => image.onError());
      expect(image.src).toBeUndefined();
    } finally {
      await act(async () => root.unmount());
      vi.unstubAllGlobals();
    }
  });
});
