import type { PictureSort, SearchArgs, SortKey, VisitSort } from "./types";

/**
 * Universal browsing history.
 *
 * A step is not just a section: it is the whole browsing context — the filters,
 * the open detail, and where the list was scrolled to. That is what makes a
 * journey reversible in both directions (filtered photos to a world, then to
 * that world's photos, and back again) without the destination overwriting the
 * place it was opened from.
 *
 * Everything here is pure, so the rules can be tested without a DOM. The React
 * glue lives in `useNavigation`, and the views register how to read their live
 * state so a step being left records where it actually was.
 */

export type Section = "worlds" | "pictures" | "settings";

export type SearchMode = "library" | "visited" | "vrchat";

/**
 * Where a list was left.
 *
 * `key` is the identity of the first item actually on screen, so a restore
 * survives a resize that repacks a gallery. `index` and `scrollTop` are the
 * fallbacks for when that item is gone, and the whole truth for a plain
 * scroller such as the world drawer.
 */
export type HistoryAnchor = {
  /** A world id or a picture path. Empty when the list was empty. */
  key: string;
  /** The item's top relative to the top of the scroller, in pixels. */
  offset: number;
  /** Row index of that item, used when the key is absent. */
  index: number;
  scrollTop: number;
};

export type WorldsState = {
  searchMode: SearchMode;
  queryDraft: string;
  query: string;
  remoteQuery: string;
  visitedQuery: string;
  visitSort: VisitSort;
  tags: string[];
  platforms: string[];
  releaseStatuses: string[];
  favoritedOnly: boolean;
  neverVisited: boolean;
  untagged: boolean;
  exclude: string[];
  authorId: string;
  authorName: string;
  sort: SortKey;
  sortDesc: boolean;
  selectedId: string | null;
  /** The open world's name, for the crumb. A label hint, not identity. */
  selectedName: string | null;
  /** Set when the open world is a VRChat search preview, not a library row. */
  previewId: string | null;
  lastSelectedId: string | null;
  picked: string[];
  pickAnchor: string | null;
  anchor: HistoryAnchor | null;
  drawerScroll: number;
};

export type PicturesState = {
  queryDraft: string;
  query: string;
  sort: PictureSort;
  worldFilter: string | null;
  worldFilterName: string;
  months: string[];
  activeYear: string;
  showWithoutMetadata: boolean;
  showStickers: boolean;
  favoritedOnly: boolean;
  openPath: string | null;
  /** The open picture's world or file name, for the crumb. */
  openTitle: string | null;
  lastPath: string | null;
  /** Opened from outside the gallery, so it may not be in the results. */
  externalOpen: boolean;
  anchor: HistoryAnchor | null;
  detailScroll: number;
};

export type SettingsState = {
  scrollTop: number;
};

export type EntryPayload =
  | { section: "worlds"; state: WorldsState }
  | { section: "pictures"; state: PicturesState }
  | { section: "settings"; state: SettingsState };

export type HistoryEntry = EntryPayload & {
  /** Stable across replacements, so breadcrumbs can target it. */
  id: number;
  /** The crumb's main text: the section, or the thing that is open. */
  label: string;
  /** A dimmer second half of the crumb, when the label alone is ambiguous. */
  detail: string | null;
  /**
   * The list step an open detail was opened from. Closing the detail returns
   * there rather than blindly stepping back, so stepping through photos and
   * then closing lands on the gallery instead of the previous photo.
   */
  parentId: number | null;
  /**
   * Consecutive commits sharing a key stay one step, so a search edit is one
   * step rather than one per keystroke. Cleared when the step is left.
   */
  merge: string | null;
};

export type History = {
  entries: HistoryEntry[];
  cursor: number;
  nextId: number;
};

/** How many steps are kept. The oldest fall off the front. */
export const HISTORY_LIMIT = 100;

/** A step that starts its list at the top, as a changed filter should. */
export const TOP_ANCHOR: HistoryAnchor = { key: "", offset: 0, index: 0, scrollTop: 0 };

/** A query typed in one sitting is a single step. */
export const MERGE_SEARCH = "search";

export function createWorldsState(patch: Partial<WorldsState> = {}): WorldsState {
  return {
    searchMode: "library",
    queryDraft: "",
    query: "",
    remoteQuery: "",
    visitedQuery: "",
    visitSort: { key: "visited", inverted: false },
    tags: [],
    platforms: [],
    releaseStatuses: [],
    favoritedOnly: false,
    neverVisited: false,
    untagged: false,
    exclude: [],
    authorId: "",
    authorName: "",
    sort: "added",
    sortDesc: false,
    selectedId: null,
    selectedName: null,
    previewId: null,
    lastSelectedId: null,
    picked: [],
    pickAnchor: null,
    anchor: null,
    drawerScroll: 0,
    ...patch,
  };
}

export function createPicturesState(patch: Partial<PicturesState> = {}): PicturesState {
  return {
    queryDraft: "",
    query: "",
    sort: "taken",
    worldFilter: null,
    worldFilterName: "",
    months: [],
    activeYear: "",
    showWithoutMetadata: false,
    showStickers: false,
    favoritedOnly: false,
    openPath: null,
    openTitle: null,
    lastPath: null,
    externalOpen: false,
    anchor: null,
    detailScroll: 0,
    ...patch,
  };
}

export function worldPicturesState(worldId: string, name: string | null, path: string | null = null): PicturesState {
  return createPicturesState({
    worldFilter: worldId,
    worldFilterName: name ?? "",
    anchor: TOP_ANCHOR,
    openPath: path,
    openTitle: path ? path.split(/[\\/]/).pop() || path : null,
    lastPath: path,
    externalOpen: path !== null,
  });
}

export function galleryState(state: PicturesState): PicturesState {
  return { ...state, openPath: null, openTitle: null, externalOpen: false, detailScroll: 0 };
}

export function createSettingsState(patch: Partial<SettingsState> = {}): SettingsState {
  return { scrollTop: 0, ...patch };
}

export function loadFor(section: Section): EntryPayload {
  if (section === "worlds") {
    return { section: "worlds", state: createWorldsState() };
  }
  if (section === "pictures") {
    return { section: "pictures", state: createPicturesState() };
  }
  return { section: "settings", state: createSettingsState() };
}

/** Whether this step has a detail open on top of its list. */
export function hasDetail(payload: EntryPayload): boolean {
  if (payload.section === "worlds") {
    return payload.state.selectedId !== null;
  }
  if (payload.section === "pictures") {
    return payload.state.openPath !== null;
  }
  return false;
}

/** Crumb-sized names for the sort keys, matching each control's own wording. */
const SORT_LABELS: Record<SortKey, string> = {
  added: "Recently added",
  name: "Name",
  updated: "Updated",
  visits: "Visits",
  favorites: "Favorites",
  created: "Created",
  visited: "Recently visited",
  myvisits: "Most visited by me",
  timespent: "Time spent by me",
  photos: "Photos taken",
};

const PICTURE_SORT_LABELS: Record<PictureSort, string> = {
  taken: "Recently taken",
  world: "By world",
  author: "By author",
  file: "By file name",
};

const MONTH_NAMES = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/** `2026-12` as the gallery's own "December 2026". */
export function monthName(month: string): string {
  const [year, value] = month.split("-");
  const index = Number(value) - 1;
  if (!year || !Number.isInteger(index) || index < 0 || index > 11) {
    return month;
  }
  return `${MONTH_NAMES[index]} ${year}`;
}

const worldSources = {
  library: { label: "Worlds", query: "query" },
  visited: { label: "Visited", query: "visitedQuery" },
  vrchat: { label: "VRChat", query: "remoteQuery" },
} as const;

function appliedWorldQuery(state: WorldsState): string {
  return state[worldSources[state.searchMode].query];
}

function worldsSummary(state: WorldsState): string {
  if (state.searchMode !== "library") {
    const term = appliedWorldQuery(state).trim();
    const summary = term ? `“${term}”` : "";
    if (state.searchMode === "visited") {
      const { key, inverted } = state.visitSort;
      if (key !== "visited" || inverted) {
        const arrow = (key === "name") !== inverted ? "↑" : "↓";
        return [summary, `${SORT_LABELS[key]} ${arrow}`].filter(Boolean).join(" · ");
      }
    }
    return summary;
  }
  const parts: string[] = [];
  if (state.query.trim()) {
    parts.push(`“${state.query.trim()}”`);
  }
  if (state.tags.length === 1) {
    parts.push(state.tags[0]!);
  } else if (state.tags.length > 1) {
    parts.push(`${state.tags.length} tags`);
  }
  if (state.authorName) {
    parts.push(state.authorName);
  }
  if (state.favoritedOnly) {
    parts.push("Favorited");
  }
  if (state.neverVisited) {
    parts.push("Unvisited");
  }
  if (state.untagged) {
    parts.push("Untagged");
  }
  if (state.platforms.length > 0) {
    parts.push(state.platforms.join("+"));
  }
  if (state.releaseStatuses.length > 0) {
    parts.push(state.releaseStatuses.join("+"));
  }
  if (state.sort !== "added") {
    parts.push(SORT_LABELS[state.sort]);
  }
  if (state.exclude.length > 0) {
    parts.push(`${state.exclude.length} excluded`);
  }
  return parts.join(" · ");
}

function picturesSummary(state: PicturesState): string {
  const parts: string[] = [];
  if (state.worldFilter) {
    parts.push(state.worldFilterName || "One world");
  }
  if (state.query.trim()) {
    parts.push(`“${state.query.trim()}”`);
  }
  if (state.months.length === 1) {
    parts.push(monthName(state.months[0]!));
  } else if (state.months.length > 1) {
    parts.push(`${state.months.length} months`);
  }
  if (state.favoritedOnly) {
    parts.push("Favorited");
  }
  // A gallery can also be narrowed by these, and a trail of three crumbs all
  // reading "Photos" tells the user nothing about what changed between them.
  if (state.showWithoutMetadata) {
    parts.push("No metadata");
  }
  if (state.showStickers) {
    parts.push("Stickers");
  }
  if (state.sort !== "taken") {
    parts.push(PICTURE_SORT_LABELS[state.sort]);
  }
  return parts.join(" · ");
}

/** The crumb for one step: a short label, plus what tells two alike apart. */
export function describe(payload: EntryPayload): { label: string; detail: string | null } {
  if (payload.section === "worlds") {
    const { state } = payload;
    if (state.selectedId) {
      return { label: state.selectedName || "World", detail: null };
    }
    return {
      label: worldSources[state.searchMode].label,
      detail: worldsSummary(state) || null,
    };
  }
  if (payload.section === "pictures") {
    const { state } = payload;
    if (state.openPath) {
      const title = state.openTitle || "Photo";
      const name = state.openPath.split(/[\\/]/).pop() ?? "";
      return { label: title, detail: name && name !== title ? name : null };
    }
    return { label: "Photos", detail: picturesSummary(state) || null };
  }
  return { label: "Settings", detail: null };
}

function entryOf(
  id: number,
  payload: EntryPayload,
  parentId: number | null,
  merge: string | null,
): HistoryEntry {
  const { label, detail } = describe(payload);
  return { ...payload, id, label, detail, parentId, merge };
}

function withPayload(entry: HistoryEntry, payload: EntryPayload): HistoryEntry {
  const { label, detail } = describe(payload);
  return {
    ...payload,
    id: entry.id,
    label,
    detail,
    parentId: entry.parentId,
    merge: entry.merge,
  };
}

export function currentEntry(history: History): HistoryEntry | undefined {
  return history.entries[history.cursor];
}

export function canGoBack(history: History): boolean {
  return history.cursor > 0;
}

export function canGoForward(history: History): boolean {
  return history.cursor < history.entries.length - 1;
}

export function startHistory(payload: EntryPayload = loadFor("worlds")): History {
  return { entries: [entryOf(0, payload, null, null)], cursor: 0, nextId: 1 };
}

/**
 * A step keeps the query it applied, not the text still in the box.
 *
 * A draft exists only while someone is typing. Carrying one into a step makes a
 * restore look like an edit: the box would hold text the step's list does not
 * answer, so the search would immediately re-commit, and that new step would
 * discard the branch the user just stepped back into.
 */
export function settleDraft(payload: EntryPayload): EntryPayload {
  if (payload.section === "worlds") {
    const state = payload.state;
    const applied = appliedWorldQuery(state);
    return state.queryDraft === applied
      ? payload
      : { section: "worlds", state: { ...state, queryDraft: applied } };
  }
  if (payload.section === "pictures") {
    const { state } = payload;
    return state.queryDraft === state.query
      ? payload
      : { section: "pictures", state: { ...state, queryDraft: state.query } };
  }
  return payload;
}

/**
 * Record the live state of the step being left, without moving the cursor.
 *
 * This is how scrolling, a picked selection and an open detail are kept: the
 * step remembers where it actually was, not where it was when it was recorded.
 */
export function captureInto(history: History, payload: EntryPayload): History {
  const entries = history.entries.slice();
  const current = entries[history.cursor];
  if (!current || current.section !== payload.section) {
    return history;
  }
  entries[history.cursor] = withPayload(current, settleDraft(payload));
  // No token bump: capturing the step being left must not make the view
  // re-apply state, or a Back would restore a scroll position it just left.
  return { ...history, entries };
}

/**
 * Append a step.
 *
 * Anything ahead of the cursor is discarded, which is the browser rule:
 * following a new link after going back starts a new branch. `parent` records
 * the step a detail was opened from.
 *
 * A step whose `merge` key matches the current step continues it instead of
 * adding one, so a search edit is one step rather than one per keystroke.
 * `outgoing` is written into the step being left first, so the previous step
 * keeps the state it was actually in. A destination that would show exactly
 * what is already on screen is not a step at all.
 */
export function pushHistory(
  history: History,
  payload: EntryPayload,
  options: { parent?: number | null; merge?: string | null; outgoing?: EntryPayload } = {},
): History {
  const merge = options.merge ?? null;
  const current = history.entries[history.cursor] ?? null;
  // The step being left keeps the query it applied: the draft in the box is
  // the new step's, and leaving it behind would make a later Back re-commit it.
  const outgoing = options.outgoing ? settleDraft(options.outgoing) : undefined;

  // A no-op is not a step. It must not discard the forward branch either, so it
  // is decided before anything is sliced. The outgoing capture still lands,
  // because a step may have scrolled or closed a transient menu since it was
  // recorded.
  if (current && sameDestination(payloadOf(current), payload)) {
    if (outgoing && current.section === outgoing.section) {
      const entries = history.entries.slice();
      entries[history.cursor] = withPayload(current, outgoing);
      return { ...history, entries };
    }
    return history;
  }

  const entries = history.entries.slice(0, history.cursor + 1);
  let cursor = history.cursor;
  let { nextId } = history;

  if (outgoing && current) {
    entries[cursor] = withPayload(current, outgoing);
  }

  const continues =
    merge !== null && current?.merge === merge && current.section === payload.section;
  if (continues) {
    entries[cursor] = withPayload(current!, payload);
    // The view already has this state; re-applying it would fight the edit.
    return { entries, cursor, nextId };
  }

  entries.push(entryOf(nextId, payload, options.parent ?? null, merge));
  cursor = entries.length - 1;
  nextId += 1;
  if (entries.length > HISTORY_LIMIT) {
    const drop = entries.length - HISTORY_LIMIT;
    cursor -= drop;
    entries.splice(0, drop);
  }
  return { entries, cursor, nextId };
}

/**
 * Rewrite the current step in place.
 *
 * Used for a change that is part of the same step — a detail closed when it has
 * no parent list, or a world that turned out to be gone. The entry keeps its id
 * and parent, so breadcrumbs and Close keep working.
 */
export function replaceHistory(history: History, payload: EntryPayload): History {
  const entries = history.entries.slice();
  const current = entries[history.cursor];
  if (!current || current.section !== payload.section) {
    return history;
  }
  entries[history.cursor] = {
    ...withPayload(current, payload),
    // Replacing with a closed detail ends that detail's parent link.
    parentId: hasDetail(payload) ? current.parentId : null,
  };
  return { ...history, entries };
}

function moveTo(history: History, cursor: number): History {
  if (cursor === history.cursor || cursor < 0 || cursor >= history.entries.length) {
    return history;
  }
  const entries = history.entries.slice();
  // Moving the cursor is an explicit navigation action, so any search-edit
  // group it touches ends: the step being left stops merging, and the step
  // being landed on starts a fresh group if the user types there again.
  for (const index of [history.cursor, cursor]) {
    const entry = entries[index];
    if (entry?.merge) {
      entries[index] = { ...entry, merge: null };
    }
  }
  return { entries, cursor, nextId: history.nextId };
}

export function goBack(history: History): History {
  return moveTo(history, history.cursor - 1);
}

export function goForward(history: History): History {
  return moveTo(history, history.cursor + 1);
}

export function jumpTo(history: History, id: number): History {
  const index = history.entries.findIndex((entry) => entry.id === id);
  return index < 0 ? history : moveTo(history, index);
}

/** End a merge group, so the next commit starts a new step. */
export function endGroup(history: History): History {
  const current = history.entries[history.cursor];
  if (!current?.merge) {
    return history;
  }
  const entries = history.entries.slice();
  entries[history.cursor] = { ...current, merge: null };
  return { entries, cursor: history.cursor, nextId: history.nextId };
}

/** The source may be in another section or have fallen out of bounded history. */
export function parentOf(history: History, entry: HistoryEntry): HistoryEntry | null {
  if (entry.parentId == null) {
    return null;
  }
  return history.entries.find((candidate) => candidate.id === entry.parentId) ?? null;
}

export function galleryParent(history: History, photo: HistoryEntry): HistoryEntry | null {
  const parent = parentOf(history, photo);
  return parent?.section === "pictures" && !parent.state.openPath ? parent : null;
}

/**
 * The step a close returns to, or null when the closed state must be recorded.
 *
 * Only closing the step on screen, down to a state without a detail, can
 * return: that parent list is still exactly where it was left. A close of a
 * step in another section, or of a state that still has a detail open, is a
 * new step instead of a move.
 */
export function closeTarget(history: History, closed: EntryPayload): HistoryEntry | null {
  const live = currentEntry(history);
  if (!live || live.section !== closed.section || hasDetail(closed)) {
    return null;
  }
  // Only history navigation crosses sections. Dismissal reveals the local list.
  const parent = parentOf(history, live);
  return parent?.section === live.section && !hasDetail(parent) ? parent : null;
}

export function dismissDetail(history: History, closed: EntryPayload, outgoing: EntryPayload): History {
  const parent = closeTarget(history, closed);
  if (!parent) {
    return pushHistory(history, closed, { outgoing });
  }
  const returned = jumpTo(captureInto(history, outgoing), parent.id);
  // The Worlds list stays interactive behind its drawer. Dismissing it should
  // keep the current viewport, not rewind to where the drawer first opened.
  return closed.section === "worlds" ? captureInto(returned, closed) : returned;
}

/**
 * The step a detail opened now should return to when it closes.
 *
 * Usually the step on screen. But if that step is already an open detail — the
 * user clicked another world or photo without closing the first — the new one
 * replaces it, so it inherits the same parent. Otherwise closing would step back
 * through every detail in turn and the trail would fill with crumbs naming
 * things that are no longer open.
 */
export function detailParentId(history: History): number {
  const live = currentEntry(history);
  if (!live) {
    return 0;
  }
  if (hasDetail(payloadOf(live)) && live.parentId != null) {
    return live.parentId;
  }
  return live.id;
}

/** The most recent step in a section, for the section buttons.
 *
 * Steps behind the cursor win: they are this branch of history, so resuming a
 * section returns to the context you were last using there rather than to a
 * step you deliberately backed out of. Only a section never visited on this
 * branch falls through to the steps ahead of it — and then the *last* of them
 * wins, because the earliest is the state the section was first opened in, not
 * the one the user last used.
 */
export function latestIn(history: History, section: Section): HistoryEntry | null {
  for (let index = history.cursor; index >= 0; index -= 1) {
    const entry = history.entries[index];
    if (entry?.section === section) {
      return entry;
    }
  }
  for (let index = history.entries.length - 1; index > history.cursor; index -= 1) {
    const entry = history.entries[index];
    if (entry?.section === section) {
      return entry;
    }
  }
  return null;
}

/** The entry as a payload, for identity-preserving moves. */
export function payloadOf(entry: HistoryEntry): EntryPayload {
  if (entry.section === "worlds") {
    return { section: "worlds", state: entry.state };
  }
  if (entry.section === "pictures") {
    return { section: "pictures", state: entry.state };
  }
  return { section: "settings", state: entry.state };
}

/**
 * Whether two destinations would show the same thing, for de-duplication.
 *
 * Deliberately blind to position, draft text and selection: those are restored
 * from a step, but changing only them is not a step of its own. It is also blind
 * to `activeYear`, which only decides which year's months are expanded in the
 * rail: the rows are the same either way, so expanding one must not add a crumb.
 */
export function sameDestination(a: EntryPayload, b: EntryPayload): boolean {
  if (a.section !== b.section) {
    return false;
  }
  if (a.section === "worlds" && b.section === "worlds") {
    const left = a.state;
    const right = b.state;
    if (left.searchMode !== right.searchMode || left.selectedId !== right.selectedId ||
        appliedWorldQuery(left) !== appliedWorldQuery(right)) {
      return false;
    }
    if (left.searchMode === "visited") {
      return left.visitSort.key === right.visitSort.key && left.visitSort.inverted === right.visitSort.inverted;
    }
    if (left.searchMode !== "library") return true;
    return (
      left.sort === right.sort &&
      left.sortDesc === right.sortDesc &&
      sameList(left.tags, right.tags) &&
      sameList(left.platforms, right.platforms) &&
      sameList(left.releaseStatuses, right.releaseStatuses) &&
      sameList(left.exclude, right.exclude) &&
      left.favoritedOnly === right.favoritedOnly &&
      left.neverVisited === right.neverVisited &&
      left.untagged === right.untagged &&
      left.authorId === right.authorId &&
      left.authorName === right.authorName
    );
  }
  if (a.section === "pictures" && b.section === "pictures") {
    const left = a.state;
    const right = b.state;
    return (
      left.query === right.query &&
      left.sort === right.sort &&
      left.worldFilter === right.worldFilter &&
      left.openPath === right.openPath &&
      left.showWithoutMetadata === right.showWithoutMetadata &&
      left.showStickers === right.showStickers &&
      left.favoritedOnly === right.favoritedOnly &&
      sameList(left.months, right.months)
    );
  }
  return true;
}

function sameList(left: string[], right: string[]): boolean {
  return left.length === right.length && left.every((item, index) => item === right[index]);
}

/** The request key for a pictures step, so stale results can be recognised. */
export function picturesKey(state: PicturesState): string {
  return JSON.stringify([
    state.query,
    state.sort,
    state.worldFilter,
    state.months,
    state.showWithoutMetadata,
    state.showStickers,
    state.favoritedOnly,
  ]);
}

/**
 * The request key for a Worlds list.
 *
 * Search mode is not part of it: the library rows answer the filters whether or
 * not the VRChat list is the one on screen, so a step restored into VRChat mode
 * still knows whether its own library results have arrived.
 */
export function worldsKey(state: Omit<SearchArgs, "sort"> & Pick<WorldsState, "sort" | "sortDesc">): string {
  return JSON.stringify([
    state.query,
    state.tags,
    state.platforms,
    state.releaseStatuses,
    state.favoritedOnly,
    state.neverVisited,
    state.untagged,
    state.exclude,
    state.authorId,
    state.authorName,
    state.sort,
    state.sortDesc,
  ]);
}
