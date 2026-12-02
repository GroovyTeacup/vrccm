import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";

import type { TagCount } from "../types";

type Props = {
  tags: TagCount[];
  selected: string[];
  onSelect: (tag: string, extend: boolean) => void;
  /** Rename a user tag and its subtree, merging into an existing name. */
  onRename: (from: string, to: string) => Promise<void>;
  /** Delete a user tag and its subtree. */
  onDelete: (name: string) => Promise<void>;
};

/** The row a context menu was opened on, and where it should appear. */
type MenuState = { path: string; label: string; x: number; y: number };

export function TagRail({ tags, selected, onSelect, onRename, onDelete }: Props) {
  const [apiOpen, setApiOpen] = useState(false);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [confirming, setConfirming] = useState(false);
  // The tag being renamed lives separately from the menu: choosing Rename
  // closes the menu, so reading the target off `menu` would lose it.
  const [renaming, setRenaming] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const tree = useMemo(() => buildTagTree(tags), [tags]);
  const userTags = tree.user.length > 0;

  function openMenu(event: React.MouseEvent, path: string, label: string) {
    event.preventDefault();
    event.stopPropagation();
    setConfirming(false);
    setMenu({ path, label, x: event.clientX, y: event.clientY });
  }

  function closeMenu() {
    setMenu(null);
    setConfirming(false);
  }

  async function remove() {
    if (!menu || busy) {
      return;
    }
    setBusy(true);
    try {
      await onDelete(menu.path);
      closeMenu();
    } finally {
      setBusy(false);
    }
  }

  async function rename(next: string) {
    const from = renaming;
    setRenaming(null);
    if (!from || busy) {
      return;
    }
    const trimmed = next.trim();
    if (!trimmed || trimmed.toLowerCase() === from.toLowerCase()) {
      return;
    }
    setBusy(true);
    try {
      await onRename(from, trimmed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="tag-body">
      <button
        type="button"
        className={selected.length === 0 ? "tag-row on" : "tag-row"}
        aria-pressed={selected.length === 0}
        onClick={() => onSelect("", false)}
      >
        <span className="tag-label">All</span>
      </button>
      <div className="tag-scroll">
        {tree.user.length === 0 && tree.api.length === 0 ? (
          <p className="tag-empty">Tag a world to start a category.</p>
        ) : null}
        {tree.user.map((node) => (
          <TagRows
            key={node.path}
            node={node}
            depth={0}
            nested={false}
            selected={selected}
            onSelect={onSelect}
            onMenu={openMenu}
            renaming={renaming}
            busy={busy}
            onRenameChange={setRenaming}
            onRenameCommit={(next) => void rename(next)}
          />
        ))}
        {tree.api.length > 0 ? (
          <>
            <button
              type="button"
              className={userTags ? "tag-divider" : "tag-divider first"}
              aria-expanded={apiOpen}
              onClick={() => setApiOpen((open) => !open)}
            >
              <span>{apiOpen ? "▾" : "▸"} VRChat</span>
            </button>
            {apiOpen
              ? tree.api.map((node) => (
                  <TagRows
                    key={node.path}
                    node={node}
                    depth={1}
                    nested={false}
                    selected={selected}
                    onSelect={onSelect}
                  />
                ))
              : null}
          </>
        ) : null}
      </div>
      {menu ? (
        <TagMenu
          menu={menu}
          confirming={confirming}
          busy={busy}
          onClose={closeMenu}
          onRename={() => {
            setRenaming(menu.path);
            closeMenu();
          }}
          onDelete={() => {
            if (confirming) {
              void remove();
            } else {
              setConfirming(true);
            }
          }}
        />
      ) : null}
    </div>
  );
}

/**
 * The right-click menu for a user tag.
 *
 * Rendered fixed at the pointer rather than inside the row, so the rail's
 * scroll container cannot clip it. Positioned after mount because its size is
 * only known once it is in the document.
 */
function TagMenu({
  menu,
  confirming,
  busy,
  onClose,
  onRename,
  onDelete,
}: {
  menu: MenuState;
  confirming: boolean;
  busy: boolean;
  onClose: () => void;
  onRename: () => void;
  onDelete: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({ left: menu.x, top: menu.y });

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) {
      return;
    }
    const margin = 8;
    const { width, height } = element.getBoundingClientRect();
    setPosition({
      left: Math.min(menu.x, window.innerWidth - width - margin),
      top: Math.min(menu.y, window.innerHeight - height - margin),
    });
  }, [menu.x, menu.y, confirming]);

  useEffect(() => {
    function onPointer(event: PointerEvent) {
      if (!ref.current?.contains(event.target as Node)) {
        onClose();
      }
    }
    function onKey(event: globalThis.KeyboardEvent) {
      if (event.key === "Escape") {
        onClose();
      }
    }
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [onClose]);

  return (
    <div
      ref={ref}
      className="tag-ctx"
      style={{ left: position.left, top: position.top }}
      role="menu"
      aria-label={`Actions for ${menu.label}`}
    >
      <button type="button" role="menuitem" className="tag-ctx-row" disabled={busy} onClick={onRename}>
        Rename…
      </button>
      <button
        type="button"
        role="menuitem"
        className={confirming ? "tag-ctx-row danger" : "tag-ctx-row"}
        disabled={busy}
        onClick={onDelete}
      >
        {confirming ? "Confirm delete" : "Delete"}
      </button>
    </div>
  );
}

function TagRows({
  node,
  depth,
  nested,
  selected,
  onSelect,
  onMenu,
  renaming,
  busy = false,
  onRenameChange,
  onRenameCommit,
}: {
  node: TagNode;
  depth: number;
  nested: boolean;
  selected: string[];
  onSelect: (tag: string, extend: boolean) => void;
  /** Only user rows get a context menu; API rows pass nothing. */
  onMenu?: (event: React.MouseEvent, path: string, label: string) => void;
  renaming?: string | null;
  busy?: boolean;
  onRenameChange?: (path: string | null) => void;
  onRenameCommit?: (next: string) => void;
}) {
  const on = selected.some((item) => item.toLowerCase() === node.path.toLowerCase());
  const hasChildren = node.children.length > 0;
  const open = selected.some((item) => {
    const value = item.toLowerCase();
    const path = node.path.toLowerCase();
    return value === path || value.startsWith(`${path}/`);
  });
  const className = ["tag-row", on ? "on" : "", nested ? "nested" : "", hasChildren ? "parent" : ""]
    .filter(Boolean)
    .join(" ");
  const editing = renaming === node.path;

  return (
    <>
      {editing ? (
        <RenameRow
          node={node}
          depth={depth}
          busy={busy}
          onCancel={() => onRenameChange?.(null)}
          onCommit={(next) => onRenameCommit?.(next)}
        />
      ) : (
        <button
          type="button"
          className={className}
          style={{ paddingLeft: 10 + depth * 18 }}
          aria-pressed={on}
          aria-expanded={hasChildren ? open : undefined}
          onClick={(event) => onSelect(node.path, event.ctrlKey || event.metaKey)}
          onContextMenu={onMenu ? (event) => onMenu(event, node.path, node.label) : undefined}
        >
          {hasChildren ? (
            <span className="tag-main">
              <span className="tag-twist" aria-hidden="true">
                {open ? "▾" : "▸"}
              </span>
              <span className="tag-label">{node.label}</span>
            </span>
          ) : nested ? (
            <span className="tag-main">
              <span className="tag-nest" aria-hidden="true" />
              <span className="tag-label">{node.label}</span>
            </span>
          ) : (
            <span className="tag-label">{node.label}</span>
          )}
          <span className="tag-count">{node.count}</span>
        </button>
      )}
      {open
        ? node.children.map((child) => (
            <TagRows
              key={child.path}
              node={child}
              depth={depth + 1}
              nested
              selected={selected}
              onSelect={onSelect}
              onMenu={onMenu}
              renaming={renaming}
              busy={busy}
              onRenameChange={onRenameChange}
              onRenameCommit={onRenameCommit}
            />
          ))
        : null}
    </>
  );
}

/**
 * A tag row swapped for an input.
 *
 * Prefilled with the whole path, not just the last segment, because renaming a
 * parent renames everything under it; the operation is subtree-wide, so the
 * field has to show what will actually be written.
 */
function RenameRow({
  node,
  depth,
  busy,
  onCancel,
  onCommit,
}: {
  node: TagNode;
  depth: number;
  busy: boolean;
  onCancel: () => void;
  onCommit: (next: string) => void;
}) {
  const [draft, setDraft] = useState(node.path);
  const inputRef = useRef<HTMLInputElement>(null);
  // Escape must not also blur-commit, so the cancel path sets this first.
  const cancelled = useRef(false);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  function onKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Enter") {
      event.preventDefault();
      onCommit(draft);
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancelled.current = true;
      onCancel();
    }
  }

  return (
    <div className="tag-row renaming" style={{ paddingLeft: 10 + depth * 18 }}>
      <input
        ref={inputRef}
        className="tag-rename"
        value={draft}
        aria-label={`Rename ${node.path}`}
        disabled={busy}
        spellCheck={false}
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={onKey}
        onBlur={() => {
          if (cancelled.current) {
            return;
          }
          const next = draft.trim();
          if (next && next !== node.path) {
            onCommit(next);
          } else {
            onCancel();
          }
        }}
      />
    </div>
  );
}

type TagNode = {
  path: string;
  label: string;
  count: number;
  children: TagNode[];
};

function buildTagTree(tags: TagCount[]): { user: TagNode[]; api: TagNode[] } {
  return {
    user: nestTags(tags.filter((tag) => tag.source === "user")),
    api: nestTags(tags.filter((tag) => tag.source === "api")),
  };
}

function nestTags(tags: TagCount[]): TagNode[] {
  const roots: TagNode[] = [];
  const index = new Map<string, TagNode>();
  const ordered = [...tags].sort(
    (left, right) => left.name.split("/").length - right.name.split("/").length || left.name.localeCompare(right.name),
  );
  for (const tag of ordered) {
    const parts = tag.name.split("/").filter((part) => part.length > 0);
    let parentPath = "";
    let siblings = roots;
    parts.forEach((part, partIndex) => {
      const path = parentPath ? `${parentPath}/${part}` : part;
      let node = index.get(path.toLowerCase());
      if (!node) {
        node = { path, label: part, count: 0, children: [] };
        index.set(path.toLowerCase(), node);
        siblings.push(node);
      }
      if (partIndex === parts.length - 1) {
        node.count = tag.count;
        node.path = tag.name;
      }
      parentPath = node.path;
      siblings = node.children;
    });
  }
  sortNodes(roots);
  return roots;
}

/** True when the label's first letter is lowercase (digits/symbols are not). */
function isLowerStart(label: string): boolean {
  const first = label.trimStart().charAt(0);
  return first !== "" && first === first.toLowerCase() && first !== first.toUpperCase();
}

/**
 * Order siblings: tags starting lowercase sink below the rest, so a rail full of
 * capitalised tags reads as a "Categories" block at the bottom. Within each
 * case bucket parents stay above leaves, then alphabetical.
 */
function sortNodes(nodes: TagNode[]) {
  nodes.sort((left, right) => {
    const leftLower = isLowerStart(left.label) ? 1 : 0;
    const rightLower = isLowerStart(right.label) ? 1 : 0;
    const leftBranch = left.children.length > 0 ? 0 : 1;
    const rightBranch = right.children.length > 0 ? 0 : 1;
    return (
      leftLower - rightLower ||
      leftBranch - rightBranch ||
      left.label.localeCompare(right.label, undefined, { sensitivity: "base" }) ||
      left.label.localeCompare(right.label)
    );
  });
  for (const node of nodes) {
    sortNodes(node.children);
  }
}
