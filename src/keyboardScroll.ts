function scrollable(node: HTMLElement): boolean {
  const { overflowY } = getComputedStyle(node);
  if (overflowY !== "auto" && overflowY !== "scroll") {
    return false;
  }
  return node.scrollHeight > node.clientHeight + 2;
}

function skipScrollable(node: HTMLElement): boolean {
  return node.classList.contains("menu-panel") || node.classList.contains("tag-suggest-list");
}

export function findScrollTarget(
  origin: EventTarget | null,
  fallback: HTMLElement | null,
): HTMLElement | null {
  let node = origin instanceof Element ? origin : null;
  while (node) {
    if (node instanceof HTMLElement) {
      if (skipScrollable(node)) {
        node = node.parentElement;
        continue;
      }
      if (scrollable(node)) {
        return node;
      }
    }
    if (fallback && node === fallback) {
      break;
    }
    node = node.parentElement;
  }
  if (fallback && scrollable(fallback)) {
    return fallback;
  }
  return null;
}

export function scrollPage(element: HTMLElement, direction: 1 | -1) {
  const step = Math.max(120, Math.round(element.clientHeight * 0.9));
  element.scrollBy({ top: direction * step, behavior: "auto" });
}

export function isBlockedScroll(event: KeyboardEvent): boolean {
  if (event.altKey || event.ctrlKey || event.metaKey) {
    return true;
  }
  const target = event.target;
  if (target instanceof HTMLElement && target.closest("input, textarea, select")) {
    return true;
  }
  if (document.querySelector(".menu-panel")) {
    return true;
  }
  return false;
}

/** Returns true when Page Up/Down was handled. */
export function pageScrollKey(event: KeyboardEvent, fallback: HTMLElement | null): boolean {
  if (event.key !== "PageDown" && event.key !== "PageUp") {
    return false;
  }
  if (isBlockedScroll(event)) {
    return false;
  }
  const direction = event.key === "PageDown" ? 1 : -1;
  const target = findScrollTarget(event.target, fallback);
  if (!target) {
    return false;
  }
  event.preventDefault();
  scrollPage(target, direction);
  return true;
}