import { useCallback, useReducer, useRef, useState } from "react";

import {
  canGoBack,
  canGoForward,
  captureInto,
  closeTarget,
  dismissDetail,
  currentEntry,
  detailParentId,
  endGroup,
  galleryParent,
  galleryState,
  goBack,
  goForward,
  jumpTo,
  latestIn,
  loadFor,
  payloadOf,
  pushHistory,
  replaceHistory,
  startHistory,
  type EntryPayload,
  type History,
  type HistoryEntry,
  type Section,
} from "./navigation";

type Action =
  | { type: "capture"; payload: EntryPayload }
  | { type: "dismiss"; closed: EntryPayload; outgoing: EntryPayload }
  | {
      type: "push";
      payload: EntryPayload;
      parent: number | null;
      merge: string | null;
      outgoing: EntryPayload | null;
    }
  | { type: "replace"; payload: EntryPayload }
  | { type: "endGroup" }
  | { type: "back" }
  | { type: "forward" }
  | { type: "jump"; id: number };

function reduce(history: History, action: Action): History {
  switch (action.type) {
    case "capture":
      return captureInto(history, action.payload);
    case "dismiss":
      return dismissDetail(history, action.closed, action.outgoing);
    case "push":
      return pushHistory(history, action.payload, {
        parent: action.parent,
        merge: action.merge,
        outgoing: action.outgoing ?? undefined,
      });
    case "replace":
      return replaceHistory(history, action.payload);
    case "endGroup":
      return endGroup(history);
    case "back":
      return goBack(history);
    case "forward":
      return goForward(history);
    case "jump":
      return jumpTo(history, action.id);
    default:
      return history;
  }
}

export type PushOptions = {
  /**
   * A merge key: consecutive steps sharing it stay one step, so a search
   * edited over several debounce ticks is still one step.
   */
  merge?: string | null;
  /** The step this one was opened from, for a detail that can be closed back. */
  parent?: number | null;
  /**
   * Force the destination's view to apply this step even though it is the
   * section already on screen. A view that records its own edits does not need
   * it; a caller outside the views (the shell opening a world or a photo) does.
   */
  apply?: boolean;
};

export type Navigation = {
  history: History;
  /** The current step. Always present once history has started. */
  current: HistoryEntry | undefined;
  /** The current step's payload, always up to date for rendering. */
  payload: EntryPayload;
  section: Section;
  /**
   * Bumped when the current step must be pushed into its view: a Back, a
   * Forward, a breadcrumb jump, a section switch, or a step opened from
   * outside the views. A step a view records itself does not bump it, because
   * that view is already showing the state.
   */
  applyToken: number;
  /** The current step's id, used to record which step a detail came from. */
  entryId: number;
  back: () => void;
  forward: () => void;
  jump: (id: number) => void;
  canBack: boolean;
  canForward: boolean;
  /** Record a new step. */
  navigate: (payload: EntryPayload, options?: PushOptions) => void;
  /** Change the current step in place, e.g. stepping to the next photo. */
  update: (payload: EntryPayload) => void;
  /** Finish a search-edit group so the next edit starts a new step. */
  endGroup: () => void;
  /**
   * Close a detail: return to the list step it was opened from when there is
   * one, otherwise record the closed state as a new step.
   */
  closeDetail: (closed: EntryPayload) => void;
  /**
   * Rail buttons jump to the section's latest entry, or start it if absent.
   * Choosing Pictures can also return from the viewer to its gallery.
   */
  resumeSection: (section: Section) => void;
  /**
   * The step a detail opened in `section` should return to.
   *
   * Normally the step on screen. But when that step is itself an open detail —
   * the user clicked another world or photo without closing the first — the new
   * one replaces it, so it must inherit the same parent. Otherwise closing would
   * step back through every detail in turn and the trail would collect crumbs
   * naming things that are no longer on screen.
   */
  detailParent: () => number;
  /**
   * Register how to read a section's live state, so a transition out of it can
   * record the scroll position and selection it is actually at. Returns a
   * cleanup for the effect.
   */
  registerCapture: (section: Section, capture: () => EntryPayload | null) => () => void;
  /** Read a section's live state without recording anything. */
  capture: (section: Section) => EntryPayload | null;
};

export function useNavigation(): Navigation {
  const [history, dispatch] = useReducer(reduce, undefined, () => startHistory());
  const [applyToken, setApplyToken] = useState(0);
  const captures = useRef<Partial<Record<Section, () => EntryPayload | null>>>({});
  const historyRef = useRef(history);
  historyRef.current = history;

  const entry = currentEntry(history);
  const payload: EntryPayload = entry ? payloadOf(entry) : loadFor("worlds");

  const capture = useCallback(
    (section: Section): EntryPayload | null => captures.current[section]?.() ?? null,
    [],
  );

  const registerCapture = useCallback(
    (section: Section, read: () => EntryPayload | null) => {
      captures.current[section] = read;
      return () => {
        if (captures.current[section] === read) {
          delete captures.current[section];
        }
      };
    },
    [],
  );

  // The step being left is written before the cursor moves, so Forward and a
  // breadcrumb click come back to where it actually was, not where it started.
  // A capture does not re-apply state to any view.
  const ensureCaptured = useCallback(() => {
    const live = currentEntry(historyRef.current);
    if (!live) {
      return;
    }
    const state = capture(live.section);
    if (state) {
      dispatch({ type: "capture", payload: state });
    }
  }, [capture]);

  const back = useCallback(() => {
    if (!canGoBack(historyRef.current)) {
      return;
    }
    ensureCaptured();
    dispatch({ type: "back" });
    setApplyToken((value) => value + 1);
  }, [ensureCaptured]);

  const forward = useCallback(() => {
    if (!canGoForward(historyRef.current)) {
      return;
    }
    ensureCaptured();
    dispatch({ type: "forward" });
    setApplyToken((value) => value + 1);
  }, [ensureCaptured]);

  const jump = useCallback(
    (id: number) => {
      ensureCaptured();
      dispatch({ type: "jump", id });
      setApplyToken((value) => value + 1);
    },
    [ensureCaptured],
  );

  const navigate = useCallback(
    (next: EntryPayload, options?: PushOptions) => {
      const live = currentEntry(historyRef.current);
      const outgoing = live ? capture(live.section) : null;
      // A view records its own edits and is already showing them. A step in
      // another section, or one opened from outside the views, has to be
      // applied by the view that owns it.
      if (options?.apply || (live && live.section !== next.section)) {
        setApplyToken((value) => value + 1);
      }
      dispatch({
        type: "push",
        payload: next,
        parent: options?.parent ?? null,
        merge: options?.merge ?? null,
        outgoing,
      });
    },
    [capture],
  );

  const update = useCallback((next: EntryPayload) => {
    dispatch({ type: "replace", payload: next });
  }, []);

  const detailParent = useCallback(() => detailParentId(historyRef.current), []);

  const finishGroup = useCallback(() => {
    dispatch({ type: "endGroup" });
  }, []);

  const closeDetail = useCallback(
    (closed: EntryPayload) => {
      const live = currentEntry(historyRef.current);
      if (!live || live.section !== closed.section) return;
      const outgoing = capture(live.section) ?? payloadOf(live);
      dispatch({ type: "dismiss", closed, outgoing });
      // Only the full-screen viewer needs its underlying list restored.
      if (closed.section === "pictures" && closeTarget(historyRef.current, closed)) {
        setApplyToken((value) => value + 1);
      }
    },
    [capture],
  );

  const resumeSection = useCallback(
    (section: Section) => {
      const live = historyRef.current;
      const here = currentEntry(live);
      const latest = latestIn(live, section);
      if (section === "pictures" && latest?.section === "pictures" && latest.state.openPath) {
        const parent = galleryParent(live, latest);
        if (parent) {
          jump(parent.id);
        } else {
          const current = here?.section === "pictures" ? capture("pictures") : null;
          const state = current?.section === "pictures" ? current.state : latest.state;
          navigate({ section, state: galleryState(state) }, { apply: true });
        }
        return;
      }
      if (here?.section === section) {
        return;
      }
      if (latest) {
        // A section is a place you were, not a new page: returning to it moves
        // the cursor to the step you left there. Pushing a copy would repeat
        // the same crumb every time the rail is used and grow the trail for
        // nothing, and Forward still leads back to the section just left.
        ensureCaptured();
        dispatch({ type: "jump", id: latest.id });
        setApplyToken((value) => value + 1);
        return;
      }
      const outgoing = here ? capture(here.section) : null;
      setApplyToken((value) => value + 1);
      dispatch({
        type: "push",
        payload: loadFor(section),
        parent: null,
        merge: null,
        outgoing,
      });
    },
    [capture, ensureCaptured, jump, navigate],
  );

  return {
    history,
    current: entry,
    payload,
    section: payload.section,
    applyToken,
    entryId: entry?.id ?? 0,
    back,
    forward,
    jump,
    canBack: canGoBack(history),
    canForward: canGoForward(history),
    navigate,
    update,
    endGroup: finishGroup,
    closeDetail,
    resumeSection,
    detailParent,
    registerCapture,
    capture,
  };
}
