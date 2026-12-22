import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

import type { HistoryEntry } from "../navigation";
import type { Navigation } from "../useNavigation";

type Overflow = "earlier" | "later";

/** Keep both endpoints and the current step visible, then fit their neighbors. */
export function NavigationBar({ nav }: { nav: Navigation }) {
  const { history, canBack, canForward, back, forward, jump } = nav;
  const [expanded, setExpanded] = useState<Overflow | null>(null);
  const overflowRef = useRef<HTMLDivElement>(null);
  const rowRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);
  const [{ before, after }, setVisible] = useState({ before: 0, after: 0 });
  const { entries, cursor } = history;
  const start = Math.max(0, cursor - before);
  const end = cursor + 1 + after;

  useLayoutEffect(() => {
    const row = rowRef.current;
    const measure = measureRef.current;
    if (!row || !measure || !entries.length) return;

    const update = () => {
      const [more, separator, ...items] = Array.from(measure.children, (node) =>
        node.getBoundingClientRect().width,
      );
      const gap = parseFloat(getComputedStyle(measure).columnGap);
      const spacing = separator + 2 * gap;
      // Count each item with a separator, then credit the missing first one.
      const budget = row.getBoundingClientRect().width + spacing;
      const widths = items.map((width) => width + spacing);
      const overflow = more + spacing;
      const newest = widths.length - 1;
      let first = 0;
      let last = newest;
      if (widths.reduce((total, width) => total + width, 0) > budget) {
        first = last = cursor;
        let used = widths[cursor];
        if (cursor > 0) used += widths[0] + (cursor > 1 ? overflow : 0);
        if (cursor < newest) used += widths[newest] + (cursor < newest - 1 ? overflow : 0);
        // Endpoints are already counted. Add the nearest interior steps, and
        // reclaim the overflow button when the gap on that side disappears.
        while (true) {
          const left = first > 1 ? widths[first - 1] - (first === 2 ? overflow : 0) : Infinity;
          const right = last < newest - 1 ? widths[last + 1] - (last === newest - 2 ? overflow : 0) : Infinity;
          const addLeft = used + left <= budget;
          if (addLeft) {
            first--;
            used += left;
          }
          const addRight = used + right <= budget;
          if (addRight) {
            last++;
            used += right;
          }
          if (!addLeft && !addRight) break;
        }
      }
      setVisible((prev) => prev.before === cursor - first && prev.after === last - cursor
        ? prev : { before: cursor - first, after: last - cursor });
    };

    update();
    const observer = new ResizeObserver(update);
    observer.observe(row);
    observer.observe(measure);
    return () => observer.disconnect();
  }, [entries, cursor]);

  useEffect(() => {
    setExpanded(null);
  }, [cursor]);

  useEffect(() => {
    if ((expanded === "earlier" && start <= 1) || (expanded === "later" && end >= entries.length - 1)) {
      setExpanded(null);
    }
  }, [expanded, start, end, entries.length]);

  useEffect(() => {
    if (!expanded) {
      return;
    }
    function onPointer(event: PointerEvent) {
      const target = event.target;
      if (target instanceof Node && overflowRef.current?.contains(target)) {
        return;
      }
      setExpanded(null);
    }
    window.addEventListener("pointerdown", onPointer);
    return () => window.removeEventListener("pointerdown", onPointer);
  }, [expanded]);

  // Escape shuts the earlier-steps menu before any view treats it as a close.
  // Capture phase, so the drawer and the selection never see the same press.
  useEffect(() => {
    if (!expanded) {
      return;
    }
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      setExpanded(null);
    }
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [expanded]);

  // Alt+Left/Right, the browser convention. The views own plain arrows and
  // reject modifiers, so nothing here competes with moving through a list.
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (!event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
        return;
      }
      const target = event.target;
      if (
        target instanceof HTMLElement &&
        target.closest("input, textarea, select, [contenteditable='true']")
      ) {
        return;
      }
      if (event.defaultPrevented) {
        return;
      }
      event.preventDefault();
      if (event.key === "ArrowLeft") {
        back();
      } else {
        forward();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [back, forward]);

  function crumb(entry: HistoryEntry, state: "behind" | "here" | "ahead"): ReactNode {
    const className = state === "here" ? "crumb on" : state === "ahead" ? "crumb ahead" : "crumb";
    return (
      <button
        key={entry.id}
        type="button"
        className={className}
        aria-current={state === "here" ? "page" : undefined}
        title={`${entry.label}${entry.detail ? ` · ${entry.detail}` : ""}`}
        onClick={() => jump(entry.id)}
      >
        <span className="crumb-label">{entry.label}</span>
        {entry.detail ? <span className="crumb-detail">{entry.detail}</span> : null}
      </button>
    );
  }

  // One flat list so separators sit between crumbs and never trail the end.
  const nodes: ReactNode[] = [];
  const push = (node: ReactNode, key: string) => {
    if (nodes.length > 0) {
      nodes.push(
        <span key={`sep-${key}`} className="crumb-sep" aria-hidden="true">
          ›
        </span>,
      );
    }
    nodes.push(node);
  };

  function overflow(side: Overflow, hidden: HistoryEntry[]) {
    if (!hidden.length) return;
    const open = expanded === side;
    push(
      <div className="crumb-overflow" ref={open ? overflowRef : undefined} key={side}>
        <button
          type="button"
          className={open ? "crumb more on" : "crumb more"}
          aria-label={`${hidden.length} ${side} steps`}
          aria-expanded={open}
          onClick={() => setExpanded(open ? null : side)}
        >
          …
        </button>
        {open ? (
          <div className={`crumb-menu ${side}`} role="menu" aria-label={`${side === "earlier" ? "Earlier" : "Later"} steps`}>
            {hidden.map((entry) => (
              <button
                key={entry.id}
                type="button"
                role="menuitem"
                className="crumb-menu-item"
                title={entry.label}
                onClick={() => {
                  setExpanded(null);
                  jump(entry.id);
                }}
              >
                <span className="crumb-label">{entry.label}</span>
                {entry.detail ? <span className="crumb-detail">{entry.detail}</span> : null}
              </button>
            ))}
          </div>
        ) : null}
      </div>,
      side,
    );
  }

  const state = (index: number) => index === cursor ? "here" : index < cursor ? "behind" : "ahead";
  const pushCrumb = (entry: HistoryEntry, index: number) =>
    push(crumb(entry, state(index)), String(entry.id));
  if (start > 0) pushCrumb(entries[0], 0);
  overflow("earlier", entries.slice(1, start));
  entries.slice(start, end).forEach((entry, index) => pushCrumb(entry, start + index));
  overflow("later", entries.slice(end, -1));
  if (end < entries.length) pushCrumb(entries[entries.length - 1], entries.length - 1);

  return (
    <div className="nav-bar" role="navigation" aria-label="Browsing history">
      <div className="nav-steps">
        <button
          type="button"
          className="nav-step"
          aria-label="Back"
          title="Back (Alt+Left)"
          disabled={!canBack}
          onClick={back}
        >
          <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
            <path fill="currentColor" d="M14.7 5.3 8 12l6.7 6.7 1.4-1.4L10.8 12l5.3-5.3z" />
          </svg>
        </button>
        <button
          type="button"
          className="nav-step"
          aria-label="Forward"
          title="Forward (Alt+Right)"
          disabled={!canForward}
          onClick={forward}
        >
          <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
            <path fill="currentColor" d="M9.3 5.3 15.9 12l-6.6 6.7-1.4-1.4L13.2 12 7.9 6.7z" />
          </svg>
        </button>
      </div>
      <div className="crumbs" ref={rowRef}>{nodes}</div>
      <div className="crumb-measure" aria-hidden="true" inert>
        <div className="crumbs" ref={measureRef}>
          <button type="button" className="crumb more">…</button>
          <span className="crumb-sep">›</span>
          {entries.map((entry, index) => crumb(entry, state(index)))}
        </div>
      </div>
    </div>
  );
}
