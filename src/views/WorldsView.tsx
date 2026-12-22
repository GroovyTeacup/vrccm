import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useId, useMemo, useRef, useState, type MouseEvent } from "react";

import {
  openExternal,
  savedFiltersDelete,
  savedFiltersList,
  savedFiltersSave,
  tagsDelete,
  tagsRename,
  tagsSummary,
  worldAdd,
  worldDelete,
  worldGet,
  worldRefresh,
  worldSetFavorite,
  worldSetTags,
  worldSetNote,
  worldThumbnail,
  worldsDelete,
  worldsRefresh,
  worldsSearch,
  worldsSetTags,
  presenceGet,
  worldPreview,
} from "../api";
import { instanceLaunchUrl, isCanonicalWorldId, PLATFORM_FILTERS, RELEASE_FILTERS, worldPageUrl } from "../format";
import type { Presence, RefreshProgress, SavedFilter, SearchArgs, SortKey, TagCount, VisitSort, VrchatWorldHit, World } from "../types";
import { createWorldsState, MERGE_SEARCH, TOP_ANCHOR, worldsKey, type SearchMode, type WorldsState } from "../navigation";
import { restoreScroll } from "../scrollAnchor";
import { useRemoteWorlds } from "../useRemoteWorlds";
import type { Navigation } from "../useNavigation";
import { isSortKey, SavedMenu } from "../components/FilterMenus";
import { pageScrollKey } from "../keyboardScroll";
import { SelectionBar } from "../components/SelectionBar";
import { TagRail } from "../components/TagRail";
import { TagName } from "../components/TagName";
import { WorldDrawer } from "../components/WorldDrawer";
import { VrchatSearchList } from "../components/VrchatSearchList";
import { WorldResults, type WorldResultsHandle } from "../components/WorldResults";
import { TagPaletteDialog } from "../components/TagPaletteDialog";
import { WorldContextMenu, type CopyKind } from "../components/WorldContextMenu";
import { useWorldSelection } from "../useWorldSelection";
import { useVisitedWorlds } from "../useVisitedWorlds";
import { useInstanceType, useOwnUserId } from "../useOwnUserId";

type Layout = "list" | "gallery";


const CARD_SIZE_MIN = 160;
const CARD_SIZE_MAX = 520;
const CARD_SIZE_DEFAULT = 320;

/** Only `name` reads naturally A to Z; every other key is newest/largest first. */
function naturalDescending(key: SortKey): boolean {
  return key !== "name";
}

/**
 * The arrow the direction button shows. It points the way the list is actually
 * ordered, so a descending key at rest shows `↓` and the same key inverted
 * shows `↑`.
 */
function sortArrow(key: SortKey, desc: boolean): string {
  const descending = naturalDescending(key) !== desc;
  return descending ? "\u2193" : "\u2191";
}

/** A stored sort string, split into its key and whether it is inverted. */
function parseSort(value: string): { key: SortKey; desc: boolean } {
  const inverted = value.startsWith("-");
  const key = inverted ? value.slice(1) : value;
  return isSortKey(key) ? { key, desc: inverted } : { key: "added", desc: false };
}

function readLayout(): Layout {
  try {
    return localStorage.getItem("vrccm.worldLayout") === "gallery" ? "gallery" : "list";
  } catch {
    return "list";
  }
}

function readCardSize(): number {
  try {
    const value = Number(localStorage.getItem("vrccm.gallerySize"));
    if (value >= CARD_SIZE_MIN && value <= CARD_SIZE_MAX) {
      return value;
    }
  } catch {
    // Use the default size.
  }
  return CARD_SIZE_DEFAULT;
}

export function WorldsView({
  active,
  nav,
  state,
  token,
  revision,
  onOpenPicture,
  onOpenWorldGallery,
  onOpenSettings,
}: {
  active: boolean;
  nav: Navigation;
  /** The step to apply. Null while another section is showing. */
  state: WorldsState | null;
  /** Changes whenever `state` must be applied. */
  token: number;
  revision: number;
  onOpenPicture?: (path: string, worldId: string, worldName: string) => void;
  onOpenWorldGallery?: (worldId: string, worldName?: string | null) => void;
  onOpenSettings: () => void;
}) {
  const init = state ?? createWorldsState();
  const [queryDraft, setQueryDraft] = useState(init.queryDraft);
  const [query, setQuery] = useState(init.query);
  const [searchMode, setSearchMode] = useState<SearchMode>(init.searchMode);
  const [visitedQuery, setVisitedQuery] = useState(init.visitedQuery);
  const [visitSort, setVisitSort] = useState(init.visitSort);
  const searchLabel = {
    library: "Search worlds",
    visited: "Search visited worlds",
    vrchat: "Search VRChat by world name",
  }[searchMode];
  const [remoteQuery, setRemoteQuery] = useState(init.remoteQuery);
  const remote = useRemoteWorlds(active && searchMode === "vrchat", remoteQuery, revision);
  const { signedIn: remoteSignedIn, hits: remoteHits, loading: remoteLoading, previews: previewCache } = remote;
  const [addingWorldId, setAddingWorldId] = useState<string | null>(null);
  const [remoteOpeningId, setRemoteOpeningId] = useState<string | null>(null);
  const openIntent = useRef(0);
  const [tags, setTags] = useState<string[]>(init.tags);
  const [platforms, setPlatforms] = useState<string[]>(init.platforms);
  const [releaseStatuses, setReleaseStatuses] = useState<string[]>(init.releaseStatuses);
  const [favoritedOnly, setFavoritedOnly] = useState(init.favoritedOnly);
  const [neverVisited, setNeverVisited] = useState(init.neverVisited);
  const [untagged, setUntagged] = useState(init.untagged);
  const [exclude, setExclude] = useState<string[]>(init.exclude);
  const [authorId, setAuthorId] = useState(init.authorId);
  const [authorName, setAuthorName] = useState(init.authorName);
  const [sort, setSort] = useState<SortKey>(init.sort);
  const [sortDesc, setSortDesc] = useState(init.sortDesc);
  const [worlds, setWorlds] = useState<World[]>([]);
  const [tagCounts, setTagCounts] = useState<TagCount[]>([]);
  /**
   * The library filter the loaded rows answer. A restore may only prune the
   * picked selection, or trust a "not found" answer about the open drawer,
   * against results for its own filter.
   */
  const [rowsFor, setRowsFor] = useState("");
  /** The sort key with a leading `-` when inverted; what every query sends. */
  const sortValue = sortDesc ? `-${sort}` : sort;
  const filter: SearchArgs = {
    query,
    tags,
    platforms,
    releaseStatuses,
    favoritedOnly,
    neverVisited,
    untagged,
    exclude,
    authorId,
    authorName,
    sort: sortValue,
  };
  const [savedFilters, setSavedFilters] = useState<SavedFilter[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [lastSelectedId, setLastSelectedId] = useState<string | null>(null);
  const [selected, setSelected] = useState<World | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const [closing, setClosing] = useState(false);
  const [drawerPinned, setDrawerPinned] = useState(false);
  /** Read by the debounced search commit, which outlives the render it started in. */
  const pinnedRef = useRef(drawerPinned);
  pinnedRef.current = drawerPinned;
  const selectedRef = useRef<World | null>(null);
  const closingRef = useRef(false);
  selectedRef.current = selected;
  const [input, setInput] = useState("");
  const [adding, setAdding] = useState(false);
  const [busyWorlds, setBusyWorlds] = useState<Set<string>>(() => new Set());
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [libraryError, setLibraryError] = useState<string | null>(null);
  const [layout, setLayout] = useState<Layout>(readLayout);
  const [cardSize, setCardSize] = useState(readCardSize);
  const [presence, setPresence] = useState<Presence | null>(null);
  const [presenceWorld, setPresenceWorld] = useState<World | null>(null);
  const [presenceThumb, setPresenceThumb] = useState<string | null>(null);
  const [visitTick, setVisitTick] = useState(0);
  const { recentVisits, visitedWorlds, visitError, visitsReady, updateMembership } = useVisitedWorlds(
    active && searchMode === "visited", visitedQuery, visitSort, revision, visitTick,
  );
  const selectedVisit = searchMode === "visited" && selectedId
    ? recentVisits?.find((row) => row.worldId === selectedId)
    : undefined;
  /** The request the library rows answer, so stale results can be recognised. */
  const filterKey = worldsKey({ ...filter, sort, sortDesc });
  const rowsReady = rowsFor === filterKey;
  const [libraryTick, setLibraryTick] = useState(0);
  const savedFiltersRequest = useRef(0);
  // A restored selection is only pruned once rows for its own filter arrive;
  // pruning it against the previous filter's rows would empty it first.
  const selection = useWorldSelection(worlds, rowsReady);
  const ownUserId = useOwnUserId();
  const [instanceType] = useInstanceType();
  const [bulkBusy, setBulkBusy] = useState(false);
  /** The card/row tag picker: which world is open, and the button it hangs from. */
  const [cardPaletteId, setCardPaletteId] = useState<string | null>(null);
  const cardPaletteAnchor = useRef<HTMLButtonElement | null>(null);
  const cardPaletteDialogId = useId();
  /** How the picker was opened: under the tag button, or beside the right-click menu. */
  const [cardPalettePlacement, setCardPalettePlacement] = useState<"below" | "right">("below");
  /** The world right-click menu, at the pointer that opened it. */
  const [cardMenu, setCardMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const cardMenuAnchor = useRef<HTMLDivElement | null>(null);
  const [refreshProgress, setRefreshProgress] = useState<RefreshProgress | null>(null);
  const parentRef = useRef<HTMLDivElement>(null);
  const resultsRef = useRef<WorldResultsHandle>(null);
  const worldsRef = useRef(worlds);
  worldsRef.current = worlds;
  const pendingScrollId = useRef<string | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const addingRef = useRef(false);
  const busyWorldsRef = useRef<Set<string>>(new Set());
  /** The drawer element, for the history anchor that belongs to a world step. */
  const drawerRef = useRef<HTMLElement | null>(null);
  /** The world the drawer was opened for, so closing can skip the animation. */
  const drawerWorldId = useRef<string | null>(init.selectedId);
  const drawerGeneration = useRef(0);
  const [remoteName, setRemoteName] = useState<string | null>(init.selectedName);
  const applyRef = useRef<WorldsState>(init);
  /** A list position waiting for its rows, and a drawer position waiting for its world. */
  const pendingAnchor = useRef(init.anchor);
  const pendingDrawerScroll = useRef<number | null>(init.selectedId ? init.drawerScroll : null);

  /**
   * Build the step for what is on screen right now.
   *
   * Read live rather than kept in state: the anchors come from the list and the
   * drawer at this instant, so a step remembers where it actually was when it
   * was left. `patch` overlays the change a handler is about to make, which is
   * how one action records its destination as a single step.
   */
  const snapshot = useCallback(
    (patch: Partial<WorldsState> = {}): WorldsState => ({
      searchMode,
      visitSort,
      queryDraft,
      query,
      remoteQuery,
      visitedQuery,
      tags,
      platforms,
      releaseStatuses,
      favoritedOnly,
      neverVisited,
      untagged,
      exclude,
      authorId,
      authorName,
      sort,
      sortDesc,
      selectedId,
      selectedName: selected?.id === selectedId ? selected.name : remoteName,
      previewId: selectedId === applyRef.current.previewId ? selectedId : null,
      lastSelectedId,
      picked: [...selection.selected],
      pickAnchor: selection.anchorId,
      anchor: resultsRef.current?.captureAnchor() ?? pendingAnchor.current ?? applyRef.current.anchor,
      drawerScroll: drawerRef.current?.scrollTop ?? applyRef.current.drawerScroll,
      ...patch,
    }),
    [
      searchMode,
      visitSort,
      queryDraft,
      query,
      remoteQuery,
      visitedQuery,
      tags,
      platforms,
      releaseStatuses,
      favoritedOnly,
      neverVisited,
      untagged,
      exclude,
      authorId,
      authorName,
      sort,
      sortDesc,
      selectedId,
      selected?.id,
      selected?.name,
      remoteName,
      lastSelectedId,
      selection.selected,
      selection.anchorId,
    ],
  );
  const snapshotRef = useRef(snapshot);
  snapshotRef.current = snapshot;

  const navRef = useRef(nav);
  navRef.current = nav;

  // A step can be replaced in place, without changing its entry id.
  useEffect(() => {
    openIntent.current++;
    setRemoteOpeningId(null);
  }, [active, nav.entryId, token, selectedId, searchMode, queryDraft, remote.generation]);

  function beginOpen() {
    const owner = ++openIntent.current;
    const entry = nav.entryId;
    return () => owner === openIntent.current && navRef.current.section === "worlds" && navRef.current.entryId === entry;
  }

  /**
   * Record a deliberate change.
   *
   * The destination is the live state with the change applied, so a step is
   * always exactly what the user is about to see, and a change of several
   * fields is still one step. A detail remembers the step it was opened from,
   * so closing it returns to that list rather than to the previous world.
   *
   * Deliberately stable: the debounced search commit depends on it, and a new
   * identity on every render would restart that timer forever.
   */
  const go = useCallback((patch: Partial<WorldsState>, options?: { detail?: boolean; merge?: string | null }) => {
    const live = navRef.current;
    // Opening a different world starts its panel at the top; otherwise the new
    // drawer would inherit the scroll position of the one before it.
    const opensAnother =
      patch.selectedId !== undefined && patch.selectedId !== null && patch.selectedId !== drawerWorldId.current;
    const next = snapshotRef.current(opensAnother ? { drawerScroll: 0, ...patch } : patch);
    // The view records its own step, so the step is already on screen — but the
    // patch still has to reach local state, since the apply effect only runs for
    // steps recorded elsewhere.
    openIntent.current++;
    if (patch.selectedId === null && drawerWorldId.current && !pinnedRef.current) {
      closingRef.current = true;
      setClosing(true);
    }
    applyViewStateRef.current(next);
    live.navigate(
      { section: "worlds", state: next },
      { parent: options?.detail ? live.detailParent() : null, merge: options?.merge ?? null },
    );
  }, []);


  // Back, Forward and a breadcrumb jump capture where this view actually is
  // before the cursor moves, so the step being left is not left stale.
  // Registered once: the reader goes through a ref, and `nav` is a fresh object
  // every render.
  const registerCapture = nav.registerCapture;
  useEffect(
    () => registerCapture("worlds", () => ({ section: "worlds", state: snapshotRef.current() })),
    [registerCapture],
  );

  /**
   * Apply a step.
   *
   * The single write path for history state: Back, Forward, a breadcrumb jump
   * and a link from another section all arrive here. A step this view recorded
   * itself does not bump the token, so it is applied through `go` instead.
   */
  const applyViewState = useCallback(
    (next: WorldsState) => {
      applyRef.current = next;
      setQueryDraft(next.queryDraft);
      setQuery(next.query);
      setSearchMode(next.searchMode);
      setRemoteQuery(next.remoteQuery);
      setVisitedQuery(next.visitedQuery);
      setVisitSort(next.visitSort);
      setTags(next.tags);
      setPlatforms(next.platforms);
      setReleaseStatuses(next.releaseStatuses);
      setFavoritedOnly(next.favoritedOnly);
      setNeverVisited(next.neverVisited);
      setUntagged(next.untagged);
      setExclude(next.exclude);
      setAuthorId(next.authorId);
      setAuthorName(next.authorName);
      setSort(next.sort);
      setSortDesc(next.sortDesc);
      setLastSelectedId(next.lastSelectedId);
      setRemoteName(next.selectedName);
      // A restored selection belongs to this step's results; the list prunes it
      // again once rows for this filter have actually arrived.
      selection.restore(next.picked, next.pickAnchor);
      // The list applies its anchor once rows for this step are on screen; a
      // null anchor leaves the scroll position alone.
      pendingAnchor.current = next.anchor;
      pendingDrawerScroll.current = next.selectedId ? next.drawerScroll : null;
      // The drawer resolves the world by id below, in an effect, because a
      // restored world may sit outside this step's filters.
      drawerWorldId.current = next.selectedId;
      setSelectedId(next.selectedId);
      if (!next.selectedId) {
        setPreviewing(false);
        // A close that is already animating gets to finish; anything else
        // drops the panel now, because this step has no world open.
        if (!closingRef.current) {
          setSelected(null);
          setClosing(false);
        }
      }
    },
    [selection.restore],
  );
  const applyViewStateRef = useRef(applyViewState);
  applyViewStateRef.current = applyViewState;

  // Keyed on the token: a step recorded by this view is already applied.
  useEffect(() => {
    if (!state) {
      return;
    }
    applyViewStateRef.current(state);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token]);

  /**
   * Resolve the open world for a restored step.
   *
   * A world can be opened from anywhere — another filter, a photo, another
   * section — so this fetches by id rather than trusting the current results,
   * and only swaps the drawer when the answer is for the world it is showing.
   */
  useEffect(() => {
    if (!active || !selectedId || drawerWorldId.current !== selectedId) {
      return;
    }
    const wanted = selectedId;
    const generation = ++drawerGeneration.current;
    // A restored step can predate an add or deletion. Use current membership
    // rather than the preview flag captured when that step was first opened.
    const found = rowsReady ? worldsRef.current.find((world) => world.id === wanted) : null;
    const preview = selectedVisit ? !selectedVisit.inLibrary : !found && applyRef.current.previewId === wanted;
    if (found && !preview) {
      closingRef.current = false;
      setClosing(false);
      setPreviewing(false);
      setSelected(found);
      return;
    }
    // The library may still be loading, and a world that just opened from this
    // very list is in the rows. Wait for them rather than fetching twice.
    if (!rowsReady) {
      return;
    }
    const request = preview ? previewCache.current.get(wanted) : null;
    if (request) {
      closingRef.current = false;
      setClosing(false);
      setPreviewing(true);
      setSelected(request);
      return;
    }
    const pending = preview ? worldPreview(wanted) : worldGet(wanted);
    pending
      .then((world) => {
        if (generation !== drawerGeneration.current || drawerWorldId.current !== world.id) {
          return;
        }
        if (preview) previewCache.current.set(world.id, world);
        closingRef.current = false;
        setClosing(false);
        setPreviewing(preview);
        setSelected(world);
      })
      .catch((reason: unknown) => {
        if (generation !== drawerGeneration.current || drawerWorldId.current !== wanted) {
          return;
        }
        // The step outlives the world: keep its filters and say so, rather than
        // reopening something stale or silently landing somewhere else.
        dismissRemovedWorld();
        setClosing(false);
        closingRef.current = false;
        setError(messageOf(reason));
      });
    return () => {
      drawerGeneration.current++;
    };
  }, [active, selectedId, worlds, rowsReady, filterKey, selectedVisit?.inLibrary, remote.generation]);

  /** Put a restored list back where it was, once its own rows are on screen. */
  useEffect(() => {
    if (!state) {
      return;
    }
    const anchor = pendingAnchor.current;
    const destination = applyRef.current;
    if (!anchor || !active || !resultsRef.current || destination.searchMode !== searchMode ||
        (searchMode === "visited"
          ? !visitsReady || destination.visitedQuery !== visitedQuery || destination.visitSort.key !== visitSort.key ||
            destination.visitSort.inverted !== visitSort.inverted
          : !rowsReady || worldsKey(destination) !== filterKey)) {
      return;
    }
    pendingAnchor.current = null;
    resultsRef.current?.restoreAnchor(anchor);
  }, [state, rowsReady, filterKey, active, worlds, searchMode, visitsReady, visitedQuery, visitSort, visitedWorlds]);

  /** Put a restored drawer back where it was, once its world is drawn. */
  useEffect(() => {
    const target = pendingDrawerScroll.current;
    if (target == null || !selected || !active) {
      return;
    }
    const handle = window.requestAnimationFrame(() => {
      if (!restoreScroll(drawerRef.current, { key: "", offset: 0, index: 0, scrollTop: target })) {
        return;
      }
      pendingDrawerScroll.current = null;
    });
    return () => window.cancelAnimationFrame(handle);
  }, [selected, active]);


  const filtersActive =
    tags.length > 0 ||
    platforms.length > 0 ||
    releaseStatuses.length > 0 ||
    favoritedOnly ||
    neverVisited ||
    untagged ||
    exclude.length > 0 ||
    authorId.length > 0 ||
    authorName.length > 0 ||
    queryDraft.trim().length > 0;

  useEffect(() => {
    if (!active || searchMode !== "library") {
      return;
    }
    const handle = window.setTimeout(() => {
      if (queryDraft === query) {
        return;
      }
      setQuery(queryDraft);
      // One step per edit session: the first committed term pushes, and the
      // rest of the typing continues that same step.
      go({ ...leaveDetail(), queryDraft, query: queryDraft }, { merge: MERGE_SEARCH });
    }, 250);
    return () => window.clearTimeout(handle);
  }, [active, queryDraft, query, searchMode, go]);

  function commitVisitedSearch() {
    if (queryDraft !== visitedQuery) {
      go({ ...leaveDetail(), visitedQuery: queryDraft, anchor: TOP_ANCHOR }, { merge: MERGE_SEARCH });
    }
  }

  useEffect(() => {
    if (!active || searchMode !== "visited" || queryDraft === visitedQuery) return;
    const handle = window.setTimeout(commitVisitedSearch, 250);
    return () => window.clearTimeout(handle);
  }, [active, queryDraft, visitedQuery, searchMode, go]);

  useEffect(() => {
    if (!active || searchMode !== "vrchat") {
      return;
    }
    const handle = window.setTimeout(() => {
      const next = queryDraft.trim();
      if (next === remoteQuery) {
        return;
      }
      setRemoteQuery(next);
      go({ queryDraft, remoteQuery: next }, { merge: MERGE_SEARCH });
    }, 400);
    return () => window.clearTimeout(handle);
  }, [active, queryDraft, remoteQuery, searchMode, go]);


  useEffect(() => {
    let cancelled = false;
    const key = filterKey;
    setLibraryError(null);
    worldsSearch(filter)
      .then((rows) => {
        if (!cancelled) {
          setRowsFor(key);
          setWorlds(rows);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setRowsFor("");
          setLibraryError(messageOf(reason));
        }
      });
    tagsSummary(filter)
      .then((counts) => {
        if (!cancelled) {
          setTagCounts(counts);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(messageOf(reason));
        }
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filterKey, revision, visitTick, libraryTick]);

  useEffect(() => {
    if (revision === 0) {
      return;
    }
    void refreshMeta();
  }, [revision]);

  useEffect(() => {
    let cancelled = false;
    let unlistenPresence: (() => void) | undefined;
    let unlistenVisit: (() => void) | undefined;
    let unlistenAdded: (() => void) | undefined;
    presenceGet()
      .then((next) => {
        if (!cancelled) {
          setPresence(next);
        }
      })
      .catch(() => {});
    void listen<Presence | null>("presence", (event) => {
      if (!cancelled) {
        setPresence(event.payload);
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlistenPresence = stop;
      }
    });
    void listen("world-visited", () => {
      if (!cancelled) {
        setVisitTick((value) => value + 1);
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlistenVisit = stop;
      }
    });
    // A world the log watcher added on its own (auto-add) is not in the list
    // yet, so refresh both the rows and the tag counts.
    void listen("world-added", () => {
      if (!cancelled) {
        remote.invalidate();
        setVisitTick((value) => value + 1);
        void refreshMeta();
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlistenAdded = stop;
      }
    });
    return () => {
      cancelled = true;
      unlistenPresence?.();
      unlistenVisit?.();
      unlistenAdded?.();
    };
  }, []);

  useEffect(() => {
    if (!presence || !presence.inLibrary) {
      setPresenceWorld(null);
      return;
    }
    let cancelled = false;
    worldGet(presence.worldId).then(
      (world) => {
        if (!cancelled) {
          setPresenceWorld(world);
        }
      },
      () => {
        if (!cancelled) {
          setPresenceWorld(null);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [presence?.worldId, presence?.inLibrary, revision]);

  useEffect(() => {
    if (!presence) {
      setPresenceThumb(null);
      return;
    }
    if (presenceWorld?.id === presence.worldId && presenceWorld.thumbnailPath) {
      setPresenceThumb(presenceWorld.thumbnailPath);
      return;
    }
    if (presence.inLibrary && presenceWorld?.id !== presence.worldId) {
      setPresenceThumb(null);
      return;
    }
    let cancelled = false;
    setPresenceThumb(null);
    worldThumbnail(presence.worldId)
      .then((path) => {
        if (!cancelled) {
          setPresenceThumb(path);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setPresenceThumb(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [presence?.worldId, presence?.inLibrary, presenceWorld?.id, presenceWorld?.thumbnailPath]);

  function openCardPalette(world: World, anchor: HTMLButtonElement) {
    if (cardPaletteId === world.id && cardPalettePlacement === "below") {
      setCardPaletteId(null);
      return;
    }
    cardPaletteAnchor.current = anchor;
    setCardPalettePlacement("below");
    setCardPaletteId(world.id);
  }

  function closeCardPalette() {
    // Keep the anchor: the dialog focuses it after Escape, and `openCardPalette`
    // replaces it on the next open.
    setCardPaletteId(null);
  }

  /** Right-click on a card or row: the actions menu, with the tag cascade beside it. */
  function openCardMenu(world: World, event: MouseEvent) {
    setCardMenu({ id: world.id, x: event.clientX, y: event.clientY });
    // The menu is the cascade's anchor, so the picker lands immediately to its
    // right instead of under a tag button the user never pressed.
    setCardPalettePlacement("right");
    setCardPaletteId(world.id);
  }

  function closeCardMenu() {
    setCardMenu(null);
    setCardPaletteId(null);
  }

  const cardPaletteWorld = rowsReady && cardPaletteId ? worlds.find((world) => world.id === cardPaletteId) ?? null : null;
  const cardMenuWorld = rowsReady && cardMenu ? worlds.find((world) => world.id === cardMenu.id) ?? null : null;

  async function copyWorld(world: World, kind: CopyKind) {
    const text = kind === "id" ? world.id : kind === "link" ? worldPageUrl(world.id) : world.name || world.id;
    try {
      await navigator.clipboard.writeText(text);
      setNotice(`Copied ${kind === "id" ? "id" : kind === "link" ? "link" : "name"}`);
    } catch {
      setError("Could not write to the clipboard.");
    }
  }

  function scrollWorldIntoView(id: string) {
    const list = worldsRef.current;
    const index = list.findIndex((world) => world.id === id);
    if (index >= 0) {
      pendingScrollId.current = null;
      resultsRef.current?.scrollToWorld(index);
      return;
    }
    // The library may still be loading. A later result list can pick this up.
    // A loaded list that does not contain the world has nothing to scroll to.
    pendingScrollId.current = list.length === 0 ? id : null;
  }

  function showPresence() {
    if (!presence?.inLibrary) {
      return;
    }
    // The drawer resolves the world by id, so a presence world outside the
    // current filter still opens — and the step remembers which list it was
    // opened over.
    go(
      {
        selectedId: presence.worldId,
        selectedName: presence.worldName || null,
        previewId: null,
        lastSelectedId: presence.worldId,
      },
      { detail: true },
    );
    scrollWorldIntoView(presence.worldId);
  }

  function addPresence() {
    if (!presence || presence.inLibrary || addingRef.current) {
      return;
    }
    addingRef.current = true;
    setAdding(true);
    const current = presence;
    const stillCurrent = beginOpen();
    worldAdd(current.worldId)
      .then((outcome) => {
        setPresence((live) => live?.worldId === current.worldId
          ? { ...live, inLibrary: true, worldName: outcome.world.name || live.worldName } : live);
        membershipChanged([outcome.world.id], true);
        if (stillCurrent()) openResult(outcome.world.id, outcome.world.name, true);
        void refreshMeta();
        if (!outcome.ok && outcome.message) {
          setNotice(outcome.message);
        }
      })
      .catch((reason: unknown) => setNotice(messageOf(reason)))
      .finally(() => {
        addingRef.current = false;
        setAdding(false);
      });
  }

  useEffect(() => {
    void refreshMeta();
    return () => { savedFiltersRequest.current++; };
  }, []);

  useEffect(() => {
    if (selectedId) {
      setLastSelectedId(selectedId);
    }
  }, [selectedId]);

  useEffect(() => {
    const id = pendingScrollId.current;
    if (id) {
      scrollWorldIntoView(id);
    }
  }, [worlds]);

  useEffect(() => {
    if (!closing) {
      return;
    }
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      closingRef.current = false;
      setSelected(null);
      setClosing(false);
      return;
    }
    const handle = window.setTimeout(() => {
      if (!closingRef.current) {
        return;
      }
      closingRef.current = false;
      setSelected(null);
      setClosing(false);
    }, 170);
    return () => window.clearTimeout(handle);
  }, [closing]);

  useEffect(() => {
    if (!active) {
      return;
    }
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape") {
        return;
      }
      const target = event.target;
      if (target instanceof HTMLElement && target.closest("input, textarea, select")) {
        return;
      }
      // The selection clears first; the drawer closes only on a second press.
      if (selection.active) {
        selection.clear();
        return;
      }
      closeDrawer();
    }
    function onPointer(event: PointerEvent) {
      const target = event.target;
      if (!(target instanceof Element)) {
        return;
      }
      // `.selection-bar` and `.remote-list` must be here: without them, pressing a
      // button in either clears the selection on pointerdown, before that click runs.
      // `.tag-palette-menu` is portalled to the body, so it is no longer inside
      // the `.card` / `.row` that opened it. `.world-ctx` is the right-click menu.
      // `.nav-bar` is history chrome: pressing Back must capture this step before
      // it closes the drawer, or the step would be left without its open world.
      if (
        target.closest(
          ".rail, .drawer, .card, .row, .remote-list, .presence-card, .selection-bar, .tag-palette-menu, .world-ctx, .nav-bar",
        )
      ) {
        return;
      }
      selection.clear();
      closeDrawer();
    }
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onPointer);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onPointer);
    };
    // `closeDrawer` is stable enough for this handler: it reads the live step.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, selectedId, selection]);

  const countLabel = useMemo(() => {
    const noun = worlds.length === 1 ? "world" : "worlds";
    return `${worlds.length} ${noun}`;
  }, [worlds.length]);

  function openResult(id: string, name: string, inLibrary: boolean) {
    go({ selectedId: id, selectedName: name || id, previewId: inLibrary ? null : id, lastSelectedId: id }, { detail: true });
  }

  function selectWorld(id: string, event?: MouseEvent) {
    if (searchMode === "visited") {
      const visit = visitedWorlds.find((row) => row.worldId === id);
      if (!visit) return;
      if (selectedId === id) return closeDrawer();
      openResult(id, visit.worldName, visit.inLibrary);
      return;
    }
    if (event && (event.ctrlKey || event.metaKey)) {
      selection.toggle(id);
      return;
    }
    if (event && event.shiftKey) {
      selection.selectRange(id);
      return;
    }
    // With a selection open a plain click extends it rather than replacing the
    // drawer, so the selection survives while the user builds it up.
    if (selection.active) {
      selection.toggle(id);
      return;
    }
    // Clicking the open world closes it; anything else opens that world on top
    // of this list, so Back returns to the list you were reading.
    if (selectedId === id) {
      closeDrawer();
      return;
    }
    const world = worlds.find((row) => row.id === id);
    go(
      {
        selectedId: id,
        selectedName: world?.name ?? id,
        previewId: null,
        lastSelectedId: id,
      },
      { detail: true },
    );
  }

  /** Close the drawer, returning to the list step it was opened from. */
  function closeDrawer() {
    if (!selectedId) {
      return;
    }
    setPreviewing(false);
    drawerWorldId.current = null;
    closingRef.current = true;
    setClosing(true);
    // Dismiss in place, without replaying the parent list's saved position.
    setSelectedId(null);
    nav.closeDetail({
      section: "worlds",
      state: snapshotRef.current({ selectedId: null, selectedName: null, previewId: null }),
    });
  }

  /**
   * The fields that switch to library search.
   *
   * Returned as a patch rather than written directly, so a filter action records
   * the source switch in the same step as the filter it applies. `snapshot`
   * reads the render's state, which has not changed yet at click time.
   */
  function libraryPatch(): Partial<WorldsState> {
    if (searchMode === "visited") return { searchMode: "library", queryDraft: query, anchor: TOP_ANCHOR, ...leaveDetail() };
    return searchMode === "library" ? {} : { searchMode: "library" as const, query: queryDraft };
  }

  function showLibrary() {
    if (searchMode !== "library") {
      go(libraryPatch());
    }
  }

  function filterAuthor(world: World) {
    const id = world.authorId.trim();
    const name = world.authorName.trim();
    if (!id && !name) {
      return;
    }
    if ((id && id === authorId) || (!id && name === authorName)) {
      go({ ...libraryPatch(), ...leaveDetail(), authorId: "", authorName: "", anchor: TOP_ANCHOR });
      return;
    }
    go({ ...libraryPatch(), ...leaveDetail(), authorId: id, authorName: name || id, anchor: TOP_ANCHOR });
  }

  /**
   * Step to an adjacent world.
   *
   * With a world open this is the same step, a different world: stepping is
   * browsing within a detail, not opening another one, so it rewrites the
   * current entry rather than pushing. That keeps the crumb naming the world
   * actually on screen and leaves the step's parent — the list it was opened
   * from — intact.
   *
   * From a closed list the first press opens a detail instead, exactly as a
   * click would: otherwise it would replace the list step and leave Back and
   * Escape with nowhere to return to.
   */
  function moveSelection(delta: number) {
    if (worlds.length === 0 || delta === 0) {
      return;
    }
    const current = worlds.findIndex((world) => world.id === (selectedId ?? lastSelectedId));
    const nextIndex =
      current < 0
        ? delta > 0
          ? 0
          : worlds.length - 1
        : Math.min(worlds.length - 1, Math.max(0, current + delta));
    const next = worlds[nextIndex];
    if (!next || next.id === selectedId) {
      return;
    }
    resultsRef.current?.scrollToWorld(nextIndex);
    setSelectedId(next.id);
    closingRef.current = false;
    setClosing(false);
    drawerWorldId.current = next.id;
    if (!selectedId) {
      go(
        { selectedId: next.id, selectedName: next.name, previewId: null, drawerScroll: 0 },
        { detail: true },
      );
      return;
    }
    // `opened` is the world on screen now, so the new name has to be passed
    // rather than read from it.
    nav.update({
      section: "worlds",
      state: snapshotRef.current({
        selectedId: next.id,
        selectedName: next.name,
        previewId: null,
        drawerScroll: 0,
      }),
    });
  }

  function openInGame(id: string) {
    if (isCanonicalWorldId(id)) void openExternal(instanceLaunchUrl(id, ownUserId, instanceType));
  }

  function chooseLayout(next: Layout) {
    setLayout(next);
    try {
      localStorage.setItem("vrccm.worldLayout", next);
    } catch {
      // The choice still applies for this visit.
    }
  }

  function chooseCardSize(next: number) {
    const size = Math.min(CARD_SIZE_MAX, Math.max(CARD_SIZE_MIN, next));
    setCardSize(size);
    try {
      localStorage.setItem("vrccm.gallerySize", String(size));
    } catch {
      // The size still applies for this visit.
    }
  }

  /**
   * Off -> include -> exclude -> off for one chip.
   *
   * `excludeId` is what the exclusion list carries (the lowercase chip id the
   * backend compares) while `includeValue` is what the include list stores,
   * which for release chips is the capitalised label. The three states are
   * mutually exclusive, so a chip is never both included and excluded.
   */
  function toggleChip(
    excludeId: string,
    includeValue: string,
    list: string[],
    field: "platforms" | "releaseStatuses",
  ) {
    let nextList = list;
    let nextExclude = exclude;
    if (exclude.includes(excludeId)) {
      nextExclude = exclude.filter((item) => item !== excludeId);
    } else if (list.includes(includeValue)) {
      nextList = list.filter((item) => item !== includeValue);
      nextExclude = [...exclude, excludeId];
    } else {
      nextList = [...list, includeValue];
      nextExclude = exclude.filter((item) => item !== excludeId);
    }
    go({ ...libraryPatch(), ...leaveDetail(), [field]: nextList, exclude: nextExclude, anchor: TOP_ANCHOR } as Partial<WorldsState>);
  }

  function togglePlatform(id: string) {
    toggleChip(id, id, platforms, "platforms");
  }

  function toggleRelease(status: string) {
    toggleChip(status.toLowerCase(), status, releaseStatuses, "releaseStatuses");
  }

  /** The same cycle for a chip backed by a boolean flag. */
  function toggleFlag(
    id: string,
    value: boolean,
    field: "favoritedOnly" | "neverVisited" | "untagged",
  ) {
    let next = value;
    let nextExclude = exclude;
    if (exclude.includes(id)) {
      nextExclude = exclude.filter((item) => item !== id);
    } else if (value) {
      next = false;
      nextExclude = [...exclude, id];
    } else {
      next = true;
      nextExclude = exclude.filter((item) => item !== id);
    }
    go({ ...libraryPatch(), ...leaveDetail(), [field]: next, exclude: nextExclude, anchor: TOP_ANCHOR } as Partial<WorldsState>);
  }

  /** `chip not` / `chip on` / `chip`, plus whether the chip is inverted. */
  function chipState(id: string, included: boolean) {
    const excluded = exclude.includes(id);
    return {
      className: excluded ? "chip not" : included ? "chip on" : "chip",
      pressed: !excluded && included,
      excluded,
    };
  }

  /**
   * Leave the open world when the list changes underneath it.
   *
   * A filter or a new search produces a different list, so the drawer must not
   * travel with the step: recording it still open would put the same world on
   * the trail twice and hide the filter that was just applied.
   *
   * A pinned drawer is different — it is docked beside the list precisely so the
   * list can be re-filtered while reading a world — so it stays.
   */
  function leaveDetail(): Partial<WorldsState> {
    if (!selectedId || pinnedRef.current) {
      return {};
    }
    return { selectedId: null, selectedName: null, previewId: null };
  }

  function filterTag(tag: string, extend: boolean) {
    const same = (item: string) => item.toLowerCase() === tag.toLowerCase();
    let next: string[];
    if (!tag) {
      next = [];
    } else if (extend) {
      next = tags.some(same) ? tags.filter((item) => !same(item)) : [...tags, tag];
    } else if (tags.length === 1 && same(tags[0])) {
      next = [];
    } else {
      next = [tag];
    }
    go({ ...libraryPatch(), ...leaveDetail(), tags: next, anchor: TOP_ANCHOR });
  }

  function applyFilter(filter: SavedFilter) {
    const next = parseSort(filter.sort);
    go({
      searchMode: "library",
      queryDraft: filter.query,
      query: filter.query,
      remoteQuery,
      ...leaveDetail(),
      tags: filter.tags,
      platforms: filter.platforms,
      releaseStatuses: filter.releaseStatuses,
      favoritedOnly: filter.favoritedOnly,
      neverVisited: filter.neverVisited,
      untagged: filter.untagged,
      exclude: filter.exclude ?? [],
      authorId: filter.authorId,
      authorName: filter.authorName,
      sort: next.key,
      sortDesc: next.desc,
      anchor: TOP_ANCHOR,
    });
  }

  function clearFilters() {
    go({
      queryDraft: "",
      query: "",
      ...leaveDetail(),
      tags: [],
      platforms: [],
      releaseStatuses: [],
      favoritedOnly: false,
      neverVisited: false,
      untagged: false,
      exclude: [],
      authorId: "",
      authorName: "",
      sortDesc: false,
      anchor: TOP_ANCHOR,
    });
  }

  /** Leaving the search box commits what was typed and closes the edit group. */
  function commitSearch() {
    if (searchMode === "visited") {
      commitVisitedSearch();
    } else if (searchMode === "vrchat") {
      const next = queryDraft.trim();
      if (next !== remoteQuery) {
        setRemoteQuery(next);
        go({ ...leaveDetail(), queryDraft, remoteQuery: next }, { merge: MERGE_SEARCH });
      }
    } else if (queryDraft !== query) {
      setQuery(queryDraft);
      // A new search is a new list, so the open world closes with it: the crumb
      // should describe the search, not keep naming the world it was opened on.
      go({ ...leaveDetail(), queryDraft, query: queryDraft }, { merge: MERGE_SEARCH });
    }
    // Enter or leaving ends the edit: the next search starts its own step.
    nav.endGroup();
  }

  async function refreshMeta() {
    const owner = ++savedFiltersRequest.current;
    try {
      const filters = await savedFiltersList();
      if (owner === savedFiltersRequest.current) setSavedFilters(filters);
    } catch (reason) {
      if (owner === savedFiltersRequest.current) setError(messageOf(reason));
    }
  }

  async function saveCurrentFilter(name: string) {
    await savedFiltersSave({
      id: 0,
      name,
      query: queryDraft,
      tags,
      platforms,
      releaseStatuses,
      favoritedOnly,
      neverVisited,
      untagged,
      exclude,
      authorId,
      authorName,
      sort: sortValue,
    });
    await refreshMeta();
  }

  async function deleteSavedFilter(id: number) {
    await savedFiltersDelete(id);
    await refreshMeta();
  }

  /** The tag list's active filter with a rename applied to its own entries. */
  function renamedFilterTags(from: string, to: string, current: string[]): string[] {
    const prefix = from.toLowerCase();
    const next: string[] = [];
    for (const tag of current) {
      const value = tag.toLowerCase();
      const mapped = value === prefix || value.startsWith(`${prefix}/`) ? `${to}${tag.slice(from.length)}` : tag;
      if (!next.some((item) => item.toLowerCase() === mapped.toLowerCase())) {
        next.push(mapped);
      }
    }
    return next;
  }

  async function renameTag(from: string, to: string) {
    setError(null);
    try {
      const changed = await tagsRename(from, to);
      setTags((current) => renamedFilterTags(from, to, current));
      setLibraryTick((value) => value + 1);
      await refreshMeta();
      setNotice(`Renamed ${changed} ${changed === 1 ? "world" : "worlds"}`);
    } catch (reason) {
      setError(messageOf(reason));
    }
  }

  async function deleteTag(name: string) {
    setError(null);
    const gone = name.toLowerCase();
    try {
      const changed = await tagsDelete(name);
      setTags((current) => current.filter((tag) => {
        const value = tag.toLowerCase();
        return value !== gone && !value.startsWith(`${gone}/`);
      }));
      setLibraryTick((value) => value + 1);
      await refreshMeta();
      setNotice(`Removed ${name} from ${changed} ${changed === 1 ? "world" : "worlds"}`);
    } catch (reason) {
      setError(messageOf(reason));
    }
  }


  function updateWorld(world: World) {
    setWorlds((current) => current.map((item) => (item.id === world.id ? world : item)));
    setPresenceWorld((current) => (current?.id === world.id ? world : current));
  }

  function publishEdit(world: World) {
    updateWorld(world);
    // A completed write updates data, not navigation. The user may have
    // already dismissed this drawer or moved to another detail.
    if (drawerWorldId.current === world.id) setSelected(world);
  }

  function claimWorld(id: string) {
    if (busyWorldsRef.current.has(id)) {
      return false;
    }
    busyWorldsRef.current.add(id);
    setBusyWorlds(new Set(busyWorldsRef.current));
    return true;
  }

  function releaseWorld(id: string) {
    busyWorldsRef.current.delete(id);
    setBusyWorlds(new Set(busyWorldsRef.current));
  }

  function membershipChanged(ids: string[], inLibrary: boolean) {
    const changed = new Set(ids);
    remote.membershipChanged(changed, inLibrary);
    if (drawerWorldId.current && changed.has(drawerWorldId.current)) drawerGeneration.current++;
    updateMembership(changed, inLibrary);

    // The active filters may have changed while the mutation was in flight.
    // Reload through the cancellable Library and Visited effects.
    setVisitTick((value) => value + 1);
  }

  async function addWorld() {
    const value = input.trim();
    if (!value || addingRef.current) {
      return;
    }
    addingRef.current = true;
    setAdding(true);
    setNotice(null);
    setError(null);
    const stillCurrent = beginOpen();
    try {
      const outcome = await worldAdd(value);
      membershipChanged([outcome.world.id], true);
      if (stillCurrent()) {
        openResult(outcome.world.id, outcome.world.name, true);
        setPreviewing(false);
        setSelected(outcome.world);
      }
      setPresence((live) => live?.worldId === outcome.world.id
        ? { ...live, inLibrary: true, worldName: outcome.world.name || live.worldName } : live);
      if (outcome.ok) {
        setNotice(`Added ${outcome.world.name || outcome.world.id}`);
        setInput((draft) => draft.trim() === value ? "" : draft);
      } else {
        setError(outcome.message);
      }
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      addingRef.current = false;
      setAdding(false);
    }
  }

  async function addById(id: string) {
    if (addingRef.current) {
      return;
    }
    addingRef.current = true;
    setAddingWorldId(id);
    setNotice(null);
    setError(null);
    try {
      const outcome = await worldAdd(id);
      if (outcome.ok) {
        setNotice(`Added ${outcome.world.name || outcome.world.id}`);
        membershipChanged([outcome.world.id], true);
        setSelected((current) => (current?.id === outcome.world.id ? outcome.world : current));

        if (drawerWorldId.current === outcome.world.id) setPreviewing(false);

        // The step still holds the world it opened; it is in the library now,
        // so a later Back must not ask VRChat to preview it again.
        if (drawerWorldId.current === outcome.world.id && applyRef.current.previewId === outcome.world.id) {
          const next = snapshotRef.current({ previewId: null, selectedName: outcome.world.name || null });
          applyRef.current = next;
          if (navRef.current.current?.section === "worlds") {
            navRef.current.update({ section: "worlds", state: next });
          }
        }
      } else {
        setError(outcome.message);
      }
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      addingRef.current = false;
      setAddingWorldId(null);
    }
  }

  async function openRemote(hit: VrchatWorldHit) {
    const stillCurrent = beginOpen();
    setRemoteOpeningId(hit.id);
    setError(null);
    try {
      const world = hit.inLibrary
        ? await worldGet(hit.id)
        : previewCache.current.get(hit.id) ?? (await worldPreview(hit.id));
      if (!stillCurrent()) return;
      if (!hit.inLibrary) {
        previewCache.current.set(world.id, world);
      }
      setRemoteName(world.name || world.id);
      // A remote hit is not in the library rows, so the preview flag is what
      // tells the drawer (and a later restore) to resolve it by preview.
      openResult(world.id, world.name, hit.inLibrary);
    } catch (reason) {
      if (stillCurrent()) setError(messageOf(reason));
    } finally {
      if (stillCurrent()) setRemoteOpeningId(null);
    }
  }

  async function refreshWorld(id: string) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      const outcome = await worldRefresh(id);
      setVisitTick((value) => value + 1);
      updateWorld(outcome.world);
      if (drawerWorldId.current === id) setSelected(outcome.world);
      setNotice(outcome.ok ? null : outcome.message);
      await refreshMeta();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      releaseWorld(id);
    }
  }

  async function favoriteWorld(id: string, favorited: boolean) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      publishEdit(await worldSetFavorite(id, favorited));
      if (applyRef.current.favoritedOnly || applyRef.current.exclude.includes("favorited")) {
        setLibraryTick((value) => value + 1);
      }
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      releaseWorld(id);
    }
  }

  async function saveTags(id: string, next: string[]) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      publishEdit(await worldSetTags(id, next));
      setLibraryTick((value) => value + 1);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      releaseWorld(id);
    }
  }

  async function saveNote(id: string, next: string) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      publishEdit(await worldSetNote(id, next));
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      releaseWorld(id);
    }
  }

  /** Union of user tags across the selection, and whether every world has each. */
  const selectionTags = useMemo(() => {
    if (selection.selected.size === 0) {
      return [];
    }
    const counts = new Map<string, { name: string; seen: number }>();
    for (const world of worlds) {
      if (!selection.selected.has(world.id)) {
        continue;
      }
      for (const tag of world.userTags) {
        const key = tag.toLowerCase();
        const entry = counts.get(key);
        if (entry) {
          entry.seen += 1;
        } else {
          counts.set(key, { name: tag, seen: 1 });
        }
      }
    }
    return [...counts.values()]
      .map((entry) => ({ name: entry.name, all: entry.seen === selection.selected.size }))
      .sort((left, right) => left.name.localeCompare(right.name));
  }, [worlds, selection.selected]);

  async function bulkSetTags(add: string[], remove: string[]) {
    if (!rowsReady || selection.selected.size === 0 || bulkBusy) {
      return;
    }
    setBulkBusy(true);
    setError(null);
    try {
      await worldsSetTags([...selection.selected], add, remove);
      setLibraryTick((value) => value + 1);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBulkBusy(false);
    }
  }

  async function bulkRefresh() {
    if (!rowsReady || selection.selected.size === 0 || bulkBusy) {
      return;
    }
    setBulkBusy(true);
    setError(null);
    setNotice(null);
    setRefreshProgress(null);
    const stop = await listen<RefreshProgress>("worlds-refresh", (event) => {
      setRefreshProgress(event.payload);
    });
    try {
      const report = await worldsRefresh([...selection.selected]);
      setRefreshProgress(null);
      if (report.failed.length === 0) {
        setNotice(`Refreshed ${report.refreshed} ${report.refreshed === 1 ? "world" : "worlds"}`);
      } else {
        const names = report.failed
          .slice(0, 3)
          .map((item) => item.name || item.id)
          .join(", ");
        setNotice(
          `Refreshed ${report.refreshed}, ${report.failed.length} failed: ${names}${report.failed.length > 3 ? ", …" : ""}`,
        );
      }
      setVisitTick((value) => value + 1);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      stop();
      setRefreshProgress(null);
      setBulkBusy(false);
    }
  }

  async function bulkCopyIds() {
    try {
      await navigator.clipboard.writeText([...selection.selected].join("\n"));
      const count = selection.selected.size;
      setNotice(`Copied ${count} ${count === 1 ? "id" : "ids"}`);
    } catch {
      setError("Could not write to the clipboard.");
    }
  }

  async function bulkRemove() {
    if (!rowsReady || selection.selected.size === 0 || bulkBusy) {
      return;
    }
    setBulkBusy(true);
    setError(null);
    try {
      const ids = [...selection.selected];
      const removed = await worldsDelete(ids);
      membershipChanged(ids, false);
      selection.clear();
      if (drawerWorldId.current && ids.includes(drawerWorldId.current)) dismissRemovedWorld();
      setNotice(`Removed ${removed} ${removed === 1 ? "world" : "worlds"}`);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBulkBusy(false);
    }
  }

  function dismissRemovedWorld() {
    const live = navRef.current;
    if (live.current?.section === "worlds" && live.current.state.selectedId === drawerWorldId.current) {
      const next = snapshotRef.current({ selectedId: null, previewId: null, selectedName: null, drawerScroll: 0 });
      applyRef.current = next;
      live.update({ section: "worlds", state: next });
    }
    drawerWorldId.current = null;
    setSelectedId(null);
    setSelected(null);
    setPreviewing(false);
  }

  async function removeWorld(id: string) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      await worldDelete(id);
      membershipChanged([id], false);
      setWorlds((current) => current.filter((world) => world.id !== id));
      if (presence?.worldId === id) {
        setPresence({ ...presence, inLibrary: false });
        setPresenceWorld(null);
      }
      if (drawerWorldId.current === id) dismissRemovedWorld();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      releaseWorld(id);
    }
  }

  useEffect(() => {
    if (!active) {
      return;
    }
    function typingTarget(target: EventTarget | null) {
      return target instanceof HTMLElement && !!target.closest("input, textarea, select");
    }
    function onKey(event: KeyboardEvent) {
      if (pageScrollKey(event, parentRef.current)) {
        return;
      }
      const typing = typingTarget(event.target);
      const focusSearch =
        (event.key === "/" && !event.ctrlKey && !event.metaKey && !event.altKey && !typing) ||
        ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f" && !event.altKey);
      if (focusSearch) {
        event.preventDefault();
        searchRef.current?.focus();
        searchRef.current?.select();
        return;
      }
      if (searchMode !== "library" || !rowsReady) {
        return;
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
        if (typing || document.querySelector(".menu-panel")) {
          return;
        }
        event.preventDefault();
        selection.selectAll();
        return;
      }
      if (typing || event.altKey || event.ctrlKey || event.metaKey || document.querySelector(".menu-panel")) {
        return;
      }
      const columns = layout === "gallery" ? (resultsRef.current?.columns() ?? 1) : 1;
      let delta = 0;
      if (event.key === "ArrowDown") {
        delta = columns;
      } else if (event.key === "ArrowUp") {
        delta = -columns;
      } else if (layout === "gallery" && event.key === "ArrowRight") {
        delta = 1;
      } else if (layout === "gallery" && event.key === "ArrowLeft") {
        delta = -1;
      }
      if (delta === 0) {
        return;
      }
      event.preventDefault();
      moveSelection(delta);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, layout, selectedId, worlds, selection, searchMode, rowsReady]);

  const inVisited = searchMode === "visited";
  const activeSort = inVisited ? visitSort.key : sort;
  const inverted = inVisited ? visitSort.inverted : sortDesc;
  const arrow = sortArrow(activeSort, inverted);

  function changeSort(key: SortKey, reverse: boolean) {
    if (inVisited) {
      go({ visitSort: { key: key as VisitSort["key"], inverted: reverse }, anchor: TOP_ANCHOR });
    } else {
      go({ sort: key, sortDesc: reverse, anchor: TOP_ANCHOR });
    }
  }

  return (
    <div className={drawerPinned && selected ? "workspace pinned" : "workspace"}>
      <aside className="tag-rail" aria-label="Filters">
        {presence ? (
          <PresenceCard
            presence={presence}
            world={presenceWorld}
            thumbPath={presenceThumb}
            adding={adding}
            onOpen={showPresence}
            onAdd={addPresence}
          />
        ) : null}
        <div className="rail-tools">
          <form
            className="add-form"
            onSubmit={(event) => {
              event.preventDefault();
              void addWorld();
            }}
          >
            <input
              value={input}
              placeholder="World id or link"
              onChange={(event) => setInput(event.target.value)}
              aria-label="World id or link"
            />
            <button type="submit" className="primary" disabled={adding || input.trim().length === 0}>
              Add
            </button>
          </form>
          {/* One row per filter family rather than a single wrapping row, so a
              fourth chip never orphans itself onto a line of its own. */}
          <div className="rail-chips">
            <div className="rail-chip-row">
              {PLATFORM_FILTERS.map((platform) => {
                const state = chipState(platform.id, platforms.includes(platform.id));
                return (
                  <button
                    key={platform.id}
                    type="button"
                    className={state.className}
                    aria-pressed={state.pressed}
                    aria-label={state.excluded ? `${platform.label} (excluded)` : undefined}
                    title={state.excluded ? "Excluded: this filter is inverted" : undefined}
                    onClick={() => togglePlatform(platform.id)}
                  >
                    {platform.label}
                  </button>
                );
              })}
            </div>
            <div className="rail-chip-row">
              {RELEASE_FILTERS.map((status) => {
                const state = chipState(status.toLowerCase(), releaseStatuses.includes(status));
                return (
                  <button
                    key={status}
                    type="button"
                    className={state.className}
                    aria-pressed={state.pressed}
                    aria-label={state.excluded ? `${status} (excluded)` : undefined}
                    title={state.excluded ? "Excluded: this filter is inverted" : undefined}
                    onClick={() => toggleRelease(status)}
                  >
                    {status}
                  </button>
                );
              })}
            </div>
            <div className="rail-chip-row">
              <button
                type="button"
                className={chipState("favorited", favoritedOnly).className}
                aria-pressed={chipState("favorited", favoritedOnly).pressed}
                aria-label={exclude.includes("favorited") ? "Favorited (excluded)" : undefined}
                title={exclude.includes("favorited") ? "Excluded: this filter is inverted" : undefined}
                onClick={() => toggleFlag("favorited", favoritedOnly, "favoritedOnly")}
              >
                Favorited
              </button>
              <button
                type="button"
                className={chipState("never_visited", neverVisited).className}
                aria-pressed={chipState("never_visited", neverVisited).pressed}
                aria-label={exclude.includes("never_visited") ? "Unvisited (excluded)" : undefined}
                title={
                  exclude.includes("never_visited")
                    ? "Excluded: this filter is inverted"
                    : "Worlds with no visit recorded"
                }
                onClick={() => toggleFlag("never_visited", neverVisited, "neverVisited")}
              >
                Unvisited
              </button>
              <button
                type="button"
                className={chipState("untagged", untagged).className}
                aria-pressed={chipState("untagged", untagged).pressed}
                aria-label={exclude.includes("untagged") ? "Untagged (excluded)" : undefined}
                title={
                  exclude.includes("untagged")
                    ? "Excluded: this filter is inverted"
                    : "Worlds with none of your tags"
                }
                onClick={() => toggleFlag("untagged", untagged, "untagged")}
              >
                Untagged
              </button>
            </div>
          </div>
        </div>
        <TagRail
          tags={tagCounts}
          selected={tags}
          onSelect={filterTag}
          onRename={renameTag}
          onDelete={deleteTag}
        />
      </aside>
      <section className="library">
        <div className="search-row">
          <input
            ref={searchRef}
            className="search"
            value={queryDraft}
            placeholder={searchMode === "library" ? "Search worlds, #tags, AND / OR / NOT" : searchLabel}
            onChange={(event) => setQueryDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                commitSearch();
              }
            }}
            onBlur={commitSearch}
            aria-label={searchLabel}
          />
          <div className="switcher" role="group" aria-label="Search source">
            <button
              type="button"
              className={searchMode === "library" ? "on" : undefined}
              aria-pressed={searchMode === "library"}
              onClick={showLibrary}
            >
              Library
            </button>
            <button
              type="button"
              className={searchMode === "visited" ? "on" : undefined}
              aria-pressed={searchMode === "visited"}
              onClick={() => {
                if (searchMode !== "visited") {
                  go({ ...leaveDetail(), searchMode: "visited", queryDraft: visitedQuery, anchor: TOP_ANCHOR });
                }
              }}
            >
              Visited
            </button>
            <button
              type="button"
              className={searchMode === "vrchat" ? "on" : undefined}
              aria-pressed={searchMode === "vrchat"}
              onClick={() => {
                if (searchMode !== "vrchat") {
                  go(searchMode === "visited" ? { ...leaveDetail(), searchMode: "vrchat", queryDraft: remoteQuery } : { searchMode: "vrchat" });
                }
              }}
            >
              VRChat
            </button>
          </div>
          {searchMode === "library" ? (
            <SavedMenu
              filters={savedFilters}
              filtersActive={filtersActive}
              onApply={applyFilter}
              onSave={saveCurrentFilter}
              onDelete={deleteSavedFilter}
            />
          ) : null}
        </div>
        {searchMode !== "library" ? <p className="hint search-hint">Library filters are paused.</p> : null}
        {searchMode === "library" && (tags.length > 0 || filtersActive) ? (
          <div className="chip-row active-tags">
            {authorName ? (
              <button
                type="button"
                className="tag-pill on"
                aria-label={`Remove ${authorName}`}
                onClick={() => go({ authorId: "", authorName: "", anchor: TOP_ANCHOR })}
              >
                <span className="tag-leaf">{authorName}</span>
                <span className="tag-pill-mark" aria-hidden="true">
                  ×
                </span>
              </button>
            ) : null}
            {tags.map((tag) => (
              <button
                key={tag}
                type="button"
                className="tag-pill on"
                aria-label={`Remove ${tag}`}
                onClick={() =>
                  go({ ...leaveDetail(), tags: tags.filter((item) => item !== tag), anchor: TOP_ANCHOR })
                }
              >
                <TagName name={tag} />
                <span className="tag-pill-mark" aria-hidden="true">
                  ×
                </span>
              </button>
            ))}
            {filtersActive ? (
              <button type="button" className="chip clear-filters" onClick={clearFilters}>
                Clear
              </button>
            ) : null}
          </div>
        ) : null}
        {searchMode === "library" && rowsReady && selection.active ? (
          <SelectionBar
            count={selection.selected.size}
            tags={selectionTags}
            busy={bulkBusy}
            progress={refreshProgress}
            onAddTag={(tag) => void bulkSetTags([tag], [])}
            onRemoveTag={(tag) => void bulkSetTags([], [tag])}
            onRefresh={() => void bulkRefresh()}
            onCopyIds={() => void bulkCopyIds()}
            onRemove={() => void bulkRemove()}
            onClear={() => selection.clear()}
          />
        ) : null}
        <div className="list-meta">
          {/* The bar carries its own count, so the plain one steps aside. The row
              itself stays so the sort controls do not jump when selecting. */}
          <span>
            {searchMode === "vrchat"
              ? remoteSignedIn === false
                ? null
                : remoteLoading
                  ? "Searching VRChat…"
                  : remoteQuery.length < 2
                    ? null
                    : `${remoteHits.length} ${remoteHits.length === 1 ? "world" : "worlds"}`
              : searchMode === "visited"
                ? recentVisits ? `${visitedWorlds.length} ${visitedWorlds.length === 1 ? "world" : "worlds"}` : visitError ? null : "Loading visits…"
              : selection.active
                ? null
                : rowsReady
                  ? countLabel
                  : libraryError ? null : "Loading library…"}
          </span>
          <div className="meta-side">
            {notice ? <span className="notice">{notice}</span> : null}
            {searchMode !== "vrchat" ? (
            <>
            <label className="sort">
              <select
                value={activeSort}
                aria-label="Sort"
                onChange={(event) => {
                  // Each key starts at its natural direction.
                  changeSort(event.target.value as SortKey, false);
                }}
              >
                {!inVisited && <option value="added">Recently added</option>}
                <option value="visited">Recently visited</option>
                <option value="myvisits">Most visited by me</option>
                <option value="timespent">Time spent by me</option>
                <option value="photos">Photos taken</option>
                <option value="name">Name</option>
                {!inVisited && (
                  <>
                    <option value="updated">Updated</option>
                    <option value="visits">Visits (worldwide)</option>
                    <option value="favorites">Favorites</option>
                    <option value="created">Created</option>
                  </>
                )}
              </select>
            </label>
            <button
              type="button"
              className="sort-direction"
              aria-label="Sort direction"
              aria-pressed={inverted}
              title={arrow === "\u2193" ? "Descending" : "Ascending"}
              onClick={() => changeSort(activeSort, !inverted)}
            >
              {arrow}
            </button>
            <div className="switcher" role="group" aria-label={searchMode === "visited" ? "Visited layout" : "Library layout"}>
              <button
                type="button"
                className={layout === "list" ? "on" : undefined}
                aria-pressed={layout === "list"}
                onClick={() => chooseLayout("list")}
              >
                List
              </button>
              <button
                type="button"
                className={layout === "gallery" ? "on" : undefined}
                aria-pressed={layout === "gallery"}
                onClick={() => chooseLayout("gallery")}
              >
                Gallery
              </button>
            </div>
            {layout === "gallery" ? (
              <label className="scale">
                Size
                <input
                  type="range"
                  min={CARD_SIZE_MIN}
                  max={CARD_SIZE_MAX}
                  step={20}
                  value={cardSize}
                  aria-label="Card size"
                  onChange={(event) => chooseCardSize(Number(event.target.value))}
                />
              </label>
            ) : null}
            </>
            ) : null}
          </div>
        </div>
        {error ? <p className="banner">{error}</p> : null}

        <div className="list" ref={parentRef}>
          {searchMode === "vrchat" ? (
            remoteSignedIn === false ? (
              <VrchatSearchList
                query=""
                hits={[]}
                loading={false}
                error="Sign in to VRChat in Settings first."
                hasMore={false}
                addingId={null}
                openingId={null}
                selectedId={null}
                onAdd={() => {}}
                onOpen={() => {}}
                onMore={() => {}}
                onOpenSettings={onOpenSettings}
              />
            ) : (
              <VrchatSearchList
                query={remoteQuery}
                hits={remoteHits}
                loading={remoteLoading || remoteSignedIn === null}
                error={remote.error}
                hasMore={remote.hasMore}
                addingId={addingWorldId}
                openingId={remoteOpeningId}
                selectedId={selectedId}
                onAdd={(hit) => void addById(hit.id)}
                onOpen={(hit) => void openRemote(hit)}
                onMore={remote.loadMore}
                onOpenSettings={onOpenSettings}
              />
            )
          ) : searchMode === "visited" && (visitError || !visitedWorlds.length) ? (
            <div className="empty">{visitError ?? (!recentVisits ? "Loading visits…" : visitedQuery.trim() ? "No visited worlds match your search." : "No visits recorded yet.")}</div>
          ) : searchMode === "library" && !rowsReady ? (
            <div className="empty">
              {libraryError ? (
                <div role="alert">
                  <p>{libraryError}</p>
                  <button type="button" onClick={() => setLibraryTick((value) => value + 1)}>Retry</button>
                </div>
              ) : "Loading worlds…"}
            </div>
          ) : searchMode === "library" && worlds.length === 0 ? (
            <div className="empty">
              {filtersActive
                ? "No worlds match these filters."
                : "No worlds yet. Paste a world id or a vrchat.com link."}
            </div>
          ) : (
            <WorldResults
              ref={resultsRef}
              worlds={searchMode === "visited" ? visitedWorlds : worlds}
              onAdd={addById}
              addingId={addingWorldId}
              layout={layout}
              cardSize={cardSize}
              active={active}
              scrollRef={parentRef}
              selectedId={selectedId}
              lastSelectedId={lastSelectedId}
              picked={selection.selected}
              busyIds={busyWorlds}
              onSelect={selectWorld}
              onFilterAuthor={filterAuthor}
              onFilterTag={filterTag}
              onOpenInGame={openInGame}
              onFavorite={(id, favorited) => void favoriteWorld(id, favorited)}
              onEditTags={openCardPalette}
              onContextMenu={openCardMenu}
              paletteId={cardPaletteId}
              paletteControls={cardPaletteDialogId}
            />
          )}
        </div>
      </section>
      {cardMenu && cardMenuWorld ? (
        <WorldContextMenu
          key={`menu-${cardMenuWorld.id}`}
          world={cardMenuWorld}
          busy={busyWorlds.has(cardMenuWorld.id)}
          x={cardMenu.x}
          y={cardMenu.y}
          menuRef={cardMenuAnchor}
          paletteOpen={cardPaletteId === cardMenuWorld.id}
          onClose={closeCardMenu}
          onFavorite={(id, favorited) => void favoriteWorld(id, favorited)}
          onOpenInGame={openInGame}
          onCopy={(kind) => void copyWorld(cardMenuWorld, kind)}
          onDelete={(id) => {
            closeCardMenu();
            void removeWorld(id);
          }}
        />
      ) : null}
      {/* The `palette-` key prefix is load-bearing: the drawer below is keyed on
          the same world id, so right-clicking a world that is also open in the
          drawer gave React two siblings with an identical key. That clash made
          reconciliation lose the portal's DOM node, and the picker was left
          orphaned in `body` with no fiber pointing at it — on screen forever and
          dismissed by nothing, because every handler it owned went with it. */}
      {cardPaletteId && cardPaletteWorld ? (
        <TagPaletteDialog
          key={`palette-${cardPaletteWorld.id}`}
          id={cardPaletteDialogId}
          anchorRef={cardPalettePlacement === "right" ? cardMenuAnchor : cardPaletteAnchor}
          placement={cardPalettePlacement}
          tags={cardPaletteWorld.userTags}
          busy={busyWorlds.has(cardPaletteWorld.id)}
          onChange={(next) => void saveTags(cardPaletteWorld.id, next)}
          onClose={closeCardPalette}
        />
      ) : null}
      {selected ? (
        <WorldDrawer
          key={selected.id}
          drawerRef={drawerRef}
          world={selected}
          busy={previewing ? addingWorldId === selected.id : busyWorlds.has(selected.id)}
          onOpenPicture={onOpenPicture ? (path) => onOpenPicture(path, selected.id, selected.name) : undefined}
          onOpenWorldGallery={onOpenWorldGallery}
          closing={closing}
          pinned={drawerPinned}
          onTogglePinned={() => setDrawerPinned((value) => !value)}
          onExited={() => {
            if (!closingRef.current) {
              return;
            }
            closingRef.current = false;
            setSelected(null);
            setClosing(false);
          }}
          onFavorite={(id, favorited) => void favoriteWorld(id, favorited)}
          onRefresh={(id) => void refreshWorld(id)}
          onDelete={(id) => void removeWorld(id)}
          onTags={(id, next) => void saveTags(id, next)}
          onNote={(id, next) => void saveNote(id, next)}
          onFilterTag={filterTag}
          onFilterAuthor={() => filterAuthor(selected)}
          preview={previewing}
          onAdd={() => {
            if (selected) {
              void addById(selected.id);
            }
          }}
        />
      ) : null}
    </div>
  );
}

function PresenceCard({
  presence,
  world,
  thumbPath,
  adding,
  onOpen,
  onAdd,
}: {
  presence: Presence;
  world: World | null;
  thumbPath: string | null;
  adding: boolean;
  onOpen: () => void;
  onAdd: () => void;
}) {
  const [thumbFailed, setThumbFailed] = useState(false);
  useEffect(() => {
    setThumbFailed(false);
  }, [thumbPath]);

  const hasBg = Boolean(thumbPath && !thumbFailed);
  const title = world?.name || presence.worldName || presence.worldId;
  const className = hasBg ? "presence-card has-bg" : "presence-card";
  const background = hasBg && thumbPath ? (
    <img
      className="presence-bg"
      alt=""
      src={convertFileSrc(thumbPath)}
      onError={() => setThumbFailed(true)}
    />
  ) : null;

  if (presence.inLibrary) {
    return (
      <button type="button" className={className} onClick={onOpen}>
        {background}
        <span className="presence-content">
          <span className="presence-kicker">In world</span>
          <span className="presence-name">{title}</span>
          {world?.authorName ? <span className="presence-sub">{world.authorName}</span> : null}
        </span>
      </button>
    );
  }

  return (
    <div className={className}>
      {background}
      <div className="presence-content">
        <span className="presence-kicker">In world</span>
        <span className="presence-name">{title}</span>
        <div className="presence-foot">
          <span className="presence-sub">Not in the library</span>
          <button
            type="button"
            className="secondary presence-add"
            onClick={onAdd}
            disabled={adding}
            aria-label="Add current world to library"
          >
            {adding ? "Adding…" : "Add"}
          </button>
        </div>
      </div>
    </div>
  );
}

function messageOf(reason: unknown): string {
  if (typeof reason === "string") {
    return reason;
  }
  if (reason instanceof Error) {
    return reason.message;
  }
  return "Something went wrong.";
}

