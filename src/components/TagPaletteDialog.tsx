import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

import { tagsList } from "../api";
import { appliedCount, isTagApplied, leafName, TAG_CATEGORIES, toggleTag } from "../tagPalette";

/** Sentinel mode: the pane lists the user's own tags instead of a preset category. */
const SEARCH_ID = "__search";
/** Utility rows read neutral, not as a curated category. */
const SEARCH_COLOR = "#93a1b3";
/** Height of one tag option row, matching `.tag-option` in styles.css. */
const OPTION_ROW_HEIGHT = 27;
/** Vertical gap between tag option rows, matching `.tag-palette-options` gap. */
const OPTION_GAP = 2;
/** Height of one category row in the left rail, matching styles.css. */
const COLUMN_ROW_HEIGHT = 30;
/** Padding (3 + 3) and border (1 + 1) around the options pane, in px. */
const PANE_CHROME_HEIGHT = 8;
/** Height of the category rail: every category plus the search row. */
const COLUMN_HEIGHT = (TAG_CATEGORIES.length + 1) * COLUMN_ROW_HEIGHT;
/** Tags that fit in a single column before the pane would outgrow the rail. */
const SINGLE_COLUMN_TAGS = Math.max(
  1,
  Math.floor((COLUMN_HEIGHT - PANE_CHROME_HEIGHT + OPTION_GAP) / (OPTION_ROW_HEIGHT + OPTION_GAP)),
);

type Props = {
  tags: string[];
  busy: boolean;
  anchorRef: RefObject<HTMLElement | null>;
  id: string;
  /** `below` hangs off a button; `right` opens beside a context menu. */
  placement?: "below" | "right";
  onChange: (tags: string[]) => void;
  onClose: () => void;
};

export function TagPaletteDialog({
  tags,
  busy,
  anchorRef,
  id,
  placement = "below",
  onChange,
  onClose,
}: Props) {
  const [activeId, setActiveId] = useState<string | null>(null);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [query, setQuery] = useState("");
  const [userTags, setUserTags] = useState<string[] | null>(null);
  const [tagsFailed, setTagsFailed] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  const optionsRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  /** Hover only switches categories after the pointer really moves, never because a
   *  pane resize slid a row under a stationary cursor. */
  const pointerMoveAtRef = useRef(0);
  /** Placement closes the picker when its anchor has left the DOM, without
   *  depending on the identity of `onClose` (callers pass an inline arrow). */
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const optionsId = useId();
  const searchMode = activeId === SEARCH_ID;
  const activeIndex = TAG_CATEGORIES.findIndex((category) => category.id === activeId);
  const activeCategory = TAG_CATEGORIES[activeIndex];

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!userTags) return [];
    return needle ? userTags.filter((tag) => tag.toLowerCase().includes(needle)) : userTags;
  }, [query, userTags]);

  // Long preset categories use the same two-column, widened pane as search so
  // they never scroll inside the tall category rail. The choice is based on the
  // tag count rather than a measured height, so it cannot feed back into the
  // menu's own resize.
  const wideMode = searchMode || (activeCategory ? activeCategory.tags.length > SINGLE_COLUMN_TAGS : false);
  // Column-flow grids need an explicit row count so the first column fills
  // before the second starts. A long preset category fills the whole pane
  // (SINGLE_COLUMN_TAGS rows) down column one and only spills the remainder
  // into column two; a search with more matches than that needs enough rows
  // for two balanced columns and scrolls vertically.
  const wideItems = searchMode ? filtered.length : activeCategory?.tags.length ?? 0;
  const wideRows =
    searchMode ? Math.max(1, Math.ceil(wideItems / 2)) : Math.max(1, Math.min(wideItems, SINGLE_COLUMN_TAGS));

  // Load the user's catalogue once per picker lifetime, on first use of search mode.
  useEffect(() => {
    if (!searchMode || userTags !== null || tagsFailed) return;
    let cancelled = false;
    tagsList()
      .then((next) => {
        if (!cancelled) setUserTags(next);
      })
      .catch(() => {
        if (!cancelled) setTagsFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [searchMode, tagsFailed, userTags]);

  // A real pointer move is what arms hover switching. Changing the mode resizes the
  // pane, which can slide a different row under a stationary cursor and fire
  // `mouseenter` on it; without this guard, clicking search would immediately snap
  // back to whatever category landed under the pointer.
  useEffect(() => {
    function arm() {
      pointerMoveAtRef.current = performance.now();
    }
    document.addEventListener("pointermove", arm, { passive: true });
    return () => document.removeEventListener("pointermove", arm);
  }, []);

  useLayoutEffect(() => {
    pointerMoveAtRef.current = 0;
  }, [activeId]);

  /** Hover is trusted only after the pointer itself moved since the last switch.
   *  Search is sticky: while it is the active pane, hover never pulls away from it.
   *  Clicking a category leaves search. */
  function onMarkerHover(id: string) {
    if (pointerMoveAtRef.current === 0 || searchMode) return;
    setActiveId(id);
  }

  useEffect(() => {
    function isOutside(target: EventTarget | null) {
      return target instanceof Node && !menuRef.current?.contains(target) && !anchorRef.current?.contains(target);
    }
    function onPointerDown(event: PointerEvent) {
      if (isOutside(event.target)) onClose();
    }
    function onFocusIn(event: FocusEvent) {
      if (isOutside(event.target)) onClose();
    }
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
      anchorRef.current?.focus();
    }
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [anchorRef, onClose]);

  // The anchor can leave the document while this is open: the tag button goes
    // with a card scrolled out of the virtualized window, and the context menu
    // goes when its world leaves the results. There is then nothing to point at,
    // and no pointer or key event can reach the picker either, because its
    // outside-dismissal is defined relative to that same anchor — so it closes
    // here instead of sitting on screen.
  //
  // `hadAnchor` keeps the mount commit safe: the ref may legitimately be empty
  // on the very first render.
  const hadAnchor = useRef(false);
  useLayoutEffect(() => {
    const anchor = anchorRef.current;
    if (anchor) {
      hadAnchor.current = true;
      return;
    }
    if (hadAnchor.current) {
      onCloseRef.current();
    }
  });

  // The menu is portalled to the body and positioned in viewport coordinates, so
  // a card's `overflow: hidden` or the virtualized scroller's own clipping can
  // never cut it off. It still flips above the anchor and clamps to the viewport.
  useLayoutEffect(() => {
    function placeMenu() {
      const menu = menuRef.current;
      const anchor = anchorRef.current;
      if (!menu || !anchor) return;
      if (!anchor.isConnected) {
        onCloseRef.current();
        return;
      }
      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;
      menu.style.setProperty("--tag-pane-max-height", `${Math.max(0, viewportHeight - 16)}px`);
      const rect = anchor.getBoundingClientRect();
      // The row or card that owns the trigger can scroll out of view (the list is
      // virtualized, so it may unmount outright). A picker floating over some
      // other world is worse than no picker.
      if (rect.bottom < 0 || rect.top > viewportHeight) {
        onCloseRef.current();
        return;
      }
      // Two-column panes widen the menu past the category width, so measure the
      // rendered box instead of assuming a width.
      const menuBox = menu.getBoundingClientRect();
      const width = Math.min(menuBox.width, viewportWidth - 16);
      const needed = menuBox.height;
      // The category column's own height: the search pane's min-height is capped
      // to it so a short result list never makes the box taller than the stack.
      menu.style.setProperty("--tag-column-height", `${needed}px`);
      let x: number;
      let top: number;
      if (placement === "right") {
        // Beside a context menu: align tops, flip to the left edge of the
        // anchor when the right side has no room, then clamp.
        const beside = rect.right + 8;
        const flipped = rect.left - 8 - width;
        x = beside + width <= viewportWidth - 8 ? beside : Math.max(8, flipped);
        top = Math.max(8, Math.min(rect.top, Math.max(8, viewportHeight - 8 - needed)));
      } else {
        x = Math.max(8, Math.min(rect.left, viewportWidth - 8 - width));
        const below = rect.bottom + 4;
        const above = rect.top - needed - 4;
        top = below + needed <= viewportHeight - 8
          ? below
          : above >= 8
            ? above
            : Math.max(8, Math.min(below, viewportHeight - 8 - needed));
      }
      // A virtualized scroller can leave the anchor itself just outside the
      // viewport; keep the menu reachable rather than mirroring it off-screen.
      const clampedTop = Math.max(8, Math.min(top, Math.max(8, viewportHeight - 8 - needed)));
      const menuRect = menu.getBoundingClientRect();
      const list = optionsRef.current;
      // Clear the previous entry offset before measuring: padding-top feeds into
      // the pane's auto height, so a value left behind by search mode would keep
      // the box inflated after switching back to a category.
      list?.style.removeProperty("--tag-pane-pad-top");
      // `activeIndex` is -1 in search mode, where the search row is last.
      const activeRow = activeIndex >= 0 ? activeIndex : TAG_CATEGORIES.length;
      const markers = menu.querySelectorAll<HTMLElement>(".tag-marker");
      const rowRect = markers[activeRow]?.getBoundingClientRect();

      // The box itself stays centered on the whole category column, exactly as
      // before; only the viewport clamps it.
      const paneHeight = list?.offsetHeight ?? needed;
      const centeredPaneTop = clampedTop + (needed - paneHeight) / 2;
      const paneTop = Math.max(8, Math.min(centeredPaneTop, Math.max(8, viewportHeight - 8 - paneHeight)));
      menu.style.setProperty("--tag-pane-offset", `${paneTop - centeredPaneTop}px`);

      // Centre the entries on the active category's row instead of the box's
      // middle so they fan out from the parent in both directions. Two-column
      // panes fill the first column top-to-bottom before starting the second
      // (`grid-auto-flow: column`), so row r holds item r and item rowCount + r.
      if (list) {
        const style = getComputedStyle(list);
        const columnMode = style.gridTemplateColumns !== "none";
        const gap = parseFloat(style.rowGap) || 0;
        const children = [...list.children] as HTMLElement[];
        let entriesHeight: number;
        if (columnMode) {
          const columns = Math.max(1, style.gridTemplateColumns.split(" ").length);
          // The row count is set explicitly inline (the pane fills column one
          // down to that many rows), so read it from the resolved template
          // instead of re-deriving it from the item count.
          const explicitRows = style.gridTemplateRows.trim();
          const rowCount = explicitRows && explicitRows !== "none"
            ? explicitRows.split(/\s+/).length
            : Math.ceil(children.length / columns);
          let total = 0;
          for (let row = 0; row < rowCount; row += 1) {
            let rowMax = 0;
            for (let column = 0; column < columns; column += 1) {
              const child = children[row + column * rowCount];
              if (child) rowMax = Math.max(rowMax, child.offsetHeight);
            }
            total += rowMax;
          }
          entriesHeight = total + gap * Math.max(0, rowCount - 1);
        } else {
          entriesHeight =
            children.reduce((sum, child) => sum + child.offsetHeight, 0) + gap * Math.max(0, children.length - 1);
        }
        const innerHeight = paneHeight - 2;
        let padTop = Math.max(3, (innerHeight - entriesHeight) / 2);
        if (rowRect) {
          // The box is centered on the menu, so the row's offset inside the box
          // is the same regardless of the box height: rowCenterRel - H/2.
          const rowCenterInBox = rowRect.top - menuRect.top + rowRect.height / 2 - (menuRect.height - paneHeight) / 2;
          const desiredPad = rowCenterInBox - entriesHeight / 2 - 1;
          const maxPad = Math.max(3, innerHeight - 3 - entriesHeight);
          padTop = Math.max(3, Math.min(desiredPad, maxPad));
        }
        list.style.setProperty("--tag-pane-pad-top", `${padTop}px`);
      }
      setOffset((current) => (current.x === x && current.y === clampedTop ? current : { x, y: clampedTop }));
    }

    placeMenu();
    // The anchor can move during its own mount: the right-click menu clamps
    // itself to the viewport in a layout effect, so measuring it on the same
    // pass would place the cascade where the menu was, not where it ended up.
    // One frame later the clamp has committed.
    const settle = requestAnimationFrame(placeMenu);
    window.addEventListener("resize", placeMenu);
    window.addEventListener("scroll", placeMenu, true);
    return () => {
      cancelAnimationFrame(settle);
      window.removeEventListener("resize", placeMenu);
      window.removeEventListener("scroll", placeMenu, true);
    };
  }, [activeCategory, activeIndex, anchorRef, searchMode, filtered.length, placement]);

  /** The marker at an index, resolving the search row to its input. */
  function markerAt(index: number): HTMLElement | null {
    const markers = menuRef.current?.querySelectorAll<HTMLElement>(".tag-marker");
    const marker = markers?.[index];
    return marker?.querySelector<HTMLElement>("input") ?? marker ?? null;
  }

  function firstOption(): HTMLButtonElement | null {
    return optionsRef.current?.querySelector<HTMLButtonElement>("button:not(:disabled)") ?? null;
  }

  function onCategoryKey(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.key === "ArrowRight") {
      event.preventDefault();
      firstOption()?.focus();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
      event.preventDefault();
      const total = TAG_CATEGORIES.length + 1;
      const next = event.key === "Home" ? 0 : event.key === "End" ? total - 1
        : (index + (event.key === "ArrowDown" ? 1 : -1) + total) % total;
      markerAt(next)?.focus();
    }
  }

  function onSearchKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      // Enter the filtered list, or wrap back to the first category when it is empty.
      (firstOption() ?? markerAt(0))?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      markerAt(TAG_CATEGORIES.length - 1)?.focus();
    }
  }

  const emptyLabel = tagsFailed
    ? "Tags unavailable"
    : userTags === null
      ? "Loading tags…"
      : query.trim()
        ? "No tags match"
        : "No user tags yet";

  return createPortal(
    <div
      ref={menuRef}
      id={id}
      className={wideMode ? "tag-palette-menu tag-palette-menu-search" : "tag-palette-menu"}
      role="group"
      aria-label="Browse preset tags"
      style={{
        left: offset.x,
        top: offset.y,
        gridTemplateRows: `repeat(${TAG_CATEGORIES.length + 1}, 30px)`,
      }}
      onClick={(event) => event.stopPropagation()}
    >
      {TAG_CATEGORIES.map((category, index) => {
        const count = appliedCount(tags, category);
        const active = category.id === activeId;
        return (
          <button
            type="button"
            key={category.id}
            className={active ? "tag-marker on" : count > 0 ? "tag-marker has-tags" : "tag-marker"}
            style={{ "--marker": category.color, gridRow: index + 1 } as CSSProperties}
            aria-label={`${category.label} tags${count > 0 ? `, ${count} applied` : ""}`}
            aria-expanded={active}
            aria-controls={active ? optionsId : undefined}
            onMouseEnter={() => onMarkerHover(category.id)}
            onFocus={() => setActiveId(category.id)}
            onClick={() => setActiveId(category.id)}
            onKeyDown={(event) => onCategoryKey(event, index)}
          >
            <span>{category.label}</span>
            {count > 0 ? <span className="tag-marker-count" aria-hidden="true">{count}</span> : null}
          </button>
        );
      })}
      <div
        className={searchMode ? "tag-marker tag-marker-search on" : "tag-marker tag-marker-search"}
        style={{ "--marker": SEARCH_COLOR, gridRow: TAG_CATEGORIES.length + 1 } as CSSProperties}
        onClick={() => searchRef.current?.focus()}
      >
        <input
          ref={searchRef}
          type="text"
          value={query}
          placeholder="Search tags"
          aria-label="Search user tags"
          autoComplete="off"
          spellCheck={false}
          onFocus={() => setActiveId(SEARCH_ID)}
          onChange={(event) => {
            setQuery(event.target.value);
            setActiveId(SEARCH_ID);
          }}
          onKeyDown={onSearchKey}
        />
      </div>
      {searchMode ? (
        <div
          ref={optionsRef}
          id={optionsId}
          className="tag-palette-options tag-palette-options-search"
          role="group"
          aria-label="Your tags"
          style={{
            "--marker": SEARCH_COLOR,
            gridTemplateRows: `repeat(${wideRows}, auto)`,
          } as CSSProperties}
          onKeyDown={(event) => {
            if (event.key === "ArrowLeft") {
              event.preventDefault();
              searchRef.current?.focus();
            }
          }}
        >
          {filtered.length === 0 ? (
            <p className="tag-palette-empty">{emptyLabel}</p>
          ) : (
            filtered.map((tag) => {
              const applied = isTagApplied(tags, tag);
              return (
                <button
                  type="button"
                  key={tag}
                  className={applied ? "tag-option on" : "tag-option"}
                  aria-pressed={applied}
                  title={tag}
                  disabled={busy}
                  onClick={() => onChange(toggleTag(tags, tag))}
                >
                  <span className="tag-option-mark" aria-hidden="true">{applied ? "✓" : ""}</span>
                  <span className="tag-option-path">{tag}</span>
                </button>
              );
            })
          )}
        </div>
      ) : activeCategory ? (
        <div
          ref={optionsRef}
          id={optionsId}
          className={wideMode ? "tag-palette-options tag-palette-options-search" : "tag-palette-options"}
          role="group"
          aria-label={`${activeCategory.label} tags`}
          style={
            wideMode
              ? ({ "--marker": activeCategory.color, gridTemplateRows: `repeat(${wideRows}, auto)` } as CSSProperties)
              : ({ "--marker": activeCategory.color } as CSSProperties)
          }
          onKeyDown={(event) => {
            if (event.key === "ArrowLeft") {
              event.preventDefault();
              markerAt(activeIndex)?.focus();
            }
          }}
        >
          {activeCategory.tags.map((tag) => {
            const applied = isTagApplied(tags, tag);
            return (
              <button
                type="button"
                key={tag}
                className={applied ? "tag-option on" : "tag-option"}
                aria-pressed={applied}
                disabled={busy}
                onClick={() => onChange(toggleTag(tags, tag))}
              >
                <span className="tag-option-mark" aria-hidden="true">{applied ? "✓" : ""}</span>
                {leafName(tag)}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>,
    document.body,
  );
}
