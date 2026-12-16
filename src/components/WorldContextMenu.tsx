import { useEffect, useLayoutEffect, useState, type RefObject } from "react";

import type { World } from "../types";

/** What `onCopy` was asked to put on the clipboard. */
export type CopyKind = "id" | "link" | "name";

type Props = {
  world: World;
  busy: boolean;
  /** Pointer position the menu was opened at, in viewport coordinates. */
  x: number;
  y: number;
  /** Owned by the caller: the tag cascade anchors itself to this box. */
  menuRef: RefObject<HTMLDivElement | null>;
  /** True while the tag cascade is open beside this menu; Escape dismisses it first. */
  paletteOpen: boolean;
  onClose: () => void;
  onFavorite: (id: string, favorited: boolean) => void;
  onOpenInGame: (id: string) => void;
  onCopy: (kind: CopyKind) => void;
  onDelete: (id: string) => void;
};

/**
 * The right-click menu for a world card or row.
 *
 * Rendered fixed at the pointer rather than inside the card, so the gallery's
 * `overflow: hidden` and the virtualized scroller cannot clip it. The tag
 * cascade is anchored to this element, so it appears immediately to the right.
 */
export function WorldContextMenu({
  world,
  busy,
  x,
  y,
  menuRef,
  paletteOpen,
  onClose,
  onFavorite,
  onOpenInGame,
  onCopy,
  onDelete,
}: Props) {
  const [position, setPosition] = useState({ left: x, top: y });
  const [confirmRemove, setConfirmRemove] = useState(false);
  const title = world.name || world.id;

  // Size is only known once the menu is in the document, so the clamp runs
  // after mount and again whenever a row's label grows.
  useLayoutEffect(() => {
    const element = menuRef.current;
    if (!element) {
      return;
    }
    const margin = 8;
    const { width, height } = element.getBoundingClientRect();
    setPosition({
      left: Math.max(margin, Math.min(x, window.innerWidth - width - margin)),
      top: Math.max(margin, Math.min(y, window.innerHeight - height - margin)),
    });
  }, [menuRef, x, y, confirmRemove]);

  useEffect(() => {
    function onPointer(event: PointerEvent) {
      const target = event.target;
      if (!(target instanceof Node)) {
        return;
      }
      if (menuRef.current?.contains(target)) {
        return;
      }
      // The cascade is a sibling portal, not a child. Treating it as outside
      // would tear down the menu the moment a tag is toggled.
      if (target instanceof Element && target.closest(".tag-palette-menu")) {
        return;
      }
      onClose();
    }
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape") {
        return;
      }
      // The cascade sits beside this menu and handles the press itself, so one
      // Escape dismisses the picker and the next one dismisses the menu.
      if (paletteOpen) {
        return;
      }
      // A pending confirm is cancelled first; the menu itself closes on the
      // next press, matching the drawer's two-step remove.
      if (confirmRemove) {
        event.stopPropagation();
        setConfirmRemove(false);
        return;
      }
      event.stopPropagation();
      onClose();
    }
    document.addEventListener("pointerdown", onPointer, true);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onPointer, true);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [confirmRemove, menuRef, onClose, paletteOpen]);

  return (
    <div
      ref={menuRef}
      className="world-ctx"
      role="menu"
      aria-label={`Actions for ${title}`}
      tabIndex={-1}
      style={{ left: position.left, top: position.top }}
      onContextMenu={(event) => event.preventDefault()}
    >
      <p className="world-ctx-title" title={title}>
        {title}
      </p>
      <button
        type="button"
        role="menuitem"
        className="world-ctx-row"
        aria-pressed={world.favorited}
        disabled={busy}
        onClick={() => onFavorite(world.id, !world.favorited)}
      >
        {world.favorited ? "Favorited" : "Favorite"}
      </button>
      <button type="button" role="menuitem" className="world-ctx-row" onClick={() => onCopy("id")}>
        Copy ID
      </button>
      <button type="button" role="menuitem" className="world-ctx-row" onClick={() => onCopy("link")}>
        Copy link
      </button>
      <button type="button" role="menuitem" className="world-ctx-row" onClick={() => onCopy("name")}>
        Copy name
      </button>
      <button
        type="button"
        role="menuitem"
        className="world-ctx-row"
        disabled={busy}
        onClick={() => onOpenInGame(world.id)}
      >
        Open instance
      </button>
      <div className="world-ctx-sep" role="separator" />
      <button
        type="button"
        role="menuitem"
        className={confirmRemove ? "world-ctx-row danger" : "world-ctx-row"}
        disabled={busy}
        onClick={() => {
          if (confirmRemove) {
            onDelete(world.id);
            return;
          }
          setConfirmRemove(true);
        }}
      >
        {confirmRemove ? "Confirm remove" : "Remove from library"}
      </button>
    </div>
  );
}
