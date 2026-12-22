import { listen } from "@tauri-apps/api/event";
import { useVirtualizer } from "@tanstack/react-virtual";
import { forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";

import { picturesCount, picturesGet, picturesMonths, picturesReindex, picturesReindexIfEmpty, picturesSearch, pictureSetFavorite, worldGet } from "../api";
import { PictureViewer } from "../components/PictureViewer";
import { TileLetter } from "../components/TileLetter";
import { pageScrollKey } from "../keyboardScroll";
import { createPicturesState, galleryState, MERGE_SEARCH, picturesKey, TOP_ANCHOR, type HistoryAnchor, type PicturesState } from "../navigation";
import { anchorOffset, anchorScrollTop, drawnRow, reflowAnchor } from "../scrollAnchor";
import { reportThumbError, requestThumbs, seedThumbs, thumbSrc, useThumb } from "../thumbStore";
import type { Navigation } from "../useNavigation";
import type { IndexProgress, MonthCount, Picture, PictureDetail, PictureSort } from "../types";

const CARD_SIZE_MIN = 160;
const CARD_SIZE_MAX = 520;
const CARD_SIZE_DEFAULT = 320;
const GALLERY_GAP = 10;
const GALLERY_PAD = 10;
const MONTH_HEADER_HEIGHT = 34;
/** Coalesce the viewport into one request while the grid settles. */
const THUMB_REQUEST_DEBOUNCE = 80;
/** Pixels per millisecond. Above this the grid is flinging and only paints blocks. */
const THUMB_FLING_VELOCITY = 2.5;
const NO_PICTURES: Picture[] = [];
const NO_MONTHS: MonthCount[] = [];
let checkedEmptyLibrary = false;

const MONTH_LABELS = [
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

function monthOf(picture: Picture): string {
  return picture.takenAt ? picture.takenAt.slice(0, 7) : "";
}

function monthName(month: string): string {
  const [, value] = month.split("-");
  const index = Number(value) - 1;
  if (!Number.isInteger(index) || index < 0 || index > 11) {
    return month;
  }
  return MONTH_LABELS[index];
}

function monthLabel(month: string): string {
  const [year, value] = month.split("-");
  const index = Number(value) - 1;
  if (!year || !Number.isInteger(index) || index < 0 || index > 11) {
    return month;
  }
  return `${MONTH_LABELS[index]} ${year}`;
}

// Listen for intent rather than scroll events, which also fire for our own
// writes and when a shorter virtual layout clamps the viewport.
function watchScrollIntent(node: HTMLElement, cancel: () => void) {
  const onKey = (event: KeyboardEvent) => {
    if (["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(event.key)) {
      cancel();
    }
  };
  const onPointer = (event: PointerEvent) => {
    if (event.target === node || event.button === 1) cancel();
  };
  node.addEventListener("wheel", cancel, { passive: true });
  node.addEventListener("touchstart", cancel, { passive: true });
  node.addEventListener("pointerdown", onPointer);
  node.addEventListener("keydown", onKey);
  return () => {
    node.removeEventListener("wheel", cancel);
    node.removeEventListener("touchstart", cancel);
    node.removeEventListener("pointerdown", onPointer);
    node.removeEventListener("keydown", onKey);
  };
}

function readCardSize(): number {
  try {
    const value = Number(localStorage.getItem("vrccm.pictureSize"));
    if (value >= CARD_SIZE_MIN && value <= CARD_SIZE_MAX) {
      return value;
    }
  } catch {
    // Use the default size.
  }
  return CARD_SIZE_DEFAULT;
}

export function PicturesView({
  active,
  nav,
  state,
  token,
  onOpenWorld,
  onWorldAdded,
}: {
  active: boolean;
  nav: Navigation;
  /** The step to apply. Null while another section is showing. */
  state: PicturesState | null;
  /** Changes whenever `state` must be applied. */
  token: number;
  onOpenWorld: (id: string, name?: string | null) => void;
  onWorldAdded: () => void;
}) {
  const init = state ?? createPicturesState();
  const [queryDraft, setQueryDraft] = useState(init.queryDraft);
  const [query, setQuery] = useState(init.query);
  const [sort, setSort] = useState<PictureSort>(init.sort);
  const [worldFilter, setWorldFilter] = useState<string | null>(init.worldFilter);
  const [worldFilterName, setWorldFilterName] = useState(init.worldFilterName);
  const [months, setMonths] = useState<string[]>(init.months);
  const [activeYear, setActiveYear] = useState(init.activeYear);
  const [showWithoutMetadata, setShowWithoutMetadata] = useState(init.showWithoutMetadata);
  const [showStickers, setShowStickers] = useState(init.showStickers);
  const [favoritedOnly, setFavoritedOnly] = useState(init.favoritedOnly);
  // History owns the selection. Keep the last entry mounted while another
  // section is active, including the origin of an unresolved external open.
  const lastActive = useRef(init);
  useLayoutEffect(() => {
    if (state) lastActive.current = state;
  }, [state]);
  const entry = state ?? lastActive.current;
  const { openPath, openTitle, externalOpen, lastPath } = entry;

  const [counts, setMonthCounts] = useState<MonthCount[]>([]);
  const [visibleMonth, setVisibleMonth] = useState("");
  const [rows, setRows] = useState<Picture[]>([]);
  const [cardSize, setCardSize] = useState(readCardSize);
  const [indexing, setIndexing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pictureError, setPictureError] = useState<{ path: string; message: string } | null>(null);
  const savingFavorites = useRef(new Map<string, boolean>());
  // Only writes overlapping the outstanding read need to override its rows.
  const searchFavorites = useRef<Map<string, boolean> | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [refreshToken, setRefreshToken] = useState(0);
  const [progress, setProgress] = useState<IndexProgress | null>(null);
  const [libraryTick, setLibraryTick] = useState(0);
  const publishedRef = useRef(0);


  /**
   * The filter the loaded rows and month counts answer. A restore may only
   * prune months or close an open photo against data for its own filter, so
   * leftovers from the step before cannot undo it.
   */
  const [rowsFor, setRowsFor] = useState("");
  const [countsFor, setCountsFor] = useState("");
  const knownPaths = useRef<Set<string> | null>(null);
  const [freshPaths, setFreshPaths] = useState<Set<string>>(new Set());

  const listRef = useRef<HTMLDivElement>(null);
  const gridRef = useRef<PictureGridHandle>(null);
  const [listWidth, setListWidth] = useState(0);
  const [listReady, setListReady] = useState(false);
  const detailRef = useRef<HTMLDivElement>(null);
  const [detailsPinned, setDetailsPinned] = useState(false);

  const searchTimer = useRef(0);
  const [detail, setDetail] = useState<PictureDetail | null>(null);
  const [detailError, setDetailError] = useState<{ path: string; message: string } | null>(null);
  // Bumped when a picture's file changed on disk, so the detail refetches.
  const [detailTick, setDetailTick] = useState(0);

  const pendingAnchor = useRef(init.anchor);
  const pendingDetailScroll = useRef<{ path: string; top: number } | null>(null);

  const narrowed =
    query.trim().length > 0 ||
    !!worldFilter ||
    months.length > 0 ||
    showWithoutMetadata ||
    showStickers ||
    favoritedOnly;

  const filterKey = picturesKey({
    ...entry, query, sort, worldFilter, months, showWithoutMetadata, showStickers, favoritedOnly,
  });
  const monthKey = JSON.stringify([query, worldFilter ?? "", showWithoutMetadata, showStickers, favoritedOnly]);
  // During a history jump the destination arrives a render before local filters.
  const currentFilter = active && state !== null && picturesKey(state) === filterKey;
  const monthCounts = countsFor === monthKey ? counts : NO_MONTHS;
  const rowsReady = rowsFor === filterKey && (!active || currentFilter);
  const pictures = rowsReady ? rows : NO_PICTURES;
  const listed = openPath ? pictures.find((picture) => picture.path === openPath) : null;
  const opened = listed ?? (externalOpen && detail?.path === openPath ? { ...detail, thumb: null } : null);
  const lookupError = detailError?.path === openPath ? detailError.message : null;

  /**
   * Build the step for what is on screen right now.
   *
   * Read live rather than kept in state: the scroll anchor comes from the grid
   * at this instant, so a step remembers where it actually was when it was
   * left, not where it was when it was recorded. `patch` overlays a change a
   * handler is about to make, which is how an action records its destination.
   */
  const snapshot = useCallback(
    (patch: Partial<PicturesState> = {}): PicturesState => ({
      queryDraft,
      query,
      sort,
      worldFilter,
      worldFilterName,
      months,
      activeYear,
      showWithoutMetadata,
      showStickers,
      favoritedOnly,
      openPath,
      openTitle: opened ? opened.worldName || opened.fileName : openTitle,
      lastPath,
      externalOpen,
      anchor: pendingAnchor.current ?? (rowsReady ? gridRef.current?.captureAnchor() : null) ?? null,
      detailScroll: pendingDetailScroll.current?.path === openPath
        ? pendingDetailScroll.current.top
        : detailRef.current?.scrollTop ?? 0,
      ...patch,
    }),
    [
      queryDraft,
      query,
      sort,
      worldFilter,
      worldFilterName,
      months,
      activeYear,
      showWithoutMetadata,
      showStickers,
      favoritedOnly,
      openPath,
      opened,
      openTitle,
      externalOpen,
      lastPath,
      rowsReady,
    ],
  );

  const snapshotRef = useRef(snapshot);
  snapshotRef.current = snapshot;

  useEffect(
    () =>
      nav.registerCapture("pictures", () => ({
        section: "pictures",
        state: snapshotRef.current(),
      })),
    [nav.registerCapture],
  );

  /**
   * Record a deliberate change.
   *
   * The destination is the live state with the change applied, so a step is
   * always exactly what the user is about to see, and a change of several
   * fields is still one step. A detail remembers the step it was opened from,
   * so closing it returns to that list rather than to the previous photo.
   */
  const { navigate, detailParent, update, closeDetail } = nav;
  const go = useCallback(
    (patch: Partial<PicturesState>, options?: { detail?: boolean; merge?: string | null }) => {
      const next = snapshotRef.current(patch);
      navigate(
        { section: "pictures", state: next },
        { parent: options?.detail ? detailParent() : null, merge: options?.merge ?? null },
      );
      // Record the outgoing capture before queuing the new filter's position.
      if (patch.anchor !== undefined && picturesKey(next) !== filterKey) {
        gridRef.current?.cancelRestore();
        pendingAnchor.current = patch.anchor;
      }
      setPictureError(null);
    },
    [navigate, detailParent, filterKey],
  );

  /** Change the current step instead of adding one: stepping between photos. */
  const stay = useCallback(
    (patch: Partial<PicturesState>) => {
      update({ section: "pictures", state: snapshotRef.current(patch) });
    },
    [update],
  );

  useLayoutEffect(() => {
    const node = listRef.current;
    if (!node) {
      return;
    }
    const update = () => {
      const next = node.clientWidth;
      setListReady(next > 0 && node.clientHeight > 0);
      if (next > 0) {
        setListWidth(next);
      }
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlistenIndex: (() => void) | undefined = undefined;
    let unlistenAdded: (() => void) | undefined = undefined;
    void listen<IndexProgress>("pictures-index", (event) => {
      if (cancelled) {
        return;
      }
      const next = event.payload;
      setProgress(next);
      setIndexing(next.total > 0 && next.done < next.total);
      if (next.published !== publishedRef.current) {
        publishedRef.current = next.published;
        setLibraryTick((value) => value + 1);
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlistenIndex = stop;
      }
    });
    void listen("picture-added", () => {
      if (!cancelled) {
        setLibraryTick((value) => value + 1);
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
      unlistenIndex?.();
      unlistenAdded?.();
    };
  }, []);

  useEffect(() => {
    if (checkedEmptyLibrary) {
      return;
    }
    checkedEmptyLibrary = true;
    let cancelled = false;
    let started = false;
    void (async () => {
      try {
        const count = await picturesCount();
        if (cancelled || count > 0) {
          return;
        }
        started = true;
        setIndexing(true);
        setProgress(null);
        const report = await picturesReindexIfEmpty();
        if (cancelled) {
          return;
        }
        const changed = report.added + report.updated + report.removed;
        if (report.messages.length > 0) {
          setNotice(report.messages[0]);
        } else if (changed > 0) {
          setNotice(`Indexed ${report.added} new, updated ${report.updated}, removed ${report.removed}.`);
        }
      } catch (reason) {
        if (!cancelled) {
          setNotice(messageOf(reason));
        }
      } finally {
        if (!cancelled && started) {
          setIndexing(false);
          setLibraryTick((value) => value + 1);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (refreshToken === 0) {
      return;
    }
    let cancelled = false;
    setIndexing(true);
    setProgress(null);
    setNotice(null);
    void picturesReindex()
      .then((report) => {
        if (cancelled) {
          return;
        }
        const changed = report.added + report.updated + report.removed;
        if (report.messages.length > 0) {
          setNotice(report.messages[0]);
        } else if (changed > 0) {
          setNotice(`Indexed ${report.added} new, updated ${report.updated}, removed ${report.removed}.`);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setNotice(messageOf(reason));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setIndexing(false);
          setLibraryTick((value) => value + 1);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [refreshToken]);

  useEffect(() => {
    let cancelled = false;
    picturesMonths(query, worldFilter ?? "", showWithoutMetadata, showStickers, favoritedOnly)
      .then((rows) => {
        if (!cancelled) {
          setMonthCounts(rows);
          setCountsFor(monthKey);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setMonthCounts([]);
          setCountsFor("");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [libraryTick, query, worldFilter, showWithoutMetadata, showStickers, favoritedOnly, monthKey]);

  // A pruned selection changes the destination. Wait for its rows before
  // reconciling a missing photo or spending the saved anchor.
  const prunedMonths = useMemo(() => {
    if (!months.length || !monthCounts.length) return null;
    const available = new Set(monthCounts.map((row) => row.month));
    const kept = months.filter((month) => available.has(month));
    return kept.length === months.length ? null : kept;
  }, [months, monthCounts]);
  useEffect(() => {
    if (!currentFilter || !prunedMonths) return;
    setMonths(prunedMonths);
    stay({ months: prunedMonths });
  }, [currentFilter, prunedMonths, stay]);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    const edits = new Map(savingFavorites.current);
    searchFavorites.current = edits;
    picturesSearch(query, sort, worldFilter ?? "", months, showWithoutMetadata, showStickers, favoritedOnly)
      .then((rows) => {
        if (cancelled) {
          return;
        }
        setRowsFor(filterKey);
        const known = knownPaths.current;
        if (known === null) {
          knownPaths.current = new Set(rows.map((row) => row.path));
          setFreshPaths(new Set());
        } else {
          const arrived = new Set<string>();
          for (const row of rows) {
            if (!known.has(row.path)) {
              arrived.add(row.path);
              known.add(row.path);
            }
          }
          setFreshPaths(arrived);
        }
        searchFavorites.current = null;
        setRows(edits.size === 0 ? rows : rows.map((row) => {
          const favorited = edits.get(row.path);
          return favorited === undefined ? row : { ...row, favorited };
        }));
        // The rows carry their cached tiles, so seeding here means a warm
        // library paints without a thumbs round trip.
        seedThumbs(rows);
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          searchFavorites.current = null;
          setError(messageOf(reason));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [query, sort, worldFilter, months, showWithoutMetadata, showStickers, favoritedOnly, libraryTick, filterKey]);

  useEffect(() => {
    setDetail(null);
    setDetailError(null);
    if (!openPath) return;
    let cancelled = false;
    picturesGet(openPath)
      .then((row) => {
        if (!cancelled) {
          if (row.path !== openPath) throw new Error("That picture is unavailable.");
          // A favorite write can already have returned a newer full detail.
          setDetail((current) => current?.path === openPath ? current : row);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setDetailError({ path: openPath, message: messageOf(reason) });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [openPath, detailTick]);

  useEffect(() => {
    // Only an outside open may outlive the filter. A missing gallery item
    // repairs this entry, not its parent or a different section's live step.
    if (!currentFilter || prunedMonths || !openPath || listed) return;
    if (externalOpen ? !lookupError : !rowsReady) return;
    setPictureError({ path: openPath, message: lookupError ?? "That picture is no longer in these results." });
    pendingDetailScroll.current = null;
    update({ section: "pictures", state: galleryState(snapshotRef.current()) });
  }, [currentFilter, prunedMonths, openPath, listed, externalOpen, lookupError, rowsReady, update]);

  /**
   * Apply a step.
   *
   * The single write path for history state: Back, Forward, a breadcrumb jump
   * and a link from another section all arrive here. A change this view made
   * itself does not, because it is already on screen.
   */
  useLayoutEffect(() => {
    window.clearTimeout(searchTimer.current);
    gridRef.current?.cancelRestore();
    pendingAnchor.current = state?.anchor ?? null;
    pendingDetailScroll.current = state?.openPath ? { path: state.openPath, top: state.detailScroll } : null;
    setPictureError(null);
    if (!state) return;
    setQueryDraft(state.queryDraft);
    setQuery(state.query);
    setSort(state.sort);
    setWorldFilter(state.worldFilter);
    setWorldFilterName(state.worldFilterName);
    setMonths(state.months);
    setActiveYear(state.activeYear);
    setShowWithoutMetadata(state.showWithoutMetadata);
    setShowStickers(state.showStickers);
    setFavoritedOnly(state.favoritedOnly);

    return () => window.clearTimeout(searchTimer.current);
    // Keyed on the token: a step this view recorded is already applied.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token]);

  /**
   * Put a restored list back where it was.
   *
   * Waits for rows for this filter and for a measured layout, because a
   * virtualizer cannot scroll to an item it has not measured. This runs once
   * per restore: the anchor is cleared as soon as it is used.
   */
  const gridReady = currentFilter && !prunedMonths && rowsReady && listReady;
  useLayoutEffect(() => {
    const anchor = pendingAnchor.current;
    const node = listRef.current;
    if (!anchor || !gridReady || !node || node.clientWidth !== listWidth || !node.clientHeight) return;
    if (gridRef.current) {
      gridRef.current.restoreAnchor(anchor);
      pendingAnchor.current = null;
    }
  }, [token, gridReady, filterKey, listWidth, pictures]);

  useLayoutEffect(() => {
    if (!active || !listRef.current) return;
    return watchScrollIntent(listRef.current, () => {
      pendingAnchor.current = null;
      gridRef.current?.cancelRestore();
    });
  }, [active]);

  useLayoutEffect(() => {
    if (!active || !detailRef.current) return;
    return watchScrollIntent(detailRef.current, () => {
      pendingDetailScroll.current = null;
    });
  }, [active, opened?.path]);

  // Do not spend the saved offset on the shorter loading panel, or lose it
  // when a navigation capture happens before the detail arrives.
  useLayoutEffect(() => {
    const target = pendingDetailScroll.current;
    const panel = detailRef.current;
    if (!active || !target || !panel || target.path !== openPath || detail?.path !== openPath) return;
    const restore = () => {
      if (panel.clientHeight <= 0 || pendingDetailScroll.current !== target) return false;
      panel.scrollTop = target.top;
      pendingDetailScroll.current = null;
      return true;
    };
    if (restore()) return;
    const observer = new ResizeObserver(() => {
      if (restore()) observer.disconnect();
    });
    observer.observe(panel);
    return () => observer.disconnect();
  }, [active, token, openPath, detail, listed]);

  useEffect(() => {
    if (worldFilter && !worldFilterName) {
      let cancelled = false;
      worldGet(worldFilter)
        .then((world) => {
          if (!cancelled) {
            setWorldFilterName(world.name || world.id);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setWorldFilterName(worldFilter);
          }
        });
      return () => {
        cancelled = true;
      };
    }
    if (!worldFilter && worldFilterName) {
      setWorldFilterName("");
    }
    return undefined;
  }, [worldFilter, worldFilterName]);

  const favoritePicture = useCallback((path: string, favorited: boolean) => {
    if (savingFavorites.current.has(path)) return;
    const owner = lastActive.current;
    savingFavorites.current.set(path, favorited);
    setPictureError(null);
    const applyFavorite = (value: boolean, saved?: PictureDetail) => {
      searchFavorites.current?.set(path, value);
      setRows((rows) => rows.map((row) => row.path === path ? { ...row, favorited: value } : row));
      if (lastActive.current.openPath === path) {
        setDetail((current) => saved ?? (current?.path === path ? { ...current, favorited: value } : current));
      }
    };
    // Keep a row in the favorites filter until the write commits, so a
    // rejection can restore it without closing the viewer or losing position.
    applyFavorite(favorited);
    void pictureSetFavorite(path, favorited)
      .then((saved) => {
        if (saved.path !== path) throw new Error("Could not update this favorite.");
        applyFavorite(saved.favorited, saved);
        if (lastActive.current.favoritedOnly) setLibraryTick((value) => value + 1);
      })
      .catch((reason: unknown) => {
        applyFavorite(!favorited);
        if (lastActive.current === owner) setPictureError({ path, message: messageOf(reason) });
      })
      .finally(() => savingFavorites.current.delete(path));
  }, []);

  const openPicture = useCallback(
    (path: string) => {
      const picture = pictures.find((row) => row.path === path);
      go(
        {
          openPath: path,
          openTitle: picture ? picture.worldName || picture.fileName : path,
          lastPath: path,
          externalOpen: false,
          detailScroll: 0,
        },
        { detail: true },
      );
    },
    [go, pictures],
  );

  /**
   * Close the viewer.
   *
   * The step it was opened from is restored when there is one, so closing
   * after stepping through photos lands on the gallery rather than the photo
   * before it.
   */
  const closePicture = useCallback(() => {
    closeDetail({ section: "pictures", state: galleryState(snapshotRef.current()) });
    pendingDetailScroll.current = null;
  }, [closeDetail]);

  const previousPath = useRef(openPath);
  useEffect(() => {
    const path = previousPath.current;
    previousPath.current = active ? openPath : null;
    if (!active || !path || openPath) return;
    const frame = window.requestAnimationFrame(() => {
      const list = listRef.current;
      if (!list?.clientHeight) return;
      // A hidden world shot can have the same path. A virtualized card may
      // not be mounted at all; never scroll the list just to focus it.
      const card = list.querySelector<HTMLElement>(`[data-picture-path="${CSS.escape(path)}"]`);
      (card ?? list).focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [active, openPath]);

  /** Step to an adjacent photo: the same step, a different photo. */
  const stepTo = useCallback(
    (path: string) => {
      if (path === openPath) return;
      const picture = pictures.find((row) => row.path === path);
      pendingDetailScroll.current = { path, top: 0 };
      setPictureError(null);
      stay({
        openPath: path,
        openTitle: picture ? picture.worldName || picture.fileName : path,
        lastPath: path,
        // Stepping lands on a gallery row, so the step is no longer an
        // outside-the-gallery open even if the photo before it was.
        externalOpen: false,
        detailScroll: 0,
      });
    },
    [stay, pictures, openPath],
  );

  useEffect(() => {
    if (!active || !openPath) {
      return;
    }
    function onKey(event: KeyboardEvent) {
      const typing = event.target instanceof HTMLElement && !!event.target.closest("input, textarea, select");
      if (event.key === "Escape") {
        event.preventDefault();
        closePicture();
        return;
      }
      if (event.key === "PageDown" || event.key === "PageUp") {
        if (pageScrollKey(event, detailsPinned ? detailRef.current : null)) {
          pendingDetailScroll.current = null;
          return;
        }
      }
      if (typing || event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }
      if (event.key === "f" || event.key === "F") {
        if (opened) {
          event.preventDefault();
          favoritePicture(opened.path, !opened.favorited);
        }
        return;
      }
      const delta = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
      if (delta === 0) {
        return;
      }
      event.preventDefault();
      const index = pictures.findIndex((picture) => picture.path === openPath);
      if (index < 0) {
        return;
      }
      const next = pictures[index + delta];
      if (next) {
        stepTo(next.path);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, openPath, opened, pictures, detailsPinned, favoritePicture, closePicture, stepTo]);

  function chooseCardSize(size: number) {
    setCardSize(size);
    try {
      localStorage.setItem("vrccm.pictureSize", String(size));
    } catch {
      // The gallery still uses the size for this session.
    }
  }

  const countLabel = narrowed
    ? `${pictures.length.toLocaleString()} match`
    : `${pictures.length.toLocaleString()} pictures`;

  const years = useMemo(() => {
    const byYear = new Map<string, { year: string; count: number; months: string[] }>();
    for (const row of monthCounts) {
      const year = row.month.slice(0, 4);
      const entry = byYear.get(year) ?? { year, count: 0, months: [] };
      entry.count += row.count;
      entry.months.push(row.month);
      byYear.set(year, entry);
    }
    return [...byYear.values()].sort((a, b) => b.year.localeCompare(a.year));
  }, [monthCounts]);

  const selectedYears = useMemo(() => {
    const set = new Set<string>();
    for (const month of months) {
      set.add(month.slice(0, 4));
    }
    return set;
  }, [months]);

  // The year whose months are listed. Explicit state, because deriving it from
  // the selection breaks as soon as the selection spans more than one year:
  // a multi-year selection has no single "active" year to fall back to.
  const shownYear = useMemo(() => {
    if (activeYear && years.some((entry) => entry.year === activeYear)) {
      return activeYear;
    }
    if (selectedYears.size === 1) {
      return [...selectedYears][0];
    }
    return years[0]?.year ?? "";
  }, [activeYear, years, selectedYears]);
  const activeMonths = useMemo(
    () =>
      monthCounts
        .filter((row) => row.month.slice(0, 4) === shownYear)
        .sort((a, b) => b.month.localeCompare(a.month)),
    [monthCounts, shownYear],
  );

  /**
   * Filter to months. Selecting any month also returns the sort to taken.
   *
   * The year travels with the patch: `chooseYear` and `chooseMonth` set it on
   * the click, before this render's state has caught up, so reading it from
   * state here would record the step with the previous year expanded.
   */
  function selectMonths(next: string[], year = activeYear) {
    const nextSort = next.length > 0 ? "taken" : sort;
    setMonths(next);
    setSort(nextSort);
    setActiveYear(year);
    // A changed filter starts its list at the top; the anchor has to be the new
    // position, or the step would remember the scroll it just left.
    go({ months: next, sort: nextSort, activeYear: year, anchor: TOP_ANCHOR });
  }

  function chooseYear(year: string) {
    const yearMonths = years.find((entry) => entry.year === year)?.months ?? [];
    if (yearMonths.length === 0) {
      return;
    }
    const allSelected = yearMonths.every((month) => months.includes(month));
    if (allSelected) {
      selectMonths(months.filter((month) => !yearMonths.includes(month)), year);
    } else {
      selectMonths([...new Set([...months, ...yearMonths])], year);
    }
  }

  function chooseMonth(event: MouseEvent, month: string) {
    const year = month.slice(0, 4);
    if (event.shiftKey) {
      selectMonths(
        months.includes(month) ? months.filter((value) => value !== month) : [...months, month],
        year,
      );
    } else {
      selectMonths(months.length === 1 && months[0] === month ? [] : [month], year);
    }
  }

  return (
    <section className="library pictures">
      <div className="search-row">
        <input
          className="search"
          value={queryDraft}
          placeholder="Search worlds, authors, players, ids"
          aria-label="Search pictures"
          onChange={(event) => {
            const value = event.target.value;
            setQueryDraft(value);
            window.clearTimeout(searchTimer.current);
            // One step per edit session: the first committed term pushes, and
            // the rest of the typing continues that same step.
            searchTimer.current = window.setTimeout(() => {
              setQuery(value);
              go({ queryDraft: value, query: value, anchor: TOP_ANCHOR }, { merge: MERGE_SEARCH });
            }, 250);
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter") {
              return;
            }
            window.clearTimeout(searchTimer.current);
            setQuery(queryDraft);
            go({ queryDraft, query: queryDraft, anchor: TOP_ANCHOR }, { merge: MERGE_SEARCH });
            // Enter ends the edit: the next search starts its own step.
            nav.endGroup();
          }}
          onBlur={() => {
            window.clearTimeout(searchTimer.current);
            // Hiding the mounted view can itself blur the search field.
            if (!active) return;
            if (queryDraft !== query) {
              setQuery(queryDraft);
              go({ queryDraft, query: queryDraft, anchor: TOP_ANCHOR }, { merge: MERGE_SEARCH });
            }
            nav.endGroup();
          }}
        />
      </div>
      <div className="filters">
        {worldFilter ? (
          <button
            type="button"
            className="chip world-filter on"
            aria-label={`Remove world filter ${worldFilterName || worldFilter}`}
            onClick={() => {
              setWorldFilter(null);
              setWorldFilterName("");
              go({ worldFilter: null, worldFilterName: "", anchor: TOP_ANCHOR });
            }}
          >
            <span className="world-filter-name">{worldFilterName || worldFilter}</span>
            <span className="chip-x" aria-hidden="true">
              ×
            </span>
          </button>
        ) : null}
        <button
          type="button"
          className={showWithoutMetadata ? "chip on" : "chip"}
          aria-pressed={showWithoutMetadata}
          onClick={() => {
            setShowWithoutMetadata(!showWithoutMetadata);
            go({ showWithoutMetadata: !showWithoutMetadata, anchor: TOP_ANCHOR });
          }}
        >
          No metadata
        </button>
        <button
          type="button"
          className={showStickers ? "chip on" : "chip"}
          aria-pressed={showStickers}
          onClick={() => {
            setShowStickers(!showStickers);
            go({ showStickers: !showStickers, anchor: TOP_ANCHOR });
          }}
        >
          Stickers
        </button>
        <button
          type="button"
          className={favoritedOnly ? "chip on" : "chip"}
          aria-pressed={favoritedOnly}
          onClick={() => {
            setFavoritedOnly(!favoritedOnly);
            go({ favoritedOnly: !favoritedOnly, anchor: TOP_ANCHOR });
          }}
        >
          Favorited
        </button>
        {years.length > 0 ? (
          <div className="month-filter">
            <div className="month-row year-row" role="group" aria-label="Filter by year">
              {years.map((entry) => {
                const selected = entry.months.filter((month) => months.includes(month)).length;
                const all = selected === entry.months.length;
                const className = all ? "chip year-chip on" : selected > 0 ? "chip year-chip partial" : "chip year-chip";
                return (
                  <button
                    key={entry.year}
                    type="button"
                    className={className}
                    aria-pressed={all}
                    onClick={() => chooseYear(entry.year)}
                  >
                    <span>{entry.year}</span>
                    <span className="month-count">{entry.count.toLocaleString()}</span>
                  </button>
                );
              })}
            </div>
            {activeMonths.length > 0 ? (
              <div className="month-row" role="group" aria-label="Filter by month">
                {activeMonths.map((row) => {
                  const selected = months.includes(row.month);
                  return (
                    <button
                      key={row.month}
                      type="button"
                      className={selected ? "chip month-chip on" : "chip month-chip"}
                      aria-pressed={selected}
                      aria-label={monthLabel(row.month)}
                      title="Shift-click to add more months"
                      onClick={(event) => chooseMonth(event, row.month)}
                    >
                      <span>{monthName(row.month)}</span>
                      <span className="month-count">{row.count.toLocaleString()}</span>
                    </button>
                  );
                })}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
      <div className="list-meta">
        <span>{rowsReady ? countLabel : error ? "Pictures unavailable" : "Loading pictures…"}</span>
        <div className="meta-side">
          {indexing ? (
            <span className="notice">
              {progress
                ? `Indexing ${progress.done.toLocaleString()} of ${progress.total.toLocaleString()}`
                : "Indexing…"}
            </span>
          ) : null}
          <label className="sort">
            <select
              value={sort}
              aria-label="Sort"
              onChange={(event) => {
                const next = event.target.value as PictureSort;
                setSort(next);
                go({ sort: next, anchor: TOP_ANCHOR });
              }}
            >
              <option value="taken">Recently taken</option>
              <option value="world">World</option>
              <option value="author">Author</option>
              <option value="file">File name</option>
            </select>
          </label>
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
          <button type="button" className="secondary" disabled={indexing} onClick={() => setRefreshToken((value) => value + 1)}>
            Refresh
          </button>
        </div>
      </div>
      {!indexing && notice ? <p className="notice picture-status">{notice}</p> : null}
      {error ? <p className="banner" role="alert">{error}</p> : null}
      {!opened && pictureError ? <p className="banner" role="alert">{pictureError.message}</p> : null}
      <div className="picture-frame">
        <div className="list" ref={listRef} tabIndex={-1} aria-label="Picture gallery">
          {rowsReady && pictures.length === 0 ? (
            <div className="empty">
              {query.trim()
                ? "No pictures match this search."
                : favoritedOnly
                  ? "No favorited pictures match these filters."
                  : months.length > 0
                    ? "No pictures in the selected months."
                    : worldFilter
                      ? "No pictures for this world with the current filters."
                      : showWithoutMetadata || showStickers
                        ? "No pictures match these filters."
                        : "No pictures to show. Files without metadata and stickers stay hidden until those filters are on."}
            </div>
          ) : (
            <PictureGrid
              ref={gridRef}
              active={gridReady}
              pictures={pictures}
              cardSize={cardSize}
              sort={sort}
              freshPaths={freshPaths}
              scrollRef={listRef}
              width={listWidth}
              selectedPath={openPath}
              lastPath={lastPath}
              onOpen={openPicture}
              onFavorite={favoritePicture}
              onVisibleMonth={setVisibleMonth}
            />
          )}
        </div>
        {sort === "taken" && pictures.length > 0 && visibleMonth ? (
          <div className="picture-month-overlay" aria-hidden="true">
            {monthLabel(visibleMonth)}
          </div>
        ) : null}
      </div>
      {opened ? (
        <PictureViewer
          active={active}
          summary={opened}
          pictures={pictures}
          detail={detail}
          error={pictureError?.path === openPath ? pictureError.message : lookupError}
          onSelect={stepTo}
          onClose={closePicture}
          onOpenWorld={onOpenWorld}
          onWorldAdded={onWorldAdded}
          onMetadataStripped={() => setDetailTick((value) => value + 1)}
          onFavorite={favoritePicture}
          detailsPinned={detailsPinned}
          onToggleDetails={() => setDetailsPinned((value) => !value)}
          detailsRef={detailRef}
        />
      ) : null}
    </section>
  );
}

const FALLBACK_ASPECT = 16 / 10;

function pictureAspect(picture: Picture): number {
  if (picture.width && picture.height && picture.width > 0 && picture.height > 0) {
    return picture.width / picture.height;
  }
  return FALLBACK_ASPECT;
}

type PackedRow = {
  pictures: Picture[];
  height: number;
};

function packRows(pictures: Picture[], width: number, targetHeight: number, gap: number): PackedRow[] {
  if (width <= 0 || targetHeight <= 0 || pictures.length === 0) {
    return [];
  }
  const rows: PackedRow[] = [];
  let batch: Picture[] = [];
  let aspectSum = 0;

  const commit = (justify: boolean) => {
    const gaps = gap * Math.max(0, batch.length - 1);
    const inner = width - gaps;
    const height = justify && aspectSum > 0 && inner > 0 ? inner / aspectSum : targetHeight;
    rows.push({ pictures: batch, height });
    batch = [];
    aspectSum = 0;
  };

  for (const picture of pictures) {
    const aspect = pictureAspect(picture);
    batch.push(picture);
    aspectSum += aspect;
    const natural = aspectSum * targetHeight + gap * (batch.length - 1);
    if (natural >= width) {
      commit(true);
    }
  }
  if (batch.length > 0) {
    const natural = aspectSum * targetHeight + gap * (batch.length - 1);
    commit(natural >= width * 0.85);
  }
  return rows;
}

type GridItem =
  | { kind: "header"; month: string; label: string; height: number }
  | { kind: "row"; pictures: Picture[]; height: number };

export type PictureGridHandle = {
  /** The first photo actually on screen, and its offset from the top. */
  captureAnchor: () => HistoryAnchor;
  /** Put a saved photo back at its saved offset, once the rows are measured. */
  restoreAnchor: (anchor: HistoryAnchor) => void;
  cancelRestore: () => void;
};

/**
 * The photo grid.
 *
 * Owns its virtualizer, and with it the only meaningful answer to "where was I":
 * the first photo actually on screen, not the raw scroll offset, so a resize
 * that repacks the rows still restores the same picture.
 */
const PictureGrid = forwardRef<PictureGridHandle, {
  active: boolean;
  pictures: Picture[];
  cardSize: number;
  sort: PictureSort;
  freshPaths: Set<string>;
  scrollRef: RefObject<HTMLDivElement | null>;
  width: number;
  selectedPath: string | null;
  lastPath: string | null;
  onOpen: (path: string) => void;
  onFavorite: (path: string, favorited: boolean) => void;
  onVisibleMonth?: (month: string) => void;
}>(function PictureGrid(
  {
    active,
    pictures,
    cardSize,
    sort,
    freshPaths,
    scrollRef,
    width,
    selectedPath,
    lastPath,
    onOpen,
    onFavorite,
    onVisibleMonth,
  },
  ref,
) {
  const available = Math.max(0, width - GALLERY_PAD * 2);
  const targetHeight = cardSize * (10 / 16);
  const rows = useMemo(
    () => packRows(pictures, available, targetHeight, GALLERY_GAP),
    [pictures, available, targetHeight],
  );
  const items = useMemo(() => {
    const next: GridItem[] = [];
    let previousMonth: string | null = null;
    for (const row of rows) {
      const month = monthOf(row.pictures[0]);
      if (sort === "taken" && month && month !== previousMonth) {
        next.push({ kind: "header", month, label: monthLabel(month), height: MONTH_HEADER_HEIGHT });
      }
      previousMonth = month;
      next.push({ kind: "row", pictures: row.pictures, height: row.height });
    }
    return next;
  }, [rows, sort]);
  // Where every item is drawn, header heights and row gaps included. Built
  // arithmetically instead of asking the virtualizer, whose drawn range still
  // describes the previous tick inside a scroll listener, and whose measured
  // sizes still describe the previous layout on the frame a reflow lands.
  const tops = useMemo(() => {
    const next = new Array<number>(items.length);
    let top = GALLERY_PAD;
    for (let index = 0; index < items.length; index += 1) {
      next[index] = top;
      const item = items[index]!;
      top += item.kind === "header" ? item.height : item.height + GALLERY_GAP;
    }
    return next;
  }, [items]);
  const topsRef = useRef(tops);
  topsRef.current = tops;
  const itemsRef = useRef(items);
  itemsRef.current = items;

  /**
   * The photo drawn at the top edge, given the item tops it was drawn with.
   *
   * Shared by the live capture and by a reflow, which has to read the item
   * against the layout the rows on screen were drawn in: the pixel offset only
   * means something there.
   */
  function anchorIn(rowTops: readonly number[], rows: readonly GridItem[], scrollTop: number): HistoryAnchor {
    // Derived from the drawn tops rather than from the virtualizer: inside a
    // scroll listener its range still describes the previous tick, so asking it
    // here found nothing on a fling or a jump.
    const index = drawnRow(rowTops, scrollTop);
    const item = rows[index];
    if (!item) {
      return { key: "", offset: 0, index: 0, scrollTop };
    }
    // Through `scrollAnchor`, so this is the exact inverse of the restore. The
    // key is the row's first photo: the row is the unit the grid scrolls by.
    return {
      key: item.kind === "row" && item.pictures.length > 0 ? item.pictures[0]!.path : "",
      offset: anchorOffset(rowTops[index]!, 0, scrollTop),
      index,
      scrollTop,
    };
  }
  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: (index) => {
      const item = items[index];
      if (!item) {
        return targetHeight + GALLERY_GAP;
      }
      return item.kind === "header" ? item.height : item.height + GALLERY_GAP;
    },
    overscan: 3,
  });
  const virtualizerRef = useRef(virtualizer);
  virtualizerRef.current = virtualizer;

  /**
   * The photo at the top edge, read from the live grid.
   *
   * Refs only, so a listener attached once still answers with the rows of the
   * frame the scroll happened on rather than the ones it closed over.
   */
  function readAnchor(): HistoryAnchor {
    return anchorIn(topsRef.current, itemsRef.current, scrollRef.current?.scrollTop ?? 0);
  }
  const readAnchorRef = useRef(readAnchor);
  readAnchorRef.current = readAnchor;
  // A refresh repacks the rows too. Reveal a selection once, not every
  // time its row changes underneath a restored viewport.
  const revealedPath = useRef<string | null>(null);
  /**
   * The tops the rows on screen were drawn with, and which layout they are.
   *
   * A reflow is judged against these rather than against an anchor remembered
   * from a scroll event: the browser keeps the pixel offset while the rows
   * repack, so that pixel only means something against the old tops, and a
   * scroll event can lag behind the last programmatic jump.
   */
  const drawn = useRef<{ geometry: string; tops: number[]; items: GridItem[] }>({
    geometry: "",
    tops: [],
    items: [],
  });
  /**
   * The photo that was at the top edge as of the last scroll, and the layout it
   * was read against. Written by the scroll listener and by each layout commit;
   * at the top of a commit it is therefore where the previous one left the grid.
   *
   * It is kept rather than measured at reflow time because a reflow that
   * shortens the grid is clamped by the browser while the rows are replaced, so
   * by the time an effect runs `scrollTop` already points into the new grid and
   * would name a photo that was never on screen.
   */
  const seen = useRef<{ geometry: string; anchor: HistoryAnchor } | null>(null);
  /**
   * The pixel this grid last wrote, so its own scroll echo is not mistaken for
   * the user scrolling.
   *
   * `readAnchor` names the first photo of the row at the top edge. After a
   * repack that is a different photo, so letting the echo of a restore overwrite
   * `seen` made the next resize anchor a neighbour and drifts further each
   * time.
   */
  const wrote = useRef<number | null>(null);

  useEffect(() => {
    virtualizerRef.current.measure();
  }, [items]);
  useEffect(() => {
    if (!selectedPath) {
      revealedPath.current = null;
      return;
    }
    if (!active || selectedPath === revealedPath.current || pendingRestore.current) return;
    const index = items.findIndex(
      (item) =>
        item.kind === "row" && item.pictures.some((picture) => picture.path === selectedPath),
    );
    if (index < 0) {
      return;
    }
    revealedPath.current = selectedPath;
    virtualizerRef.current.scrollToIndex(index, { align: "auto" });
  }, [active, selectedPath, items]);

  const virtualItems = virtualizer.getVirtualItems();
  const firstItem = virtualItems[0] ? items[virtualItems[0].index] : undefined;
  const visibleMonth =
    sort === "taken" && firstItem
      ? firstItem.kind === "header"
        ? firstItem.month
        : monthOf(firstItem.pictures[0])
      : "";
  useEffect(() => {
    onVisibleMonth?.(visibleMonth);
  }, [visibleMonth, onVisibleMonth]);

  // Scroll velocity, so a fling paints colour blocks instead of queueing tiles
  // for rows the user is already past.
  const scrollState = useRef({ top: 0, at: 0, velocity: 0 });
  useEffect(() => {
    const node = scrollRef.current;
    if (!node) {
      return;
    }
    scrollState.current = { top: node.scrollTop, at: performance.now(), velocity: 0 };
    const onScroll = () => {
      const now = performance.now();
      const state = scrollState.current;
      const dt = Math.max(1, now - state.at);
      const moved = Math.abs(node.scrollTop - state.top);
      // Smoothed, because a single wheel notch should not read as a fling.
      state.velocity = state.velocity * 0.6 + (moved / dt) * 0.4;
      state.top = node.scrollTop;
      state.at = now;
      // Our own writes echo back here. A restore re-seeds the anchor itself, and
      // re-anchoring on the echo would swap the photo being watched for whatever
      // now starts the top row — a repack changes that — so the next resize
      // would anchor a neighbour and drift a row per step.
      if (wrote.current !== null && Math.abs(wrote.current - node.scrollTop) < 1) {
        wrote.current = null;
        return;
      }
      wrote.current = null;
      // Kept here rather than read at reflow time: a reflow that shortens the
      // grid is clamped by the browser during layout, so by the time an effect
      // runs the pixel already points into the new grid and would anchor the
      // wrong photo. This is the last moment it was meaningful.
      if (drawn.current.geometry !== "") {
        seen.current = { geometry: drawn.current.geometry, anchor: readAnchorRef.current() };
      }
    };
    node.addEventListener("scroll", onScroll, { passive: true });
    return () => node.removeEventListener("scroll", onScroll);
  }, [scrollRef]);

  // The paths that are on screen plus about one screen of margin. Joined into a
  // string so the request effect only reruns when the set actually changes,
  // not on every render the virtualizer produces.
  const requestKey = useMemo(() => {
    if (virtualItems.length === 0) {
      return "";
    }
    // `virtualItems` already spans the viewport plus the virtualizer's own
    // overscan, so its length is a cheap stand-in for one screen of rows.
    const margin = Math.max(1, virtualItems.length);
    const first = Math.max(0, virtualItems[0].index - margin);
    const last = Math.min(items.length - 1, virtualItems[virtualItems.length - 1].index + margin);
    const paths: string[] = [];
    for (let index = first; index <= last; index += 1) {
      const item = items[index];
      if (item?.kind === "row") {
        for (const picture of item.pictures) {
          paths.push(picture.path);
        }
      }
    }
    const key = paths.join("\n");
    return key;
  }, [items, virtualItems]);

  useEffect(() => {
    if (!requestKey) {
      return;
    }
    let handle = 0;
    const send = () => {
      const state = scrollState.current;
      const settled = performance.now() - state.at > 120;
      if (!settled && state.velocity > THUMB_FLING_VELOCITY) {
        handle = window.setTimeout(send, 120);
        return;
      }
      requestThumbs(requestKey.split("\n"));
    };
    handle = window.setTimeout(send, THUMB_REQUEST_DEBOUNCE);
    return () => window.clearTimeout(handle);
  }, [requestKey]);

  /**
   * A history restore waiting for the grid to be measurable.
   *
   * Restoring is not the same as revealing a selected photo: this puts a
   * specific photo back at a specific offset. It outranks the selected-photo
   * auto-scroll below, which is why it clears that scroll instead of racing it.
   */
  const pendingRestore = useRef<HistoryAnchor | null>(null);
  /**
   * Waiting for the grid to grow to fit the restore.
   *
   * The grid's height comes from the virtualizer, which still describes the
   * previous filter's rows on the frame a new page lands. A target past the end
   * would clamp to the top and lose the anchor, so it stays pending until the
   * grid catches up (or the budget runs out, since the nearest reachable
   * position still beats the top).
   */
  const restoreDeadline = useRef(0);
  const restoreFrame = useRef(0);
  const RESTORE_BUDGET_MS = 1500;

  const clearRestoreWait = useCallback(() => {
    if (restoreFrame.current) {
      window.cancelAnimationFrame(restoreFrame.current);
      restoreFrame.current = 0;
    }
    restoreDeadline.current = 0;
  }, []);

  const flushRestore = () => {
    const anchor = pendingRestore.current;
    const node = scrollRef.current;
    if (!active || !anchor || !node || width <= 0 || node.clientWidth !== width || node.clientHeight <= 0) {
      return;
    }
    const live = itemsRef.current;
    let index = -1;
    if (anchor.key) {
      index = live.findIndex(
        (item) => item.kind === "row" && item.pictures.some((picture) => picture.path === anchor.key),
      );
    }
    if (index < 0) {
      // The anchor is gone (the file moved, the filter changed). Fall back to
      // the nearest surviving position rather than jumping to the top.
      index = Math.min(Math.max(0, anchor.index), Math.max(0, live.length - 1));
    }
    // The drawn tops already account for header heights and row gaps, so this
    // is the inverse of `readAnchor` without asking the virtualizer, whose
    // measurements still describe the rows before a reflow.
    const target = index >= 0 && topsRef.current[index] !== undefined ? topsRef.current[index]! : 0;
    const atStart = !anchor.key && anchor.index === 0 && anchor.scrollTop === 0;
    const top = atStart ? 0 : anchorScrollTop(target, anchor.offset);
    const max = Math.max(0, node.scrollHeight - node.clientHeight);
    if (top > max + 1) {
      const now = performance.now();
      if (restoreDeadline.current === 0) {
        restoreDeadline.current = now + RESTORE_BUDGET_MS;
      }
      if (now < restoreDeadline.current) {
        // Left pending: the layout effect retries when the rows change.
        if (!restoreFrame.current) {
          restoreFrame.current = window.requestAnimationFrame(() => {
            restoreFrame.current = 0;
            flushRestoreRef.current();
          });
        }
        return;
      }
    }
    clearRestoreWait();
    pendingRestore.current = null;
    const next = Math.min(max, top);
    node.scrollTop = next;
    wrote.current = next;
    // The echo is ignored, so seed the next reflow here, including delayed
    // history writes that happen after the layout effect has already run.
    seen.current = { geometry: drawn.current.geometry, anchor: { ...anchor, index, scrollTop: next } };
  };
  const flushRestoreRef = useRef(flushRestore);
  flushRestoreRef.current = flushRestore;

  const cancelRestore = useCallback(() => {
    clearRestoreWait();
    pendingRestore.current = null;
  }, [clearRestoreWait]);
  useLayoutEffect(() => cancelRestore, [cancelRestore]);

  useImperativeHandle(
    ref,
    () => ({
      captureAnchor() {
        return pendingRestore.current ?? readAnchor();
      },
      cancelRestore,
      restoreAnchor(anchor) {
        clearRestoreWait();
        pendingRestore.current = anchor;
        revealedPath.current = selectedPath;
        flushRestoreRef.current();
      },
    }),
    [scrollRef, width, selectedPath, cancelRestore, clearRestoreWait],
  );

  useLayoutEffect(() => {
    // A reflow repacks every row under a `scrollTop` the browser keeps, so the
    // photo at the top edge must be put back instead of the pixel. That photo
    // is taken from `seen`, recorded by the scroll tick or the commit before
    // this one: a reflow that shortens the grid is clamped by the browser
    // during layout, so `scrollTop` here already points into the new grid. A
    // hidden grid reports no layout and is not a reflow.
    if (!active) return;
    const geometry = width > 0 ? `${sort}|${Math.round(available)}|${Math.round(targetHeight)}` : "";
    const before = drawn.current;
    const captured = seen.current;
    seen.current = null;
    const restored =
      geometry !== "" &&
      before.geometry !== "" &&
      before.geometry !== geometry &&
      captured &&
      captured.geometry === before.geometry
        ? reflowAnchor(before.geometry, geometry, captured.anchor.scrollTop, captured.anchor)
        : null;
    if (geometry) {
      drawn.current = { geometry, tops, items };
    }
    if (restored && !pendingRestore.current) {
      pendingRestore.current = restored;
      clearRestoreWait();
    }
    if (pendingRestore.current && width > 0) {
      flushRestoreRef.current();
    }
    // Re-seed for the next reflow, even when there was nothing to restore: a
    // resize can arrive before any scroll tick. A restore keeps its own photo
    // rather than re-deriving one from the written pixel — a repack changes
    // which photo starts a row, so re-deriving would hand the next resize a
    // neighbour and the grid would drift a row per step. A hidden grid has no
    // layout to describe and keeps the anchor it already has.
    if (geometry) {
      seen.current = {
        geometry,
        anchor: restored ?? anchorIn(tops, items, scrollRef.current?.scrollTop ?? 0),
      };
    }
  }, [active, items, width, sort, available, targetHeight]);

  if (width <= 0) {
    return null;
  }
  return (
    <div className="picture-grid" style={{ height: virtualizer.getTotalSize() + GALLERY_PAD }}>
      {virtualItems.map((virtualItem) => {
        const item = items[virtualItem.index];
        if (!item) {
          return null;
        }
        if (item.kind === "header") {
          return (
            <div
              key={virtualItem.key}
              className="picture-month"
              style={{
                height: item.height,
                transform: `translateY(${virtualItem.start + GALLERY_PAD}px)`,
              }}
            >
              {item.label}
            </div>
          );
        }
        return (
          <div
            key={virtualItem.key}
            className="picture-row"
            style={{
              height: item.height,
              transform: `translateY(${virtualItem.start + GALLERY_PAD}px)`,
            }}
          >
            {item.pictures.map((picture) => (
              <PictureCard
                key={picture.path}
                picture={picture}
                width={item.height * pictureAspect(picture)}
                fade={freshPaths.has(picture.path)}
                selected={picture.path === selectedPath}
                last={picture.path === lastPath}
                onOpen={onOpen}
                onFavorite={onFavorite}
              />
            ))}
          </div>
        );
      })}
    </div>
  );
});

const PictureCard = memo(function PictureCard({
  picture,
  width,
  fade,
  selected,
  last,
  onOpen,
  onFavorite,
}: {
  picture: Picture;
  width: number;
  fade: boolean;
  selected: boolean;
  last: boolean;
  onOpen: (path: string) => void;
  onFavorite: (path: string, favorited: boolean) => void;
}) {
  const [ready, setReady] = useState(!fade);
  const { thumb, failed, version } = useThumb(picture.path, picture.thumb);
  const title = picture.worldName || picture.fileName;
  const letter = (title || "?").slice(0, 1).toUpperCase();
  // A new picture with no tile yet fades in as its placeholder; waiting for a
  // tile would leave it invisible until the worker got to it.
  useEffect(() => {
    if (fade && !thumb && !failed) {
      setReady(true);
    }
  }, [fade, thumb, failed]);
  const motion = !fade ? "card picture-card" : ready ? "card picture-card enter" : "card picture-card pending";
  const className = `${motion}${selected ? " selected" : ""}${last ? " last" : ""}`;
  function reveal() {
    setReady(true);
  }
  let media: ReactNode;
  if (failed) {
    media = <TileLetter letter={letter} failed fill />;
  } else if (thumb) {
    media = (
      <img
        className="thumb fill"
        alt=""
        src={thumbSrc(thumb, version)}
        loading="lazy"
        decoding="async"
        ref={
          fade
            ? (image) => {
                if (image?.complete && image.naturalWidth > 0) {
                  reveal();
                }
              }
            : undefined
        }
        onLoad={reveal}
        onError={(event) => {
          reportThumbError(picture.path, event.currentTarget);
          reveal();
        }}
      />
    );
  } else {
    media = <TileLetter letter={letter} failed={false} fill />;
  }
  return (
    <article className={className} style={{ width }}>
      <button
        type="button"
        className="card-open"
        data-picture-path={picture.path}
        onClick={() => onOpen(picture.path)}
      >
        {media}
        <span className="card-caption picture-caption">
          <span className="card-name">{title}</span>
          <span className="card-sub">
            {picture.authorName ? `${picture.authorName} · ` : ""}
            {formatTaken(picture.takenAt)}
          </span>
        </span>
      </button>
      <button
        type="button"
        className={picture.favorited ? "picture-fav on" : "picture-fav"}
        aria-pressed={picture.favorited}
        aria-label={picture.favorited ? "Remove favorite" : "Favorite"}
        onClick={(event) => {
          event.stopPropagation();
          onFavorite(picture.path, !picture.favorited);
        }}
      >
        <HeartIcon filled={picture.favorited} />
      </button>
    </article>
  );
});

function HeartIcon({ filled }: { filled: boolean }) {
  return (
    <svg viewBox="0 0 24 24" width="40" height="40" aria-hidden="true">
      <path
        d="M12 21.5C12 21.5 2.6 14.8 2.6 8.8 2.6 5.4 5.2 2.8 8.4 2.8 10.1 2.8 11.5 3.6 12 5 12.5 3.6 13.9 2.8 15.6 2.8 18.8 2.8 21.4 5.4 21.4 8.8 21.4 14.8 12 21.5 12 21.5Z"
        fill={filled ? "currentColor" : "none"}
        stroke="currentColor"
        strokeWidth={filled ? 0 : 1.8}
        strokeLinejoin="round"
      />
    </svg>
  );
}

function formatTaken(value: string | null): string {
  if (!value) {
    return "Unknown time";
  }
  const [date, time] = value.split("T");
  if (!time) {
    return date;
  }
  return `${date} ${time.slice(0, 5)}`;
}

function messageOf(reason: unknown): string {
  if (typeof reason === "string") {
    return reason;
  }
  if (reason instanceof Error && reason.message) {
    return reason.message;
  }
  return "Pictures could not be loaded.";
}
