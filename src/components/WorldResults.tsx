import {
  forwardRef,
  memo,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
  type RefObject,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { platformLabel } from "../format";
import type { HistoryAnchor } from "../navigation";
import { findScrollTarget, isBlockedScroll } from "../keyboardScroll";
import { anchorOffset, clampAnchorOffset, drawnRow, itemAnchorScrollTop, reflowAnchor } from "../scrollAnchor";
import type { RecentVisit, World } from "../types";
import { VisitedWorld } from "./VisitedWorld";
import { WorldLaunchButton } from "./WorldLaunchButton";
import { TagName } from "./TagName";
import { Thumb } from "./Thumb";

type ResultRow = World | RecentVisit;

function isVisit(row: ResultRow): row is RecentVisit {
  return "worldId" in row;
}

function resultId(row: ResultRow): string {
  return isVisit(row) ? row.worldId : row.id;
}

const GAP = 10;
const PAD = 10;
const ANCHOR_BUDGET_MS = 1500;

type PendingAnchor = {
  anchor: HistoryAnchor;
  top?: number;
  deadline?: number;
  frame?: number;
};

// Scroll events can arrive on either side of a retry. Compare with the live
// position at the last attempt, allowing for a clamp when content shrinks.
function movedSinceAttempt(pending: PendingAnchor, node: HTMLDivElement): boolean {
  const previous = pending.top;
  pending.top = node.scrollTop;
  const max = Math.max(0, node.scrollHeight - node.clientHeight);
  return previous !== undefined && Math.abs(node.scrollTop - Math.min(previous, max)) >= 1;
}
/** Thumb plus padding. A row with no tags is this tall. */
const LIST_ROW_BASE = 84;
/** One line of tag pills beside the thumb. A second line is clipped. */
const LIST_ROW_TAGS = 100;
const LIST_ROW_ERROR = 18;

export type WorldResultsHandle = {
  scrollToWorld: (index: number) => void;
  /** Gallery columns, or 1 in the list. Keyboard movement uses this. */
  columns: () => number;
  /** The first world actually on screen, and its offset from the top. */
  captureAnchor: () => HistoryAnchor;
  /** Put a saved world back at its saved offset once the layout is ready. */
  restoreAnchor: (anchor: HistoryAnchor) => void;
};

type Props = {
  worlds: ResultRow[];
  onAdd: (id: string) => void;
  addingId: string | null;
  layout: "list" | "gallery";
  cardSize: number;
  /** False while the worlds view is mounted but hidden. Width 0 must not reset the grid. */
  active: boolean;
  scrollRef: RefObject<HTMLDivElement | null>;
  selectedId: string | null;
  lastSelectedId: string | null;
  picked: Set<string>;
  busyIds: Set<string>;
  onSelect: (id: string, event?: MouseEvent) => void;
  onFilterAuthor: (world: World) => void;
  onFilterTag: (tag: string, extend: boolean) => void;
  onOpenInGame: (id: string) => void;
  onFavorite: (id: string, favorited: boolean) => void;
  /** Opens the preset tag picker for a card or row, anchored on its tag button. */
  onEditTags: (world: World, anchor: HTMLButtonElement) => void;
  /** Right-click on a card or row. The view owns the menu, not the list. */
  onContextMenu: (world: World, event: MouseEvent) => void;
  /** The world whose picker is open, so its trigger stays visible while the
   *  pointer is over the portalled menu instead of the card. */
  paletteId: string | null;
  /** The open picker's element id, for the trigger's `aria-controls`. */
  paletteControls: string;
};

function listRowHeight(world: ResultRow): number {
  if (isVisit(world)) return LIST_ROW_BASE;
  let height = world.userTags.length > 0 ? LIST_ROW_TAGS : LIST_ROW_BASE;
  if (world.fetchError) {
    height += LIST_ROW_ERROR;
  }
  return height;
}

/**
 * The library results, list or gallery.
 *
 * Owns the virtualizer so a scroll tick re-renders this grid and not the tag
 * rail or the toolbar around it. Row heights are known up front, so scrolling
 * does not measure each row as it appears.
 */
export const WorldResults = memo(
  forwardRef<WorldResultsHandle, Props>(function WorldResults(
    {
      worlds,
      onAdd,
      addingId,
      layout,
      cardSize,
      active,
      scrollRef,
      selectedId,
      lastSelectedId,
      picked,
      busyIds,
      onSelect,
      onFilterAuthor,
      onFilterTag,
      onOpenInGame,
      onFavorite,
      onEditTags,
      onContextMenu,
      paletteId,
      paletteControls,
    },
    ref,
  ) {
    const [width, setWidth] = useState(0);

    // Last scroll offset taken while the list was actually visible. Hiding the
    // view (display:none) clamps scrollTop to 0; this puts it back.
    const savedScroll = useRef(0);
    const wasActive = useRef(active);
    const activeRef = useRef(active);
    activeRef.current = active;
    const pendingScroll = useRef<number | null>(null);
    const pendingAnchor = useRef<PendingAnchor | null>(null);

    function cancelAnchor() {
      const frame = pendingAnchor.current?.frame;
      if (frame !== undefined) window.cancelAnimationFrame(frame);
      pendingAnchor.current = null;
    }

    function pauseAnchor() {
      const pending = pendingAnchor.current;
      if (pending) {
        cancelAnchor();
        pendingAnchor.current = { anchor: pending.anchor };
      }
    }

    const rememberWidth = (next: number) => {
      // A hidden view reports 0. Adopting that unmounts the gallery, the
      // scroller collapses, and the browser throws away the scroll offset.
      if (next <= 0) {
        return;
      }
      setWidth((current) => (Math.abs(current - next) < 1 ? current : next));
    };

    const available = Math.max(0, width - PAD * 2);
    const columns = layout === "gallery" ? Math.max(1, Math.floor((available + GAP) / (cardSize + GAP))) : 1;
    const cardWidth = columns === 1 ? available : (available - GAP * (columns - 1)) / columns;
    const cardHeight = Math.max(0, cardWidth * (10 / 16));
    const rowCount = layout === "gallery" ? Math.ceil(worlds.length / columns) : worlds.length;

    const virtualizer = useVirtualizer({
      count: layout === "gallery" && width <= 0 ? 0 : rowCount,
      getScrollElement: () => scrollRef.current,
      estimateSize: (index) => {
        if (layout === "gallery") {
          return cardHeight + GAP;
        }
        const world = worlds[index];
        return world ? listRowHeight(world) : LIST_ROW_BASE;
      },
      overscan: layout === "gallery" ? 2 : 6,
    });
    const columnsRef = useRef(columns);
    columnsRef.current = columns;

    /**
     * Where every row is drawn, in the scroller's own pixels.
     *
     * Only the gallery insets its rows by `PAD`; a list row is translated to
     * the virtualizer's own offset. The pad used to be added for both, which
     * was harmless while capture and restore agreed but shifted the list 10px
     * against the gallery on a layout switch. Row heights are known up front,
     * so a restore lands exactly where it was captured.
     */
    const tops = useMemo(() => {

      const extent =
        layout === "gallery"
          ? () => cardHeight + GAP
          : (index: number) => {
              const world = worlds[index];
              return world ? listRowHeight(world) : LIST_ROW_BASE;
            };
      const next = new Array<number>(rowCount);
      let top = layout === "gallery" ? PAD : 0;
      for (let row = 0; row < rowCount; row += 1) {
        next[row] = top;
        top += extent(row);
      }
      return next;
    }, [layout, rowCount, worlds, cardHeight]);

    function readAnchor(): HistoryAnchor {
      const scrollTop = scrollRef.current?.scrollTop ?? 0;
      // Derived from the row extents rather than from the virtualizer: inside a
      // scroll listener its drawn range still describes the previous tick, so
      // asking it here found no world at all on a fling or a jump.
      const row = drawnRow(tops, scrollTop);
      const index = row < 0 ? 0 : row * columns;
      const world = row < 0 ? undefined : worlds[index];
      return {
        key: world ? resultId(world) : "",
        offset: row < 0 ? 0 : anchorOffset(tops[row]!, 0, scrollTop),
        index,
        scrollTop,
      };
    }

    const readAnchorRef = useRef(readAnchor);
    readAnchorRef.current = readAnchor;

    /**
     * The world at the top edge, the layout it was read against, and how tall a
     * row was there.
     *
     * Kept rather than measured at reflow time because a reflow that shortens
     * the list is clamped by the browser while the rows are replaced: by then
     * `scrollTop` points into the new, smaller list and would name a world that
     * was never on screen. It is therefore always kept valid: a scroll tick
     * re-seeds it after every write, and each commit below leaves it describing
     * what is actually on screen. The row height rides along so that an offset
     * measured against a tall card can be rescaled for a short one.
     */
    const seen = useRef<{ geometry: string; extent: number; anchor: HistoryAnchor } | null>(null);
    /**
     * The pixel this component last wrote, so its own scroll echo is not
     * mistaken for the user scrolling.
     *
     * `readAnchor` names the first card of the row at the top edge. After a
     * reflow that is a different world whenever the column count changed, so
     * letting the echo of a restore overwrite `seen` made the next size change
     * anchor a neighbour instead of the card being watched, drifting a row
     * further off with every step.
     */
    const wrote = useRef<number | null>(null);

    function readyToScroll(node: HTMLDivElement | null) {
      if (!active || !node || node.clientWidth <= 0 || node.clientHeight <= 0) {
        return false;
      }
      // Gallery columns must describe the live viewport before targeting a row.
      return layout !== "gallery" || (width > 0 && Math.abs(node.clientWidth - width) < 1);
    }

    useEffect(() => {
      const node = scrollRef.current;
      if (!node) {
        return;
      }
      rememberWidth(node.clientWidth);
      const visible = () => activeRef.current && node.clientWidth > 0 && node.clientHeight > 0;
      // Input can precede its scroll event by a frame, or hit a temporary
      // boundary and produce no event at all. Stop both kinds of retry now.
      const onIntent = () => {
        if (pendingAnchor.current && visible()) {
          cancelAnchor();
        }
      };
      const onWheel = (event: WheelEvent) => {
        if (!event.ctrlKey && event.deltaY !== 0) onIntent();
      };
      const onPointer = (event: PointerEvent) => {
        if (event.target === node && event.button === 0 && event.offsetX >= node.clientWidth) onIntent();
      };
      const onKey = (event: KeyboardEvent) => {
        if (!pendingAnchor.current || !visible() || isBlockedScroll(event)) return;
        if (!["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown", " "].includes(event.key)) return;
        const target = findScrollTarget(event.target, node);
        if (!target || target === node) cancelAnchor();
      };
      const onScroll = () => {
        if (!visible()) {
          return;
        }
        savedScroll.current = node.scrollTop;
        // Our own writes echo back here. Letting one re-anchor would replace the
        // world being watched with whatever card now starts the top row — after
        // a column change that is a different world — so the next size change
        // would anchor a neighbour and drift a row per step.
        if (wrote.current !== null && Math.abs(wrote.current - node.scrollTop) < 1) {
          wrote.current = null;
          return;
        }
        wrote.current = null;
        // Native scrollbar drags may not deliver pointer events.
        if (pendingAnchor.current) {
          if (!movedSinceAttempt(pendingAnchor.current, node)) return;
          cancelAnchor();
        }
        if (seen.current) {
          seen.current.anchor = readAnchorRef.current();
        }
      };
      node.addEventListener("scroll", onScroll, { passive: true });
      node.addEventListener("wheel", onWheel, { passive: true });
      node.addEventListener("touchmove", onIntent, { passive: true });
      node.addEventListener("pointerdown", onPointer);
      window.addEventListener("keydown", onKey);
      const observer = new ResizeObserver(() => {
        rememberWidth(node.clientWidth);
        // A height-only reveal need not cause a render.
        flushAnchorRef.current();
        flushScrollRef.current();
      });
      observer.observe(node);
      return () => {
        node.removeEventListener("scroll", onScroll);
        node.removeEventListener("wheel", onWheel);
        node.removeEventListener("touchmove", onIntent);
        node.removeEventListener("pointerdown", onPointer);
        window.removeEventListener("keydown", onKey);
        observer.disconnect();
      };
    }, [scrollRef]);

    const flushScroll = () => {
      const index = pendingScroll.current;
      if (index == null) {
        return;
      }
      const total = worlds.length;
      if (total === 0) {
        return;
      }
      if (index < 0 || index >= total) {
        pendingScroll.current = null;
        return;
      }
      if (!readyToScroll(scrollRef.current)) {
        return;
      }
      virtualizer.scrollToIndex(Math.floor(index / columns), { align: "auto" });
      pendingScroll.current = null;
    };
    const flushScrollRef = useRef(flushScroll);
    flushScrollRef.current = flushScroll;


    /**
     * Waiting for the scroller to grow to fit the anchor.
     *
     * The inner element's height comes from the virtualizer's own count, which
     * still describes the previous list on the frame a filter's rows land. A
     * target past the end would clamp to the top and the anchor would be lost,
     * so it is kept and retried until the list catches up (or the budget runs
     * out, in which case the closest reachable position is better than the top).
     */
    const flushAnchor = () => {
      const pending = pendingAnchor.current;
      const node = scrollRef.current;
      if (!pending) {
        return;
      }
      if (!node || !readyToScroll(node)) {
        // Hidden time must not consume the retry budget. Layout or resize
        // will resume the pending anchor once there is a real viewport.
        pauseAnchor();
        return;
      }
      if (movedSinceAttempt(pending, node)) {
        cancelAnchor();
        return;
      }
      const { anchor } = pending;
      const target = itemAnchorScrollTop(anchor, worlds, resultId, columns, tops);
      const max = Math.max(0, node.scrollHeight - node.clientHeight);
      if (target > max + 1) {
        const now = performance.now();
        pending.deadline ??= now + ANCHOR_BUDGET_MS;
        if (now < pending.deadline) {
          // Left pending on purpose: the layout effect below retries as soon as
          // the rows change, and this frame loop covers a height that settles
          // without a row change.
          if (pending.frame === undefined) {
            pending.frame = window.requestAnimationFrame(() => {
              pending.frame = undefined;
              if (pendingAnchor.current === pending) flushAnchorRef.current();
            });
          }
          return;
        }
      }
      cancelAnchor();
      node.scrollTop = Math.min(max, Math.max(0, target));
      savedScroll.current = node.scrollTop;
      wrote.current = node.scrollTop;
      if (seen.current) {
        seen.current.anchor = target > max + 1 ? readAnchor() : { ...anchor, scrollTop: node.scrollTop };
      }
    };
    const flushAnchorRef = useRef(flushAnchor);
    flushAnchorRef.current = flushAnchor;

    useEffect(() => pauseAnchor, []);

    useImperativeHandle(
      ref,
      () => ({
        scrollToWorld(index: number) {
          cancelAnchor();
          pendingScroll.current = index;
          flushScrollRef.current();
        },
        columns() {
          return columnsRef.current;
        },
        captureAnchor() {
          return readAnchorRef.current();
        },
        restoreAnchor(anchor: HistoryAnchor) {
          cancelAnchor();
          pendingAnchor.current = { anchor };
          // A pending selection scroll is older intent than the restore.
          pendingScroll.current = null;
          flushAnchorRef.current();
        },
      }),
      [],
    );

    useLayoutEffect(() => {
      const node = scrollRef.current;
      const becameActive = active && !wasActive.current;
      wasActive.current = active;
      if (!active || !node || node.clientWidth <= 0 || node.clientHeight <= 0) {
        pauseAnchor();
        return;
      }
      if (becameActive && node.scrollTop < 1 && savedScroll.current > 1) {
        node.scrollTop = savedScroll.current;
        wrote.current = node.scrollTop;
      }
      const live = node.clientWidth;
      if (Math.abs(live - width) >= 1) {
        setWidth(live);
        return;
      }
      // A reflow moves every row under a scrollTop the browser keeps, so the
      // world that was at the top edge must be put back there instead of
      // trusting the pixel. That world is taken from `seen`, recorded by the
      // scroll tick or by the commit before this one: a reflow that shortens
      // the list is clamped by the browser during layout, so `scrollTop` here
      // already points into the new list and would name the wrong world. A
      // view that was just shown already put its own offset back above.
      const geometry = `${layout}|${layout === "gallery" ? cardSize : 0}|${Math.round(width)}`;
      const extent = layout === "gallery" ? cardHeight + GAP : 0;
      const captured = seen.current;
      if (!becameActive && captured && !pendingAnchor.current && pendingScroll.current === null) {
        const restored = reflowAnchor(captured.geometry, geometry, captured.anchor.scrollTop, captured.anchor);
        if (restored) {
          const offset = clampAnchorOffset(restored.offset, captured.extent, extent);
          pendingAnchor.current = { anchor: { ...restored, offset } };
        }
      }
      virtualizer.measure();
      // Seed the current layout before flushing. Only a completed restore
      // should replace its row leader with the watched card.
      seen.current = { geometry, extent, anchor: readAnchor() };
      if (pendingAnchor.current) {
        flushAnchor();
      } else {
        flushScroll();
      }
    }, [active, width, worlds, layout, cardSize, scrollRef]);

    if (layout === "gallery" && width <= 0) {
      return null;
    }

    function renderVisit(visit: RecentVisit, style: CSSProperties) {
      return (
        <VisitedWorld
          key={`${visit.worldId}:${visit.inLibrary}`}
          visit={visit}
          gallery={layout === "gallery"}
          style={style}
          selected={visit.worldId === selectedId}
          onSelect={onSelect}
          onOpenInGame={onOpenInGame}
          onAdd={onAdd}
          adding={addingId === visit.worldId}
        />
      );
    }

    const items = virtualizer.getVirtualItems();
    if (layout === "gallery") {
      return (
        <div className="gallery-virtual" style={{ height: virtualizer.getTotalSize() + PAD }}>
          {items.map((item) => {
            const start = item.index * columns;
            const row = worlds.slice(start, start + columns);
            return (
              <div
                key={item.key}
                className="gallery-row"
                style={{
                  height: cardHeight,
                  transform: `translateY(${item.start + PAD}px)`,
                }}
              >
                {row.map((world) => isVisit(world) ? renderVisit(world, { width: cardWidth }) : (
                  <GalleryCard
                    key={world.id}
                    world={world}
                    width={cardWidth}
                    selected={world.id === selectedId}
                    picked={picked.has(world.id)}
                    last={world.id === lastSelectedId}
                    onSelect={onSelect}
                    onFilterAuthor={onFilterAuthor}
                    onOpenInGame={onOpenInGame}
                    onEditTags={onEditTags}
                    onContextMenu={onContextMenu}
                    paletteOpen={paletteId === world.id}
                    paletteControls={paletteControls}
                  />
                ))}
              </div>
            );
          })}
        </div>
      );
    }

    return (
      <div className="list-inner" style={{ height: virtualizer.getTotalSize() }}>
        {items.map((item) => {
          const world = worlds[item.index];
          if (!world) {
            return null;
          }
          if (isVisit(world)) {
            return renderVisit(world, { height: item.size, transform: `translateY(${item.start}px)` });
          }
          return (
            <ListRow
              key={world.id}
              world={world}
              height={item.size}
              offset={item.start}
              selected={world.id === selectedId}
              picked={picked.has(world.id)}
              last={world.id === lastSelectedId}
              busy={busyIds.has(world.id)}
              onSelect={onSelect}
              onFilterAuthor={onFilterAuthor}
              onFilterTag={onFilterTag}
              onOpenInGame={onOpenInGame}
              onFavorite={onFavorite}
              onEditTags={onEditTags}
              onContextMenu={onContextMenu}
              paletteOpen={paletteId === world.id}
              paletteControls={paletteControls}
            />
          );
        })}
      </div>
    );
  }),
);

const GalleryCard = memo(function GalleryCard({
  world,
  width,
  selected,
  picked,
  last,
  onSelect,
  onFilterAuthor,
  onOpenInGame,
  onEditTags,
  onContextMenu,
  paletteOpen,
  paletteControls,
}: {
  world: World;
  width: number;
  selected: boolean;
  picked: boolean;
  last: boolean;
  onSelect: (id: string, event?: MouseEvent) => void;
  onFilterAuthor: (world: World) => void;
  onOpenInGame: (id: string) => void;
  onEditTags: (world: World, anchor: HTMLButtonElement) => void;
  onContextMenu: (world: World, event: MouseEvent) => void;
  paletteOpen: boolean;
  paletteControls: string;
}) {
  const title = world.name || world.id;
  const className = `card${selected ? " selected" : ""}${picked ? " picked" : ""}${last ? " last" : ""}`;
  return (
    <div
      className={className}
      data-world-id={world.id}
      style={{ width }}
      onContextMenu={(event) => {
        // The card is the click target for selection; a right-click must not
        // also select it or clear an open multi-selection.
        event.preventDefault();
        event.stopPropagation();
        onContextMenu(world, event);
      }}
    >
      <button type="button" className="card-open" onClick={(event) => onSelect(world.id, event)}>
        <Thumb world={world} fill />
        <span className="card-caption">
          <span className="card-name">{title}</span>
        </span>
      </button>
      {world.authorName || world.authorId ? (
        <button
          type="button"
          className="card-author"
          onClick={(event) => {
            event.stopPropagation();
            onFilterAuthor(world);
          }}
        >
          {world.authorName || world.authorId}
        </button>
      ) : (
        <span className="card-author">Unknown author</span>
      )}
      <button
        type="button"
        className="card-tags"
        aria-label={`Edit tags for ${title}`}
        aria-expanded={paletteOpen}
        aria-controls={paletteOpen ? paletteControls : undefined}
        onClick={(event) => {
          event.stopPropagation();
          onEditTags(world, event.currentTarget);
        }}
      >
        <TagIcon />
      </button>
      <WorldLaunchButton gallery title={title} onLaunch={() => onOpenInGame(world.id)} />
    </div>
  );
});

const ListRow = memo(function ListRow({
  world,
  height,
  offset,
  selected,
  picked,
  last,
  busy,
  onSelect,
  onFilterAuthor,
  onFilterTag,
  onOpenInGame,
  onFavorite,
  onEditTags,
  onContextMenu,
  paletteOpen,
  paletteControls,
}: {
  world: World;
  height: number;
  offset: number;
  selected: boolean;
  picked: boolean;
  last: boolean;
  busy: boolean;
  onSelect: (id: string, event?: MouseEvent) => void;
  onFilterAuthor: (world: World) => void;
  onFilterTag: (tag: string, extend: boolean) => void;
  onOpenInGame: (id: string) => void;
  onFavorite: (id: string, favorited: boolean) => void;
  onEditTags: (world: World, anchor: HTMLButtonElement) => void;
  onContextMenu: (world: World, event: MouseEvent) => void;
  paletteOpen: boolean;
  paletteControls: string;
}) {
  const title = world.name || world.id;
  const className = `row${selected ? " selected" : ""}${picked ? " picked" : ""}${last ? " last" : ""}`;
  return (
    <div
      className={className}
      data-world-id={world.id}
      style={{ height, transform: `translateY(${offset}px)` }}
      onClick={(event) => onSelect(world.id, event)}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onContextMenu(world, event);
      }}
    >
      <Thumb world={world} />
      <div className="row-text">
        <div className="row-title">{title}</div>
        {world.authorName || world.authorId ? (
          <button
            type="button"
            className="row-author"
            onClick={(event) => {
              event.stopPropagation();
              onFilterAuthor(world);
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
                    onFilterTag(tag, event.ctrlKey || event.metaKey);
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
          className="row-tags"
          aria-label={`Edit tags for ${title}`}
          aria-expanded={paletteOpen}
          aria-controls={paletteOpen ? paletteControls : undefined}
          onClick={(event) => {
            event.stopPropagation();
            onEditTags(world, event.currentTarget);
          }}
        >
          <TagIcon />
        </button>
        <WorldLaunchButton title={title} onLaunch={() => onOpenInGame(world.id)} />
        <button
          type="button"
          className={world.favorited ? "fav on" : "fav"}
          aria-pressed={world.favorited}
          disabled={busy}
          onClick={(event) => {
            event.stopPropagation();
            onFavorite(world.id, !world.favorited);
          }}
        >
          {world.favorited ? "Faved" : "Fav"}
        </button>
      </div>
    </div>
  );
});


function TagIcon() {
  return (
    <svg viewBox="0 0 24 24" width="15" height="15" aria-hidden="true">
      <path
        fill="currentColor"
        d="M12.4 3.5H20v7.6l-8.9 8.9a1.4 1.4 0 0 1-2 0l-6.6-6.6a1.4 1.4 0 0 1 0-2l8.9-8.9zm4.3 2.8a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z"
      />
    </svg>
  );
}
