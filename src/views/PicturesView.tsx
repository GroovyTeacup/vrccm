import { listen } from "@tauri-apps/api/event";
import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";

import { picturesCount, picturesGet, picturesMonths, picturesReindex, picturesReindexIfEmpty, picturesSearch, pictureSetFavorite, worldGet } from "../api";import { PictureViewer } from "../components/PictureViewer";
import { TileLetter } from "../components/TileLetter";
import { pageScrollKey } from "../keyboardScroll";
import { reportThumbError, requestThumbs, seedThumbs, thumbSrc, useThumb } from "../thumbStore";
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

function SearchField({ onQuery }: { onQuery: (value: string) => void }) {
  const [draft, setDraft] = useState("");
  useEffect(() => {
    const handle = window.setTimeout(() => onQuery(draft), 250);
    return () => window.clearTimeout(handle);
  }, [draft, onQuery]);
  return (
    <input
      className="search"
      value={draft}
      placeholder="Search worlds, authors, players, ids"
      aria-label="Search pictures"
      onChange={(event) => setDraft(event.target.value)}
    />
  );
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
  focusPath,
  onFocusHandled,
  worldFocus,
  onWorldFocusHandled,
  onOpenWorld,
  onWorldAdded,
}: {
  active: boolean;
  focusPath?: string | null;
  onFocusHandled?: () => void;
  worldFocus?: string | null;
  onWorldFocusHandled?: () => void;
  onOpenWorld: (id: string) => void;
  onWorldAdded: () => void;
}) {
  const [query, setQuery] = useState("");
  const [searchKey, setSearchKey] = useState(0);
  const [sort, setSort] = useState<PictureSort>("taken");
  const [worldFilter, setWorldFilter] = useState<string | null>(null);
  const [worldFilterName, setWorldFilterName] = useState("");
  const [months, setMonths] = useState<string[]>([]);
  const [activeYear, setActiveYear] = useState("");
  const [monthCounts, setMonthCounts] = useState<MonthCount[]>([]);
  const [visibleMonth, setVisibleMonth] = useState("");
  const [showWithoutMetadata, setShowWithoutMetadata] = useState(false);
  const [showStickers, setShowStickers] = useState(false);
  const [favoritedOnly, setFavoritedOnly] = useState(false);
  const [monthReload, setMonthReload] = useState(0);
  const [pictures, setPictures] = useState<Picture[]>([]);
  const [cardSize, setCardSize] = useState(readCardSize);
  const [indexing, setIndexing] = useState(false);
  const [loadedOnce, setLoadedOnce] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [refreshToken, setRefreshToken] = useState(0);
  const [progress, setProgress] = useState<IndexProgress | null>(null);
  const [libraryTick, setLibraryTick] = useState(0);
  const publishedRef = useRef(0);
  const searchGen = useRef(0);
  const knownPaths = useRef<Set<string> | null>(null);
  const [freshPaths, setFreshPaths] = useState<Set<string>>(new Set());

  const listRef = useRef<HTMLDivElement>(null);
  const [listWidth, setListWidth] = useState(0);
  const [openPath, setOpenPath] = useState<string | null>(null);
  const [lastPath, setLastPath] = useState<string | null>(null);
  const [detailsPinned, setDetailsPinned] = useState(false);
  const openPathRef = useRef<string | null>(null);
  const picturesRef = useRef<Picture[]>([]);
  const [detail, setDetail] = useState<PictureDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  // Bumped when a picture's file changed on disk, so the detail refetches.
  const [detailTick, setDetailTick] = useState(0);
  openPathRef.current = openPath;
  picturesRef.current = pictures;

  useLayoutEffect(() => {
    const node = listRef.current;
    if (!node) {
      return;
    }
    const update = () => {
      const next = node.clientWidth;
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
        }
      })
      .catch(() => {
        if (!cancelled) {
          setMonthCounts([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [libraryTick, query, worldFilter, showWithoutMetadata, showStickers, favoritedOnly, monthReload]);

  // Drop selected months that no longer have any visible pictures (for example
  // after turning off "No metadata"), so the gallery can't sit on an empty
  // selection whose chip is gone.
  useEffect(() => {
    if (months.length === 0 || monthCounts.length === 0) {
      return;
    }
    const available = new Set(monthCounts.map((row) => row.month));
    const kept = months.filter((month) => available.has(month));
    if (kept.length !== months.length) {
      setMonths(kept);
    }
  }, [monthCounts, months]);

  useEffect(() => {
    let cancelled = false;
    const generation = searchGen.current + 1;
    searchGen.current = generation;
    picturesSearch(query, sort, worldFilter ?? "", months, showWithoutMetadata, showStickers, favoritedOnly)
      .then((rows) => {
        if (!cancelled && generation === searchGen.current) {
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
          setPictures(rows);
          // The rows carry their cached tiles, so seeding here means a warm
          // library paints without a thumbs round trip.
          seedThumbs(rows);
          setError(null);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled && generation === searchGen.current) {
          setError(messageOf(reason));
        }
      })
      .finally(() => {
        if (!cancelled && generation === searchGen.current) {
          setLoadedOnce(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [query, sort, worldFilter, months, showWithoutMetadata, showStickers, favoritedOnly, libraryTick]);

  useEffect(() => {
    if (openPath) {
      setLastPath(openPath);
    }
  }, [openPath]);

  useEffect(() => {
    if (!openPath) {
      setDetail(null);
      setDetailError(null);
      return;
    }
    let cancelled = false;
    const path = openPath;
    setDetail(null);
    setDetailError(null);
    picturesGet(path)
      .then((row) => {
        if (!cancelled) {
          setDetail(row);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setDetailError(messageOf(reason));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [openPath, detailTick]);

  useEffect(() => {
    if (openPath && loadedOnce && !pictures.some((picture) => picture.path === openPath)) {
      setOpenPath(null);
    }
  }, [openPath, pictures, loadedOnce]);

  useEffect(() => {
    if (!focusPath) {
      return;
    }
    setOpenPath(focusPath);
    onFocusHandled?.();
  }, [focusPath, onFocusHandled]);

  useEffect(() => {
    if (!worldFocus) {
      return;
    }
    setWorldFilter(worldFocus);
    setWorldFilterName("");
    setQuery("");
    setSearchKey((value) => value + 1);
    setOpenPath(null);
    onWorldFocusHandled?.();
  }, [worldFocus, onWorldFocusHandled]);

  useEffect(() => {
    if (!worldFilter) {
      setWorldFilterName("");
      return;
    }
    if (worldFilterName) {
      return;
    }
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
  }, [worldFilter, worldFilterName]);

  useEffect(() => {
    if (!active || openPath) {
      return;
    }
    function onKey(event: KeyboardEvent) {
      if (pageScrollKey(event, listRef.current)) {
        return;
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, openPath]);

  const favoritePicture = useCallback((path: string, favorited: boolean) => {
    setPictures((rows) => {
      if (favoritedOnly && !favorited) {
        return rows.filter((row) => row.path !== path);
      }
      return rows.map((row) => (row.path === path ? { ...row, favorited } : row));
    });
    if (favoritedOnly && !favorited) {
      setMonthReload((value) => value + 1);
    }
    void pictureSetFavorite(path, favorited).catch((reason: unknown) => {
      setError(messageOf(reason));
      setLibraryTick((value) => value + 1);
    });
  }, [favoritedOnly]);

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
        const fallback = detailsPinned
          ? document.getElementById("picture-detail-panel")
          : null;
        if (pageScrollKey(event, fallback instanceof HTMLElement ? fallback : null)) {
          return;
        }
      }
      if (typing || event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }
      if (event.key === "f" || event.key === "F") {
        const current = picturesRef.current.find((picture) => picture.path === openPath);
        if (current) {
          event.preventDefault();
          favoritePicture(current.path, !current.favorited);
        }
        return;
      }
      const delta = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
      if (delta === 0) {
        return;
      }
      event.preventDefault();
      const rows = picturesRef.current;
      const index = rows.findIndex((picture) => picture.path === openPath);
      if (index < 0) {
        return;
      }
      const next = rows[index + delta];
      if (next) {
        setOpenPath(next.path);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, openPath, detailsPinned, favoritePicture]);

  function closePicture() {
    const path = openPathRef.current;
    if (!path) {
      return;
    }
    setOpenPath(null);
    window.requestAnimationFrame(() => {
      // preventScroll: the row is already on screen, and the default scroll
      // walks a transformed virtual row. That aborts every tile still loading
      // and, in the webview, can stall the window.
      document
        .querySelector<HTMLElement>(`[data-picture-path="${CSS.escape(path)}"]`)
        ?.focus({ preventScroll: true });
    });
  }

  const openPicture = useCallback((path: string) => {
    setOpenPath(path);
  }, []);

  function chooseCardSize(size: number) {
    setCardSize(size);
    try {
      localStorage.setItem("vrccm.pictureSize", String(size));
    } catch {
      // The gallery still uses the size for this session.
    }
  }

  const narrowed =
    query.trim().length > 0 ||
    !!worldFilter ||
    months.length > 0 ||
    showWithoutMetadata ||
    showStickers ||
    favoritedOnly;
  const countLabel = narrowed
    ? `${pictures.length.toLocaleString()} match`
    : `${pictures.length.toLocaleString()} pictures`;
  const opened = openPath ? pictures.find((picture) => picture.path === openPath) : undefined;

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

  function selectMonths(next: string[]) {
    setMonths(next);
    if (next.length > 0) {
      setSort("taken");
      listRef.current?.scrollTo({ top: 0 });
    }
  }

  function chooseYear(year: string) {
    const yearMonths = years.find((entry) => entry.year === year)?.months ?? [];
    if (yearMonths.length === 0) {
      return;
    }
    setActiveYear(year);
    const allSelected = yearMonths.every((month) => months.includes(month));
    if (allSelected) {
      selectMonths(months.filter((month) => !yearMonths.includes(month)));
    } else {
      selectMonths([...new Set([...months, ...yearMonths])]);
    }
  }

  function chooseMonth(event: MouseEvent, month: string) {
    setActiveYear(month.slice(0, 4));
    if (event.shiftKey) {
      selectMonths(
        months.includes(month)
          ? months.filter((value) => value !== month)
          : [...months, month],
      );
    } else {
      selectMonths(months.length === 1 && months[0] === month ? [] : [month]);
    }
  }

  return (
    <section className="library pictures">
      <div className="search-row">
        <SearchField key={searchKey} onQuery={setQuery} />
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
          onClick={() => setShowWithoutMetadata((value) => !value)}
        >
          No metadata
        </button>
        <button
          type="button"
          className={showStickers ? "chip on" : "chip"}
          aria-pressed={showStickers}
          onClick={() => setShowStickers((value) => !value)}
        >
          Stickers
        </button>
        <button
          type="button"
          className={favoritedOnly ? "chip on" : "chip"}
          aria-pressed={favoritedOnly}
          onClick={() => setFavoritedOnly((value) => !value)}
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
        <span>{loadedOnce ? countLabel : "Loading pictures…"}</span>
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
              onChange={(event) => setSort(event.target.value as PictureSort)}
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
      {error ? <p className="banner">{error}</p> : null}
      <div className="picture-frame">
        <div className="list" ref={listRef}>
          {loadedOnce && pictures.length === 0 ? (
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
          summary={opened}
          pictures={pictures}
          detail={detail}
          error={detailError}
          onSelect={openPicture}
          onClose={closePicture}
          onOpenWorld={onOpenWorld}
          onWorldAdded={onWorldAdded}
          onMetadataStripped={() => setDetailTick((value) => value + 1)}
          onFavorite={favoritePicture}
          detailsPinned={detailsPinned}
          onToggleDetails={() => setDetailsPinned((value) => !value)}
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

function PictureGrid({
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
}: {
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
}) {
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
  useEffect(() => {
    virtualizerRef.current.measure();
  }, [items]);
  useEffect(() => {
    if (!selectedPath) {
      return;
    }
    const index = items.findIndex(
      (item) =>
        item.kind === "row" && item.pictures.some((picture) => picture.path === selectedPath),
    );
    if (index < 0) {
      return;
    }
    virtualizerRef.current.scrollToIndex(index, { align: "auto" });
  }, [selectedPath, items]);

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
}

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
