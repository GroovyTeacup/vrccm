import { describe, expect, it } from "vitest";

import {
  captureInto,
  closeTarget,
  dismissDetail,
  createPicturesState,
  createWorldsState,
  worldPicturesState,
  galleryState,
  detailParentId,
  endGroup,
  goBack,
  goForward,
  HISTORY_LIMIT,
  jumpTo,
  latestIn,
  loadFor,
  parentOf,
  payloadOf,
  pushHistory as push,
  replaceHistory,
  sameDestination,
  startHistory,
  type EntryPayload,
  type History,
  type HistoryAnchor,
} from "./navigation";

const anchor: HistoryAnchor = { key: "wrld_a", offset: 120, index: 4, scrollTop: 480 };

function worlds(patch: Parameters<typeof createWorldsState>[0] = {}): EntryPayload {
  return { section: "worlds", state: createWorldsState(patch) };
}

function pictures(patch: Parameters<typeof createPicturesState>[0] = {}): EntryPayload {
  return { section: "pictures", state: createPicturesState(patch) };
}


function describeAll(history: History) {
  return history.entries.map((entry) => entry.label);
}

describe("snapshots", () => {
  it("keeps each step's state independent of the one it came from", () => {
    const first = worlds({ query: "park" });
    let history = startHistory(first);
    history = push(history, worlds({ query: "club" }), { outgoing: first });

    const left = history.entries[0]!;
    const right = history.entries[1]!;
    expect(left.section === "worlds" && left.state.query).toBe("park");
    expect(right.section === "worlds" && right.state.query).toBe("club");
    // Mutating one snapshot must not reach the other: they are separate objects.
    expect(left.state).not.toBe(right.state);
  });

  it("records a detail with a crumb naming what is open", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "Sunset Park" }), { parent: 0 });
    expect(history.entries[1]!.label).toBe("Sunset Park");
    expect(history.entries[1]!.parentId).toBe(0);
  });
});

describe("cursor movement", () => {
  it("bounds Back and Forward at the ends", () => {
    const history = startHistory(worlds());
    expect(goBack(history)).toBe(history);
    expect(goForward(history)).toBe(history);
    expect(goBack(push(history, worlds({ query: "a" }))).cursor).toBe(0);
  });

  it("jumps to a breadcrumb by id, and ignores an id that is gone", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ query: "a" }));
    history = push(history, worlds({ query: "b" }));
    const firstId = history.entries[0]!.id;
    expect(jumpTo(history, firstId).cursor).toBe(0);
    expect(jumpTo(history, 9999)).toBe(history);
  });
});

describe("pushHistory", () => {
  it("does not record a destination that is already on screen", () => {
    const history = startHistory(worlds({ query: "a" }));
    expect(push(history, worlds({ query: "a" }))).toBe(history);
  });

  it("keeps the forward branch when a no-op carries a live capture", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ query: "a" }));
    history = push(history, worlds({ query: "c" }));
    // Back to "a": "c" is now the forward branch, and a re-render of the same
    // destination must not throw it away.
    history = goBack(history);
    expect(history.cursor).toBe(1);
    expect(history.entries).toHaveLength(3);

    const next = push(history, worlds({ query: "a" }), {
      outgoing: worlds({ query: "a", anchor }),
    });
    expect(next).not.toBe(history);
    expect(next.entries).toHaveLength(3);
    expect(next.cursor).toBe(1);
    expect(next.entries[1]!.section === "worlds" && next.entries[1]!.state.anchor).toEqual(anchor);
    expect(next.entries[2]!.section === "worlds" && next.entries[2]!.state.query).toBe("c");
  });

  it("discards the forward branch on a real step", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ query: "a" }));
    history = push(history, worlds({ query: "b" }));
    history = goBack(history);
    expect(history.cursor).toBe(1);

    history = push(history, pictures());
    expect(history.entries).toHaveLength(3);
    expect(history.entries[2]!.section).toBe("pictures");
    expect(history.cursor).toBe(2);
  });

  it("ignores position, draft text and selection when deciding sameness", () => {
    const left = worlds({ query: "a", queryDraft: "a" });
    const right = worlds({
      query: "a",
      queryDraft: "ab",
      anchor,
      drawerScroll: 300,
      picked: ["wrld_b"],
      pickAnchor: "wrld_b",
      lastSelectedId: "wrld_b",
    });
    expect(sameDestination(left, right)).toBe(true);
  });

  it("treats a different filter as a different destination", () => {
    expect(sameDestination(worlds({ tags: ["Vibe"] }), worlds({ tags: ["Vibe", "Dark"] }))).toBe(false);
    expect(sameDestination(worlds({ favoritedOnly: true }), worlds())).toBe(false);
    expect(sameDestination(worlds({ sort: "name" }), worlds({ sort: "added" }))).toBe(false);
    expect(sameDestination(worlds({ selectedId: "a" }), worlds())).toBe(false);
    expect(sameDestination(pictures({ months: ["2026-12"] }), pictures())).toBe(false);
  });

  it("does not treat the expanded photo year as a different destination", () => {
    // The rail only shows one year's month chips at a time; the rows behind it
    // are identical, so flipping the year must not leave a second "Photos" crumb.
    expect(sameDestination(pictures({ activeYear: "2026" }), pictures({ activeYear: "2025" }))).toBe(true);
  });

  it("evicts the oldest steps beyond the limit", () => {
    let history = startHistory(worlds({ query: "0" }));
    for (let index = 1; index <= HISTORY_LIMIT + 20; index += 1) {
      history = push(history, worlds({ query: `q${index}` }));
    }
    expect(history.entries).toHaveLength(HISTORY_LIMIT);
    expect(history.cursor).toBe(HISTORY_LIMIT - 1);
    // The most recent step is still the one just recorded.
    const newest = history.entries.at(-1)!;
    expect(newest.section === "worlds" && newest.state.query).toBe(`q${HISTORY_LIMIT + 20}`);
  });
});

describe("search editing", () => {
  it("groups a typing session into one step, then starts a new one", () => {
    const base = worlds();
    let history = startHistory(base);
    history = push(history, worlds({ query: "p", queryDraft: "p" }), { merge: "search", outgoing: base });
    history = push(history, worlds({ query: "pa", queryDraft: "pa" }), { merge: "search" });
    history = push(history, worlds({ query: "par", queryDraft: "par" }), { merge: "search" });
    expect(history.entries).toHaveLength(2);
    expect(history.entries[1]!.section === "worlds" && history.entries[1]!.state.query).toBe("par");

    history = endGroup(history);
    history = push(history, worlds({ query: "park", queryDraft: "park" }), { merge: "search" });
    expect(history.entries).toHaveLength(3);
  });

  it("ends a group when the step is left, so coming back starts fresh", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ query: "a" }), { merge: "search" });
    history = push(history, pictures(), { merge: "search" });
    expect(history.entries).toHaveLength(3);

    history = goBack(history);
    // The step landed on has no live group, so a further push adds a step.
    history = push(history, worlds({ query: "ab" }), { merge: "search" });
    expect(history.entries).toHaveLength(3);
    expect(history.entries[2]!.section === "worlds" && history.entries[2]!.state.query).toBe("ab");
  });
});

describe("capture and replace", () => {
  it("writes live state into the current step without moving the cursor", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ selectedId: "wrld_a" }));
    history = captureInto(history, worlds({ selectedId: "wrld_a", drawerScroll: 260 }));
    expect(history.cursor).toBe(1);
    expect(history.entries[1]!.section === "worlds" && history.entries[1]!.state.drawerScroll).toBe(260);
  });

  it("keeps the applied query, not the half-typed draft, in the step being left", () => {
    // Typing commits on a debounce: at push time the box already holds the new
    // text. Recording it on the previous step would make a later Back look like
    // an edit and re-run the search it was stepping away from.
    let history = startHistory(worlds({ queryDraft: "par", query: "par" }));
    history = push(history, worlds({ queryDraft: "park", query: "park" }), {
      outgoing: worlds({ queryDraft: "park", query: "par" }),
      merge: "search",
    });
    const left = history.entries[0]!;
    expect(left.section === "worlds" && left.state.query).toBe("par");
    expect(left.section === "worlds" && left.state.queryDraft).toBe("par");

    history = captureInto(history, worlds({ queryDraft: "clu", query: "park" }));
    expect(history.entries[1]!.section === "worlds" && history.entries[1]!.state.queryDraft).toBe("park");
  });

  it("ignores paused searches and filters when comparing destinations", () => {
    const visited = worlds({ searchMode: "visited", visitedQuery: "lake" });
    expect(sameDestination(visited, worlds({ searchMode: "visited", visitedQuery: "lake", tags: ["music"], query: "park" }))).toBe(true);
    expect(sameDestination(worlds(), worlds({ visitedQuery: "lake" }))).toBe(true);
    expect(sameDestination(visited, worlds({ query: "lake" }))).toBe(false);
  });

  it("captures the Visited query and crumb independently of library filters", () => {
    const visited = worlds({ searchMode: "visited", query: "park", tags: ["music"], visitedQuery: "lake" });
    const history = captureInto(startHistory(visited), visited);
    const entry = history.entries[0]!;
    expect(entry.label).toBe("Visited");
    expect(entry.detail).toBe("“lake”");
    expect(entry.section === "worlds" && entry.state.queryDraft).toBe("lake");
    expect(sameDestination(visited, worlds({ searchMode: "visited", query: "park", tags: ["music"] }))).toBe(false);
  });

  it("settles a VRChat draft to the remote query that list answers", () => {
    const history = captureInto(
      startHistory(worlds({ searchMode: "vrchat" })),
      worlds({ searchMode: "vrchat", queryDraft: "nigh", remoteQuery: "night" }),
    );
    expect(history.entries[0]!.section === "worlds" && history.entries[0]!.state.queryDraft).toBe("night");
  });

  it("replaces in place and drops the parent link when the detail closes", () => {
    let history = startHistory(worlds());
    history = push(history, worlds({ selectedId: "wrld_a" }), { parent: 0 });
    history = replaceHistory(history, worlds({ selectedId: null }));
    expect(history.entries).toHaveLength(2);
    expect(history.entries[1]!.parentId).toBeNull();
    expect(history.entries[1]!.label).toBe("Worlds");
  });

  it("ignores a capture from another section", () => {
    const history = startHistory(worlds());
    expect(captureInto(history, pictures())).toBe(history);
  });
});

describe("details", () => {
  it("returns to the list a detail was opened from", () => {
    let history = startHistory(worlds({ query: "park" }));
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "A" }), { parent: 0 });
    history = push(history, worlds({ selectedId: "wrld_b", selectedName: "B" }), { parent: 0 });
    const parent = parentOf(history, history.entries[2]!);
    expect(parent?.id).toBe(0);
  });

  it("parents a replacement detail to the list, not to the detail it replaces", () => {
    // Clicking a second world while the first drawer is open replaces it. Using
    // the step on screen as the parent would chain world to world, so closing
    // would walk back through every world opened in the session.
    let history = startHistory(worlds());
    expect(detailParentId(history)).toBe(0);
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "A" }), {
      parent: detailParentId(history),
    });
    // With a drawer open, the parent is still the list step behind it.
    expect(detailParentId(history)).toBe(0);
    history = push(history, worlds({ selectedId: "wrld_b", selectedName: "B" }), {
      parent: detailParentId(history),
    });
    expect(history.entries[2]!.parentId).toBe(0);
    expect(history.entries).toHaveLength(3);
  });

  it("keeps a cross-section detail's own step as the parent", () => {
    // The photo remains the source for history navigation.
    const history = startHistory(pictures({ openPath: "D:\\Pics\\a.png" }));
    expect(detailParentId(history)).toBe(0);
  });

  it("can return to a detail in another section", () => {
    // A source link may cross sections even though dismissal cannot.
    let history = startHistory(pictures({ openPath: "D:\\Pics\\a.png", openTitle: "Sunset" }));
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "A" }), { parent: 0 });
    const parent = parentOf(history, history.entries[1]!);
    expect(parent?.id).toBe(0);
    expect(parent?.section).toBe("pictures");
  });

  it("has no parent once the linked step is gone", () => {
    const history = startHistory(worlds());
    const orphan = { ...history.entries[0]!, parentId: 99 };
    expect(parentOf(history, orphan)).toBeNull();
  });

  it("keeps the visible list position when dismissing a revisited world, unlike Back", () => {
    const original = worlds({ tags: ["Park"], anchor });
    const detail = worlds({ tags: ["Park"], selectedId: "a", anchor });
    const position = { key: "b", index: 40, offset: -25, scrollTop: 3100 };
    const live = worlds({ tags: ["Park"], selectedId: "a", anchor: position, drawerScroll: 200 });
    let history = push(startHistory(original), detail, { parent: 0 });
    history = jumpTo(push(history, pictures(), { outgoing: live }), 1);
    const closed = worlds({ tags: ["Park"], anchor: position });
    const result = dismissDetail(history, closed, live);
    expect(result.cursor).toBe(0);
    expect(result.entries[0]!.state).toEqual(closed.state);
    expect(goForward(result).entries[1]!.state).toEqual(live.state);
    expect(result.entries).toHaveLength(3);
    expect(goBack(history).entries[0]!.state).toEqual(original.state);
  });

  it("closes back to the parent, keeping the closed detail's live scroll", () => {
    // The hook captures the step being left before it jumps, so Forward must
    // land on the drawer scrolled where it was actually closed, not where it
    // was first recorded.
    let history = startHistory(worlds());
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "A" }), { parent: 0 });
    const target = closeTarget(history, worlds({ selectedId: null }));
    expect(target?.id).toBe(0);

    history = captureInto(
      history,
      worlds({ selectedId: "wrld_a", selectedName: "A", drawerScroll: 420 }),
    );
    history = jumpTo(history, target!.id);
    expect(history.cursor).toBe(0);

    history = goForward(history);
    expect(history.entries[1]!.section === "worlds" && history.entries[1]!.state.drawerScroll).toBe(420);
  });

  it("closes a world-strip photo into its gallery, while Back still reaches the world", () => {
    const world = worlds({ selectedId: "wrld_a" });
    const history = push(startHistory(world), pictures({ worldFilter: "wrld_a", openPath: "a.png" }), { parent: 0 });
    expect(closeTarget(history, pictures({ worldFilter: "wrld_a" }))).toBeNull();
    const back = goBack(history);
    expect(back.entries[back.cursor]!.state).toEqual(world.state);
  });

  it("still closes a gallery photo to the original gallery entry", () => {
    const gallery = pictures({ worldFilter: "wrld_a", anchor });
    const history = push(startHistory(gallery), pictures({ worldFilter: "wrld_a", openPath: "a.png" }), { parent: 0 });
    expect(closeTarget(history, gallery)?.id).toBe(0);
  });

  it("keeps deselection in Worlds but lets Back return to the source photo", () => {
    const photo = pictures({ openPath: "a.png", openTitle: "Sunset" });
    const history = push(startHistory(photo), worlds({ selectedId: "wrld_a", tags: ["Park"], anchor }), { parent: 0 });
    expect(closeTarget(history, worlds({ tags: ["Park"], anchor }))).toBeNull();
    const back = goBack(history);
    expect(back.entries[back.cursor]!.state).toEqual(photo.state);
  });

  it("records a close as a new step when there is no parent to return to", () => {
    const history = startHistory(worlds({ selectedId: "wrld_a", selectedName: "A" }));
    expect(closeTarget(history, worlds({ selectedId: null }))).toBeNull();
  });

  it("does not treat closing a still-open detail as a return", () => {
    // Replacing one detail with another is not a close, so it must not jump to
    // the parent the first detail was opened from.
    let history = startHistory(worlds());
    history = push(history, worlds({ selectedId: "wrld_a", selectedName: "A" }), { parent: 0 });
    expect(closeTarget(history, worlds({ selectedId: "wrld_b", selectedName: "B" }))).toBeNull();
  });
});

describe("sections", () => {
  it("opens a strip thumbnail over the same gallery as the world Pictures link", () => {
    const photo = worldPicturesState("wrld_a", "Park", "shots/a.png");
    expect(photo).toMatchObject({ openPath: "shots/a.png", worldFilter: "wrld_a", worldFilterName: "Park", months: [], query: "" });
    expect(galleryState(photo)).toEqual({ ...worldPicturesState("wrld_a", "Park"), lastPath: "shots/a.png" });
  });

  it("reveals the gallery without changing the photo saved for Forward", () => {
    const photo = createPicturesState({ openPath: "a.png", openTitle: "Park", detailScroll: 99, externalOpen: true, anchor, months: ["2026-12"] });
    expect(galleryState(photo)).toMatchObject({ openPath: null, openTitle: null, detailScroll: 0, externalOpen: false, anchor, months: ["2026-12"] });
    expect(photo.openPath).toBe("a.png");
  });

  it("resumes the nearest step behind the cursor", () => {
    let history = startHistory(worlds({ query: "mine" }));
    history = push(history, pictures({ query: "sunset" }));
    const latest = latestIn(history, "worlds");
    expect(latest?.section === "worlds" && latest.state.query).toBe("mine");
  });

  it("falls through to a step ahead when the branch never visited the section", () => {
    let history = startHistory(pictures({ query: "sunset" }));
    history = push(history, worlds());
    history = goBack(history);
    const latest = latestIn(history, "worlds");
    expect(latest).not.toBeNull();
    expect(payloadOf(latest!).section).toBe("worlds");
  });

  it("picks the newest step ahead, not the first one the section ever had", () => {
    // The section only exists in the forward branch, so resuming it must land
    // on the context it was last used in. Scanning forward from the cursor
    // would return the initial state instead of the filtered list.
    let history = startHistory(pictures());
    history = push(history, worlds());
    history = push(history, worlds({ query: "park" }));
    history = push(history, pictures({ query: "sunset" }));
    // Cursor sits on the last pictures step; picture the user browsed back
    // before any of the world steps so both world steps are ahead.
    history = jumpTo(history, history.entries[0]!.id);
    const latest = latestIn(history, "worlds");
    expect(latest?.section === "worlds" && latest.state.query).toBe("park");
  });

  it("starts a fresh section from its defaults", () => {
    const fresh = loadFor("settings");
    expect(fresh.section).toBe("settings");
    expect(describeAll(startHistory())).toEqual(["Worlds"]);
  });
});

describe("crumbs", () => {
  it("describes a filtered list and a world gallery", () => {
    const list = worlds({ query: "park", tags: ["Vibe"], neverVisited: true });
    let history = startHistory(list);
    expect(history.entries[0]!.label).toBe("Worlds");
    expect(history.entries[0]!.detail).toBe("“park” · Vibe · Unvisited");

    history = push(history, pictures({ worldFilter: "wrld_a", worldFilterName: "World A" }));
    expect(history.entries[1]!.label).toBe("Photos");
    expect(history.entries[1]!.detail).toBe("World A");
  });

  it("says what makes one photo filter different from the next", () => {
    // Three photo steps that would otherwise all read "Photos" and tell the
    // user nothing about what changed between them.
    expect(startHistory(pictures({ months: ["2026-12"] })).entries[0]!.detail).toBe("December 2026");
    const filtered = startHistory(
      pictures({ showWithoutMetadata: true, showStickers: true, sort: "file" }),
    );
    expect(filtered.entries[0]!.detail).toBe("No metadata · Stickers · By file name");
    expect(startHistory(pictures()).entries[0]!.detail).toBeNull();
  });

  it("names a non-default world sort and its extra filters", () => {
    const sorted = startHistory(worlds({ sort: "timespent", platforms: ["standalonewindows"], exclude: ["quest"] }));
    expect(sorted.entries[0]!.detail).toBe("standalonewindows · Time spent by me · 1 excluded");
  });

  it("names an open photo with its file name as the detail", () => {
    const history = startHistory(
      pictures({ openPath: "D:\\Pics\\VRChat\\shot.png", openTitle: "Sunset Park" }),
    );
    expect(history.entries[0]!.label).toBe("Sunset Park");
    expect(history.entries[0]!.detail).toBe("shot.png");
  });
});
