import {
  forwardRef,
  memo,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type MouseEvent,
  type RefObject,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { platformLabel } from "../format";
import type { World } from "../types";
import { TagName } from "./TagName";
import { Thumb } from "./Thumb";

const GAP = 10;
const PAD = 10;
/** Thumb plus padding. A row with no tags is this tall. */
const LIST_ROW_BASE = 84;
/** One line of tag pills beside the thumb. A second line is clipped. */
const LIST_ROW_TAGS = 100;
const LIST_ROW_ERROR = 18;

export type WorldResultsHandle = {
  scrollToWorld: (index: number) => void;
  /** Gallery columns, or 1 in the list. Keyboard movement uses this. */
  columns: () => number;
};

type Props = {
  worlds: World[];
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

function listRowHeight(world: World): number {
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
    const widthRef = useRef(0);
    widthRef.current = width;
    const worldsCountRef = useRef(0);
    worldsCountRef.current = worlds.length;
    // Last scroll offset taken while the list was actually visible. Hiding the
    // view (display:none) clamps scrollTop to 0; this puts it back.
    const savedScroll = useRef(0);
    const wasActive = useRef(active);
    const activeRef = useRef(active);
    activeRef.current = active;
    const pendingScroll = useRef<number | null>(null);

    const rememberWidth = (next: number) => {
      // A hidden view reports 0. Adopting that unmounts the gallery, the
      // scroller collapses, and the browser throws away the scroll offset.
      if (next <= 0) {
        return;
      }
      setWidth((current) => (Math.abs(current - next) < 1 ? current : next));
    };

    useEffect(() => {
      const node = scrollRef.current;
      if (!node) {
        return;
      }
      rememberWidth(node.clientWidth);
      const onScroll = () => {
        // Ignore the clamp to 0 that display:none applies while this view is inactive.
        if (activeRef.current && node.clientWidth > 0) {
          savedScroll.current = node.scrollTop;
        }
      };
      node.addEventListener("scroll", onScroll, { passive: true });
      const observer = new ResizeObserver(() => {
        rememberWidth(node.clientWidth);
      });
      observer.observe(node);
      return () => {
        node.removeEventListener("scroll", onScroll);
        observer.disconnect();
      };
    }, [scrollRef]);

    const available = Math.max(0, width - PAD * 2);
    const columns = Math.max(1, Math.floor((available + GAP) / (cardSize + GAP)));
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
    const virtualizerRef = useRef(virtualizer);
    virtualizerRef.current = virtualizer;
    const columnsRef = useRef(1);
    columnsRef.current = layout === "gallery" ? columns : 1;
    const layoutRef = useRef(layout);
    layoutRef.current = layout;

    const flushScroll = () => {
      const index = pendingScroll.current;
      if (index == null) {
        return;
      }
      const total = worldsCountRef.current;
      if (total === 0) {
        return;
      }
      if (index < 0 || index >= total) {
        pendingScroll.current = null;
        return;
      }
      if (layoutRef.current === "gallery") {
        const live = scrollRef.current?.clientWidth ?? 0;
        // Columns come from the measured width. Scrolling before that
        // measurement lands targets the wrong row.
        if (live <= 0 || widthRef.current <= 0 || Math.abs(live - widthRef.current) >= 1) {
          return;
        }
      }
      const across = Math.max(1, columnsRef.current);
      const row = layoutRef.current === "gallery" ? Math.floor(index / across) : index;
      virtualizerRef.current.scrollToIndex(row, { align: "auto" });
      pendingScroll.current = null;
    };
    const flushScrollRef = useRef(flushScroll);
    flushScrollRef.current = flushScroll;

    useImperativeHandle(
      ref,
      () => ({
        scrollToWorld(index: number) {
          pendingScroll.current = index;
          flushScrollRef.current();
        },
        columns() {
          return layoutRef.current === "gallery" ? Math.max(1, columnsRef.current) : 1;
        },
      }),
      [],
    );

    useLayoutEffect(() => {
      const node = scrollRef.current;
      const becameActive = active && !wasActive.current;
      wasActive.current = active;
      if (!node || !active) {
        return;
      }
      if (becameActive && node.scrollTop < 1 && savedScroll.current > 1) {
        node.scrollTop = savedScroll.current;
      }
      const live = node.clientWidth;
      if (live <= 0) {
        return;
      }
      if (Math.abs(live - width) >= 1) {
        setWidth(live);
        return;
      }
      virtualizerRef.current.measure();
      flushScrollRef.current();
    }, [active, width, worlds, layout, cardSize, scrollRef]);

    if (layout === "gallery" && width <= 0) {
      return null;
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
                {row.map((world) => (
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
      <button
        type="button"
        className="card-launch"
        aria-label={`Open ${title} in-game`}
        onClick={() => onOpenInGame(world.id)}
      >
        <LaunchIcon />
      </button>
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
        <button
          type="button"
          onClick={(event) => {
            event.stopPropagation();
            onOpenInGame(world.id);
          }}
        >
          Open In-Game
        </button>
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
