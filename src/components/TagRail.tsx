import { useMemo, useState } from "react";

import type { TagCount } from "../types";

export function TagRail({
  tags,
  selected,
  onSelect,
}: {
  tags: TagCount[];
  selected: string[];
  onSelect: (tag: string, shift: boolean) => void;
}) {
  const [apiOpen, setApiOpen] = useState(false);
  const tree = useMemo(() => buildTagTree(tags), [tags]);
  const userTags = tree.user.length > 0;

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
          <TagRows key={node.path} node={node} depth={0} nested={false} selected={selected} onSelect={onSelect} />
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
                  <TagRows key={node.path} node={node} depth={1} nested={false} selected={selected} onSelect={onSelect} />
                ))
              : null}
          </>
        ) : null}
      </div>
    </div>
  );
}

function TagRows({
  node,
  depth,
  nested,
  selected,
  onSelect,
}: {
  node: TagNode;
  depth: number;
  nested: boolean;
  selected: string[];
  onSelect: (tag: string, shift: boolean) => void;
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
  return (
    <>
      <button
        type="button"
        className={className}
        style={{ paddingLeft: 10 + depth * 18 }}
        aria-pressed={on}
        aria-expanded={hasChildren ? open : undefined}
        onClick={(event) => onSelect(node.path, event.shiftKey)}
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
      {open
        ? node.children.map((child) => (
            <TagRows
              key={child.path}
              node={child}
              depth={depth + 1}
              nested
              selected={selected}
              onSelect={onSelect}
            />
          ))
        : null}
    </>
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

function sortNodes(nodes: TagNode[]) {
  nodes.sort((left, right) => {
    const leftBranch = left.children.length > 0 ? 0 : 1;
    const rightBranch = right.children.length > 0 ? 0 : 1;
    return (
      leftBranch - rightBranch || left.label.localeCompare(right.label, undefined, { sensitivity: "base" })
    );
  });
  for (const node of nodes) {
    sortNodes(node.children);
  }
}
