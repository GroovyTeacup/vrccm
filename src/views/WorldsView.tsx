import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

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
  authAccount,
  worldsVrchatSearch,
  worldPreview,
} from "../api";
import { instanceLaunchUrl, platformLabel, PLATFORM_FILTERS, RELEASE_FILTERS } from "../format";
import type { Presence, RefreshProgress, SavedFilter, SearchArgs, SortKey, TagCount, VrchatWorldHit, World } from "../types";
import { isSortKey, SavedMenu } from "../components/FilterMenus";
import { pageScrollKey } from "../keyboardScroll";
import { SelectionBar } from "../components/SelectionBar";
import { TagRail } from "../components/TagRail";
import { TagName } from "../components/TagName";
import { Thumb } from "../components/Thumb";
import { WorldDrawer } from "../components/WorldDrawer";
import { VrchatSearchList } from "../components/VrchatSearchList";
import { useWorldSelection } from "../useWorldSelection";
import { useInstanceType, useOwnUserId } from "../useOwnUserId";

type Layout = "list" | "gallery";
type SearchMode = "library" | "vrchat";

const CARD_SIZE_MIN = 160;
const CARD_SIZE_MAX = 520;
const CARD_SIZE_DEFAULT = 320;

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
  focusId,
  onFocusHandled,
  revision,
  onOpenPicture,
  onOpenWorldGallery,
  onOpenSettings,
}: {
  active: boolean;
  focusId: string | null;
  onFocusHandled: () => void;
  revision: number;
  onOpenPicture?: (path: string) => void;
  onOpenWorldGallery?: (worldId: string) => void;
  onOpenSettings: () => void;
}) {
  const [queryDraft, setQueryDraft] = useState("");
  const [query, setQuery] = useState("");
  const [searchMode, setSearchMode] = useState<SearchMode>("library");
  const [remoteQuery, setRemoteQuery] = useState("");
  const [remoteHits, setRemoteHits] = useState<VrchatWorldHit[]>([]);
  const [remoteHasMore, setRemoteHasMore] = useState(false);
  const [remoteLoading, setRemoteLoading] = useState(false);
  const [remoteError, setRemoteError] = useState<string | null>(null);
  const [remoteAddingId, setRemoteAddingId] = useState<string | null>(null);
  const [remoteOpeningId, setRemoteOpeningId] = useState<string | null>(null);
  const [remoteSignedIn, setRemoteSignedIn] = useState<boolean | null>(null);
  const remoteToken = useRef(0);
  const remoteOffset = useRef(0);
  const [tags, setTags] = useState<string[]>([]);
  const [platforms, setPlatforms] = useState<string[]>([]);
  const [releaseStatuses, setReleaseStatuses] = useState<string[]>([]);
  const [favoritedOnly, setFavoritedOnly] = useState(false);
  const [neverVisited, setNeverVisited] = useState(false);
  const [untagged, setUntagged] = useState(false);
  const [authorId, setAuthorId] = useState("");
  const [authorName, setAuthorName] = useState("");
  const [sort, setSort] = useState<SortKey>("added");
  const [worlds, setWorlds] = useState<World[]>([]);
  const [tagCounts, setTagCounts] = useState<TagCount[]>([]);
  const libraryFilterRef = useRef<SearchArgs>({
    query: "",
    tags: [],
    platforms: [],
    releaseStatuses: [],
    favoritedOnly: false,
    neverVisited: false,
    untagged: false,
    authorId: "",
    authorName: "",
    sort: "added",
  });
  libraryFilterRef.current = {
    query,
    tags,
    platforms,
    releaseStatuses,
    favoritedOnly,
    neverVisited,
    untagged,
    authorId,
    authorName,
    sort,
  };
  const [savedFilters, setSavedFilters] = useState<SavedFilter[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [lastSelectedId, setLastSelectedId] = useState<string | null>(null);
  const [selected, setSelected] = useState<World | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const [closing, setClosing] = useState(false);
  const [drawerKey, setDrawerKey] = useState(0);
  const [drawerPinned, setDrawerPinned] = useState(false);
  const selectedRef = useRef<World | null>(null);
  const closingRef = useRef(false);
  selectedRef.current = selected;
  const [input, setInput] = useState("");
  const [adding, setAdding] = useState(false);
  const [busyWorlds, setBusyWorlds] = useState<Set<string>>(() => new Set());
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loadedOnce, setLoadedOnce] = useState(false);
  const [layout, setLayout] = useState<Layout>(readLayout);
  const [cardSize, setCardSize] = useState(readCardSize);
  const [presence, setPresence] = useState<Presence | null>(null);
  const [presenceWorld, setPresenceWorld] = useState<World | null>(null);
  const [presenceThumb, setPresenceThumb] = useState<string | null>(null);
  const [visitTick, setVisitTick] = useState(0);
  const selection = useWorldSelection(worlds);
  const ownUserId = useOwnUserId();
  const [instanceType] = useInstanceType();
  const [bulkBusy, setBulkBusy] = useState(false);
  const [refreshProgress, setRefreshProgress] = useState<RefreshProgress | null>(null);
  const parentRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const addingRef = useRef(false);
  const busyWorldsRef = useRef<Set<string>>(new Set());

  const filtersActive =
    tags.length > 0 ||
    platforms.length > 0 ||
    releaseStatuses.length > 0 ||
    favoritedOnly ||
    neverVisited ||
    untagged ||
    authorId.length > 0 ||
    authorName.length > 0 ||
    queryDraft.trim().length > 0;

  useEffect(() => {
    if (searchMode !== "library") {
      return;
    }
    const handle = window.setTimeout(() => setQuery(queryDraft), 250);
    return () => window.clearTimeout(handle);
  }, [queryDraft, searchMode]);

  useEffect(() => {
    if (searchMode !== "vrchat") {
      return;
    }
    const handle = window.setTimeout(() => setRemoteQuery(queryDraft.trim()), 400);
    return () => window.clearTimeout(handle);
  }, [queryDraft, searchMode]);

  useEffect(() => {
    if (!active || searchMode !== "vrchat") {
      return;
    }
    let cancelled = false;
    authAccount()
      .then((account) => {
        if (!cancelled) {
          setRemoteSignedIn(account != null);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setRemoteSignedIn(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [active, searchMode]);

  useEffect(() => {
    if (searchMode !== "vrchat" || remoteSignedIn !== true) {
      return;
    }
    const token = ++remoteToken.current;
    remoteOffset.current = 0;
    setRemoteLoading(remoteQuery.length >= 2);
    setRemoteError(null);
    worldsVrchatSearch(remoteQuery, 0)
      .then((page) => {
        if (token !== remoteToken.current) {
          return;
        }
        setRemoteHits(page.hits);
        setRemoteHasMore(page.hasMore);
        remoteOffset.current = 20;
      })
      .catch((reason: unknown) => {
        if (token !== remoteToken.current) {
          return;
        }
        setRemoteHits([]);
        setRemoteHasMore(false);
        setRemoteError(messageOf(reason));
      })
      .finally(() => {
        if (token === remoteToken.current) {
          setRemoteLoading(false);
        }
      });
  }, [searchMode, remoteQuery, remoteSignedIn]);

  useEffect(() => {
    let cancelled = false;
    const filter = { query, tags, platforms, releaseStatuses, favoritedOnly, neverVisited, untagged, authorId, authorName, sort };
    worldsSearch(filter)
      .then((rows) => {
        if (!cancelled) {
          setWorlds(rows);
          setError(null);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(messageOf(reason));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadedOnce(true);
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
  }, [query, tags, platforms, releaseStatuses, favoritedOnly, neverVisited, untagged, authorId, authorName, sort, revision, visitTick]);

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
        setVisitTick((value) => value + 1);
        void refreshMeta();
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlistenAdded = stop;
      }
    });    return () => {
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

  function showPresence() {
    if (!presence?.inLibrary) {
      return;
    }
    worldGet(presence.worldId).then(
      (world) => {
        closingRef.current = false;
        setClosing(false);
        setDrawerKey((key) => key + 1);
        setPreviewing(false);
        setSelected(world);
        setSelectedId(world.id);
        window.requestAnimationFrame(() => {
          document.querySelector<HTMLElement>(`[data-world-id="${CSS.escape(world.id)}"]`)?.scrollIntoView({
            block: "nearest",
          });
        });
      },
      (reason: unknown) => setNotice(messageOf(reason)),
    );
  }

  function addPresence() {
    if (!presence || presence.inLibrary || addingRef.current) {
      return;
    }
    addingRef.current = true;
    setAdding(true);
    const current = presence;
    worldAdd(current.worldId)
      .then((outcome) => {
        setPresence({
          ...current,
          inLibrary: true,
          worldName: outcome.world.name || current.worldName,
        });
        setPresenceWorld(outcome.world);
        setVisitTick((value) => value + 1);
        closingRef.current = false;
        setClosing(false);
        setDrawerKey((key) => key + 1);
        setPreviewing(false);
        setSelected(outcome.world);
        setSelectedId(outcome.world.id);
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
  }, []);

  useEffect(() => {
    if (selectedId) {
      setLastSelectedId(selectedId);
    }
  }, [selectedId]);

  useEffect(() => {
    if (selectedId) {
      const found = worlds.find((world) => world.id === selectedId);
      if (!found) {
        return;
      }
      if (closingRef.current || !selectedRef.current) {
        setDrawerKey((key) => key + 1);
      }
      closingRef.current = false;
      setClosing(false);
      setPreviewing(false);
      setSelected(found);
      return;
    }
    if (!selectedRef.current) {
      return;
    }
    closingRef.current = true;
    setClosing(true);
  }, [worlds, selectedId]);

  useEffect(() => {
    if (!focusId) {
      return;
    }
    let cancelled = false;
    worldGet(focusId).then(
      (world) => {
        if (cancelled) {
          return;
        }
        closingRef.current = false;
        setClosing(false);
        setDrawerKey((key) => key + 1);
        setPreviewing(false);
        setSelected(world);
        setSelectedId(world.id);
        onFocusHandled();
        window.requestAnimationFrame(() => {
          document.querySelector<HTMLElement>(`[data-world-id="${CSS.escape(world.id)}"]`)?.scrollIntoView({
            block: "nearest",
          });
        });
      },
      () => {
        if (!cancelled) {
          onFocusHandled();
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [focusId, onFocusHandled]);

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
    // A live selection needs these listeners even with no drawer open, so this
    // effect cannot bail on `selectedId` alone.
    if (!active && !selection.active) {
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
      setSelectedId(null);
    }
    function onPointer(event: PointerEvent) {
      const target = event.target;
      if (!(target instanceof Element)) {
        return;
      }
      // `.selection-bar` and `.remote-list` must be here: without them, pressing a
      // button in either clears the selection on pointerdown, before that click runs.
      if (target.closest(".rail, .drawer, .card, .row, .remote-list, .presence-card, .selection-bar")) {
        return;
      }
      selection.clear();
      setSelectedId(null);
    }
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onPointer);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onPointer);
    };
  }, [active, selectedId, selection]);

  const virtualizer = useVirtualizer({
    count: searchMode === "library" && layout === "list" ? worlds.length : 0,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 96,
    overscan: 8,
  });

  const countLabel = useMemo(() => {
    const noun = worlds.length === 1 ? "world" : "worlds";
    return `${worlds.length} ${noun}`;
  }, [worlds.length]);

  function selectWorld(id: string, event?: MouseEvent) {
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
    setSelectedId((current) => (current === id ? null : id));
  }

  function showLibrary() {
    setSearchMode("library");
    setQuery(queryDraft);
  }

  function filterAuthor(world: World) {
    const id = world.authorId.trim();
    const name = world.authorName.trim();
    if (!id && !name) {
      return;
    }
    if ((id && id === authorId) || (!id && name === authorName)) {
      setAuthorId("");
      setAuthorName("");
      return;
    }
    setAuthorId(id);
    setAuthorName(name || id);
  }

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
    if (layout === "list") {
      virtualizer.scrollToIndex(nextIndex, { align: "auto" });
    }
    setSelectedId(next.id);
    const worldId = next.id;
    window.requestAnimationFrame(() => {
      parentRef.current
        ?.querySelector(`[data-world-id="${CSS.escape(worldId)}"]`)
        ?.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
  }

  function openInGame(id: string) {
    void openExternal(instanceLaunchUrl(id, ownUserId, instanceType));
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

  function toggleIn(list: string[], value: string, setList: (next: string[]) => void) {
    setList(list.includes(value) ? list.filter((item) => item !== value) : [...list, value]);
  }

  function filterTag(tag: string, extend: boolean) {
    showLibrary();
    setTags((current) => {
      if (!tag) {
        return [];
      }
      const same = (item: string) => item.toLowerCase() === tag.toLowerCase();
      if (extend) {
        return current.some(same) ? current.filter((item) => !same(item)) : [...current, tag];
      }
      if (current.length === 1 && same(current[0])) {
        return [];
      }
      return [tag];
    });
  }
  function applyFilter(filter: SavedFilter) {
    showLibrary();
    const nextSort = isSortKey(filter.sort) ? filter.sort : "added";
    setQueryDraft(filter.query);
    setQuery(filter.query);
    setTags(filter.tags);
    setPlatforms(filter.platforms);
    setReleaseStatuses(filter.releaseStatuses);
    setFavoritedOnly(filter.favoritedOnly);
    setNeverVisited(filter.neverVisited);
    setUntagged(filter.untagged);
    setAuthorId(filter.authorId);
    setAuthorName(filter.authorName);
    setSort(nextSort);
  }

  function clearFilters() {
    setQueryDraft("");
    setQuery("");
    setTags([]);
    setPlatforms([]);
    setReleaseStatuses([]);
    setFavoritedOnly(false);
    setNeverVisited(false);
    setUntagged(false);
    setAuthorId("");
    setAuthorName("");
  }

  async function refreshMeta() {
    try {
      const [counts, filters] = await Promise.all([tagsSummary(libraryFilterRef.current), savedFiltersList()]);
      setTagCounts(counts);
      setSavedFilters(filters);
    } catch (reason) {
      setError(messageOf(reason));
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
      authorId,
      authorName,
      sort,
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
    const nextTags = renamedFilterTags(from, to, tags);
    try {
      const changed = await tagsRename(from, to);
      setTags(nextTags);
      await reloadLibrary(nextTags);
      setNotice(`Renamed ${changed} ${changed === 1 ? "world" : "worlds"}`);
    } catch (reason) {
      setError(messageOf(reason));
    }
  }

  async function deleteTag(name: string) {
    setError(null);
    const gone = name.toLowerCase();
    const nextTags = tags.filter((tag) => {
      const value = tag.toLowerCase();
      return value !== gone && !value.startsWith(`${gone}/`);
    });
    try {
      const changed = await tagsDelete(name);
      setTags(nextTags);
      await reloadLibrary(nextTags);
      setNotice(`Removed ${name} from ${changed} ${changed === 1 ? "world" : "worlds"}`);
    } catch (reason) {
      setError(messageOf(reason));
    }
  }

  /** Re-run the current search and refresh the tag catalogue and open drawer. */
  async function reloadLibrary(activeTags: string[] = tags) {
    const rows = await worldsSearch({
      query,
      tags: activeTags,
      platforms,
      releaseStatuses,
      favoritedOnly,
      neverVisited,
      untagged,
      authorId,
      authorName,
      sort,
    });
    setWorlds(rows);
    await refreshMeta();
    if (selectedId) {
      try {
        const world = await worldGet(selectedId);
        setSelected(world);
        setWorlds((current) => current.map((item) => (item.id === world.id ? world : item)));
      } catch {
        // The drawer already shows what it had; a missing world is not worth an error here.
      }
    }
  }

  function replaceWorld(world: World) {
    setWorlds((current) => current.map((item) => (item.id === world.id ? world : item)));
    setPresenceWorld((current) => (current?.id === world.id ? world : current));
    setPreviewing(false);
    setSelectedId(world.id);
    setSelected(world);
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

  async function addWorld() {
    const value = input.trim();
    if (!value || addingRef.current) {
      return;
    }
    addingRef.current = true;
    setAdding(true);
    setNotice(null);
    setError(null);
    try {
      const outcome = await worldAdd(value);
      setPreviewing(false);
      setSelectedId(outcome.world.id);
      setSelected(outcome.world);
      if (presence?.worldId === outcome.world.id) {
        setPresence({
          ...presence,
          inLibrary: true,
          worldName: outcome.world.name || presence.worldName,
        });
        setPresenceWorld(outcome.world);
      }
      if (outcome.ok) {
        setNotice(`Added ${outcome.world.name || outcome.world.id}`);
        setInput("");
      } else {
        setError(outcome.message);
      }
      const rows = await worldsSearch({
        query,
        tags,
        platforms,
        releaseStatuses,
        favoritedOnly,
        neverVisited,
        untagged,
        authorId,
        authorName,
        sort,
      });
      setWorlds(rows);
      await refreshMeta();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      addingRef.current = false;
      setAdding(false);
    }
  }

  async function addRemote(hit: VrchatWorldHit) {
    if (addingRef.current) {
      return;
    }
    addingRef.current = true;
    setRemoteAddingId(hit.id);
    setNotice(null);
    setError(null);
    try {
      const outcome = await worldAdd(hit.id);
      if (outcome.ok) {
        setNotice(`Added ${outcome.world.name || outcome.world.id}`);
        setRemoteHits((current) =>
          current.map((item) =>
            item.id === outcome.world.id
              ? {
                  ...item,
                  inLibrary: true,
                  name: outcome.world.name || item.name,
                }
              : item,
          ),
        );
        setSelected((current) => (current?.id === outcome.world.id ? outcome.world : current));
        setPreviewing((open) => (open && hit.id === outcome.world.id ? false : open));
        const rows = await worldsSearch({
          query,
          tags,
          platforms,
          releaseStatuses,
          favoritedOnly,
          neverVisited,
          untagged,
          authorId,
          authorName,
          sort,
        });
        setWorlds(rows);
        await refreshMeta();
      } else {
        setError(outcome.message);
      }
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      addingRef.current = false;
      setRemoteAddingId(null);
    }
  }

  async function loadMoreRemote() {
    if (remoteLoading || !remoteHasMore) {
      return;
    }
    const token = remoteToken.current;
    const offset = remoteOffset.current;
    setRemoteLoading(true);
    setRemoteError(null);
    try {
      const page = await worldsVrchatSearch(remoteQuery, offset);
      if (token !== remoteToken.current) {
        return;
      }
      setRemoteHits((current) => [...current, ...page.hits]);
      setRemoteHasMore(page.hasMore);
      remoteOffset.current = offset + 20;
    } catch (reason) {
      if (token === remoteToken.current) {
        setRemoteError(messageOf(reason));
      }
    } finally {
      if (token === remoteToken.current) {
        setRemoteLoading(false);
      }
    }
  }

  async function openRemote(hit: VrchatWorldHit) {
    setRemoteOpeningId(hit.id);
    setError(null);
    try {
      const world = hit.inLibrary ? await worldGet(hit.id) : await worldPreview(hit.id);
      closingRef.current = false;
      setClosing(false);
      setDrawerKey((key) => key + 1);
      setPreviewing(!hit.inLibrary);
      setSelectedId(world.id);
      setSelected(world);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setRemoteOpeningId(null);
    }
  }

  async function refreshWorld(id: string) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      const outcome = await worldRefresh(id);
      replaceWorld(outcome.world);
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
      replaceWorld(await worldSetFavorite(id, favorited));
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
      replaceWorld(await worldSetTags(id, next));
      await refreshMeta();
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
      replaceWorld(await worldSetNote(id, next));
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
    if (selection.selected.size === 0 || bulkBusy) {
      return;
    }
    setBulkBusy(true);
    setError(null);
    try {
      await worldsSetTags([...selection.selected], add, remove);
      setWorlds(
        await worldsSearch({ query, tags, platforms, releaseStatuses, favoritedOnly, neverVisited, untagged, authorId, authorName, sort }),
      );
      await refreshMeta();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBulkBusy(false);
    }
  }

  async function bulkRefresh() {
    if (selection.selected.size === 0 || bulkBusy) {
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
      setWorlds(
        await worldsSearch({ query, tags, platforms, releaseStatuses, favoritedOnly, neverVisited, untagged, authorId, authorName, sort }),
      );
      await refreshMeta();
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
    if (selection.selected.size === 0 || bulkBusy) {
      return;
    }
    setBulkBusy(true);
    setError(null);
    try {
      const removed = await worldsDelete([...selection.selected]);
      selection.clear();
      setSelectedId(null);
      setNotice(`Removed ${removed} ${removed === 1 ? "world" : "worlds"}`);
      setWorlds(
        await worldsSearch({ query, tags, platforms, releaseStatuses, favoritedOnly, neverVisited, untagged, authorId, authorName, sort }),
      );
      await refreshMeta();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBulkBusy(false);
    }
  }

  async function removeWorld(id: string) {
    if (!claimWorld(id)) {
      return;
    }
    try {
      await worldDelete(id);
      setWorlds((current) => current.filter((world) => world.id !== id));
      if (presence?.worldId === id) {
        setPresence({ ...presence, inLibrary: false });
        setPresenceWorld(null);
      }
      if (selectedId === id) {
        setSelectedId(null);
      }
      await refreshMeta();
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
    function galleryColumns() {
      const gallery = parentRef.current?.querySelector(".gallery");
      if (!(gallery instanceof HTMLElement)) {
        return 1;
      }
      const count = getComputedStyle(gallery)
        .gridTemplateColumns.split(" ")
        .filter((track) => track.length > 0).length;
      return Math.max(1, count);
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
      if (searchMode === "vrchat") {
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
      const columns = layout === "gallery" ? galleryColumns() : 1;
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
  }, [active, layout, selectedId, worlds, virtualizer, selection, searchMode]);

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
              {PLATFORM_FILTERS.map((platform) => (
                <button
                  key={platform.id}
                  type="button"
                  className={platforms.includes(platform.id) ? "chip on" : "chip"}
                  aria-pressed={platforms.includes(platform.id)}
                  onClick={() => {
                    showLibrary();
                    toggleIn(platforms, platform.id, setPlatforms);
                  }}
                >
                  {platform.label}
                </button>
              ))}
            </div>
            <div className="rail-chip-row">
              {RELEASE_FILTERS.map((status) => (
                <button
                  key={status}
                  type="button"
                  className={releaseStatuses.includes(status) ? "chip on" : "chip"}
                  aria-pressed={releaseStatuses.includes(status)}
                  onClick={() => {
                    showLibrary();
                    toggleIn(releaseStatuses, status, setReleaseStatuses);
                  }}
                >
                  {status}
                </button>
              ))}
            </div>
            <div className="rail-chip-row">
              <button
                type="button"
                className={favoritedOnly ? "chip on" : "chip"}
                aria-pressed={favoritedOnly}
                onClick={() => {
                  showLibrary();
                  setFavoritedOnly((value) => !value);
                }}
              >
                Favorited
              </button>
              <button
                type="button"
                className={neverVisited ? "chip on" : "chip"}
                aria-pressed={neverVisited}
                onClick={() => {
                  showLibrary();
                  setNeverVisited((value) => !value);
                }}
                title="Worlds with no visit recorded"
              >
                Unvisited
              </button>
              <button
                type="button"
                className={untagged ? "chip on" : "chip"}
                aria-pressed={untagged}
                onClick={() => {
                  showLibrary();
                  setUntagged((value) => !value);
                }}
                title="Worlds with none of your tags"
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
            placeholder={searchMode === "vrchat" ? "Search VRChat by world name" : "Search worlds, #tags, AND / OR / NOT"}
            onChange={(event) => setQueryDraft(event.target.value)}
            aria-label={searchMode === "vrchat" ? "Search VRChat by world name" : "Search worlds"}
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
              className={searchMode === "vrchat" ? "on" : undefined}
              aria-pressed={searchMode === "vrchat"}
              onClick={() => setSearchMode("vrchat")}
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
        {searchMode === "vrchat" ? <p className="hint search-hint">Library filters are paused.</p> : null}
        {searchMode === "library" && (tags.length > 0 || filtersActive) ? (
          <div className="chip-row active-tags">
            {authorName ? (
              <button
                type="button"
                className="tag-pill on"
                aria-label={`Remove ${authorName}`}
                onClick={() => {
                  setAuthorId("");
                  setAuthorName("");
                }}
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
                onClick={() => setTags(tags.filter((item) => item !== tag))}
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
        {searchMode === "library" && selection.active ? (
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
              : selection.active
                ? null
                : loadedOnce
                  ? countLabel
                  : "Loading library…"}
          </span>
          <div className="meta-side">
            {notice ? <span className="notice">{notice}</span> : null}
            {searchMode === "library" ? (
            <>
            <label className="sort">
              <select
                value={sort}
                aria-label="Sort"
                onChange={(event) => setSort(event.target.value as SortKey)}
              >
                <option value="added">Recently added</option>
                <option value="visited">Recently visited</option>
                <option value="myvisits">Most visited by me</option>
                <option value="timespent">Time spent by me</option>
                <option value="photos">Photos taken</option>
                <option value="name">Name</option>
                <option value="updated">Updated</option>
                <option value="visits">Visits (worldwide)</option>
                <option value="favorites">Favorites</option>
                <option value="created">Created</option>
              </select>
            </label>
            <div className="switcher" role="group" aria-label="Library layout">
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
                error={remoteError}
                hasMore={remoteHasMore}
                addingId={remoteAddingId}
                openingId={remoteOpeningId}
                selectedId={selectedId}
                onAdd={(hit) => void addRemote(hit)}
                onOpen={(hit) => void openRemote(hit)}
                onMore={() => void loadMoreRemote()}
                onOpenSettings={onOpenSettings}
              />
            )
          ) : loadedOnce && worlds.length === 0 ? (
            <div className="empty">
              {filtersActive
                ? "No worlds match these filters."
                : "No worlds yet. Paste a world id or a vrchat.com link."}
            </div>
          ) : layout === "gallery" ? (
            <div className="gallery" style={{ "--card-size": `${cardSize}px` } as CSSProperties}>
              {worlds.map((world) => (
                <div
                  key={world.id}
                  className={`card${world.id === selectedId ? " selected" : ""}${selection.selected.has(world.id) ? " picked" : ""}${world.id === lastSelectedId ? " last" : ""}`}
                  data-world-id={world.id}
                >
                  <button type="button" className="card-open" onClick={(event) => selectWorld(world.id, event)}>
                    <Thumb world={world} fill />
                    <span className="card-caption">
                      <span className="card-name">{world.name || world.id}</span>
                    </span>
                  </button>
                  {world.authorName || world.authorId ? (
                    <button
                      type="button"
                      className="card-author"
                      onClick={(event) => {
                        event.stopPropagation();
                        filterAuthor(world);
                      }}
                    >
                      {world.authorName || world.authorId}
                    </button>
                  ) : (
                    <span className="card-author">Unknown author</span>
                  )}
                  <button
                    type="button"
                    className="card-launch"
                    aria-label={`Open ${world.name || world.id} in-game`}
                    onClick={() => openInGame(world.id)}
                  >
                    <LaunchIcon />
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <div className="list-inner" style={{ height: virtualizer.getTotalSize() }}>
              {virtualizer.getVirtualItems().map((item) => {
                const world = worlds[item.index];
                return (
                  <div
                    key={world.id}
                    data-index={item.index}
                    ref={virtualizer.measureElement}
                    className={`row${world.id === selectedId ? " selected" : ""}${selection.selected.has(world.id) ? " picked" : ""}${world.id === lastSelectedId ? " last" : ""}`}
                    data-world-id={world.id}
                    style={{ transform: `translateY(${item.start}px)` }}
                    onClick={(event) => selectWorld(world.id, event)}
                  >
                    <Thumb world={world} />
                    <div className="row-text">
                      <div className="row-title">{world.name || world.id}</div>
                      {world.authorName || world.authorId ? (
                        <button
                          type="button"
                          className="row-author"
                          onClick={(event) => {
                            event.stopPropagation();
                            filterAuthor(world);
                          }}
                        >
                          {world.authorName || world.authorId}
                        </button>
                      ) : (
                        <div className="row-author">Unknown author</div>
                      )}
                      {world.fetchError ? <div className="row-error">Needs refresh</div> : null}
                      {world.userTags.length > 0 ? (
                        <div className="tag-pills">
                          {world.userTags.map((tag) => (
                            <button
                              key={tag}
                              type="button"
                              className="tag-pill"
                              aria-label={tag}
                              onClick={(event) => {
                                event.stopPropagation();
                                filterTag(tag, event.ctrlKey || event.metaKey);
                              }}
                            >
                              <TagName name={tag} />
                            </button>
                          ))}
                        </div>
                      ) : null}
                    </div>
                    <div className="plats">
                      {world.platforms.map((platform) => (
                        <span key={platform}>{platformLabel(platform)}</span>
                      ))}
                    </div>
                    <div className="row-actions">
                      <button
                        type="button"
                        onClick={(event) => {
                          event.stopPropagation();
                          openInGame(world.id);
                        }}
                      >
                        Open In-Game
                      </button>
                      <button
                        type="button"
                        className={world.favorited ? "fav on" : "fav"}
                        aria-pressed={world.favorited}
                        disabled={busyWorlds.has(world.id)}
                        onClick={(event) => {
                          event.stopPropagation();
                          void favoriteWorld(world.id, !world.favorited);
                        }}
                      >
                        {world.favorited ? "Faved" : "Fav"}
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </section>
      {selected ? (
        <WorldDrawer
          key={drawerKey}
          world={selected}
          busy={previewing ? remoteAddingId === selected.id : busyWorlds.has(selected.id)}
          onOpenPicture={onOpenPicture}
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
              void addRemote({
                id: selected.id,
                name: selected.name,
                authorId: selected.authorId,
                authorName: selected.authorName,
                favorites: selected.apiFavoriteCount,
                visits: selected.visits,
                thumbnailUrl: selected.thumbnailImageUrl,
                description: selected.description,
                capacity: selected.capacity,
                publicationDate: selected.publicationDate,
                platforms: selected.platforms,
                authorTags: [],
                inLibrary: false,
              });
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

function LaunchIcon() {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
      <path
        fill="currentColor"
        d="M14 4h6v6h-2V7.4l-7.3 7.3-1.4-1.4L16.6 6H14V4zM6 6h5v2H8v8h8v-3h2v5H6V6z"
      />
    </svg>
  );
}
