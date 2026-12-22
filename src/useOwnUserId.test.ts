import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({ ownUserId: vi.fn() }));

import { ownUserId } from "./api";
import { loadOwnUserId, resetOwnUserId, subscribeOwnUserId } from "./useOwnUserId";

const mockedOwnUserId = vi.mocked(ownUserId);

describe("own user id cache", () => {
  afterEach(() => {
    resetOwnUserId();
    vi.useRealTimers();
    mockedOwnUserId.mockReset();
    vi.restoreAllMocks();
  });

  it("wakes mounted consumers and reloads after reset", async () => {
    mockedOwnUserId.mockResolvedValueOnce("usr_first").mockResolvedValueOnce("usr_second");
    const listener = vi.fn();
    const unsubscribe = subscribeOwnUserId(listener);

    expect(await loadOwnUserId()).toBe("usr_first");
    expect(await loadOwnUserId()).toBe("usr_first");
    expect(mockedOwnUserId).toHaveBeenCalledTimes(1);

    resetOwnUserId();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(await loadOwnUserId()).toBe("usr_second");
    expect(mockedOwnUserId).toHaveBeenCalledTimes(2);

    unsubscribe();
    resetOwnUserId();
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("does not return a superseded success to a pending caller", async () => {
    let complete!: (value: string) => void;
    mockedOwnUserId.mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }));
    const stale = loadOwnUserId();
    resetOwnUserId();
    complete("usr_stale");
    expect(await stale).toBe("");
  });

  it.each(["", "usr_log"])("rechecks a possible fallback (%s) without credential notifications", async (fallback) => {
    vi.useFakeTimers();
    mockedOwnUserId.mockResolvedValueOnce(fallback).mockResolvedValueOnce("usr_account");
    const listener = vi.fn();
    const unsubscribe = subscribeOwnUserId(listener);
    try {
      expect(await loadOwnUserId()).toBe(fallback);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(await loadOwnUserId()).toBe(fallback);
      expect(mockedOwnUserId).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(await loadOwnUserId()).toBe("usr_account");
      expect(mockedOwnUserId).toHaveBeenCalledTimes(2);
      expect(listener).not.toHaveBeenCalled();
    } finally {
      unsubscribe();
    }
  });

  it("does not let an older failed lookup clear a newer cached one", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    let rejectFirst: (reason?: unknown) => void = () => {};
    const first = new Promise<string>((_, reject) => {
      rejectFirst = reject;
    });
    mockedOwnUserId.mockReturnValueOnce(first).mockResolvedValueOnce("usr_new");

    const stale = loadOwnUserId();
    resetOwnUserId();
    expect(await loadOwnUserId()).toBe("usr_new");

    rejectFirst(new Error("offline"));
    await stale;
    expect(await loadOwnUserId()).toBe("usr_new");
    expect(mockedOwnUserId).toHaveBeenCalledTimes(2);
    expect(error).toHaveBeenCalledTimes(1);
  });
});
