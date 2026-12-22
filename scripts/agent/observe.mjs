// Run inside the page. Only return bounded fixture facts, never arbitrary text or URLs.
function snapshot(mode) {
  const views = document.querySelectorAll('.view:not([hidden])');
  const view = views[0];
  const rail = document.querySelectorAll('nav[aria-label="Sections"] [aria-pressed="true"]');
  if (views.length !== 1 || rail.length !== 1 || !view.clientWidth) return { section: null };
  const name = rail[0].getAttribute('aria-label');
  const section = name === 'Worlds' ? 'worlds' : name === 'Pictures' ? 'pictures' : null;
  const one = selector => view.querySelector(selector);
  const all = selector => [...view.querySelectorAll(selector)];
  const world = id => /^wrld_00000000-0000-4000-8000-000000000\d{3}$/.test(id) ? `W${id.slice(-3)}` : null;
  const picture = node => /^photos\/(P\d{3})\.png$/.exec(node.dataset.picturePath)?.[1] ?? null;
  const loaded = img => Boolean(img?.complete && img.naturalWidth && img.naturalHeight);
  const visible = el => el?.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  function usable(el) {
    if (!visible(el)) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight &&
      el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  }
  const settled = document.fonts.status === 'loaded' && !one('.banner') && !view.getAnimations({ subtree: true })
    .some(a => a.playState === 'running' && Number.isFinite(a.effect?.getComputedTiming().endTime));
  const count = parseInt(one('.list-meta > span')?.textContent, 10) || 0;
  if (section === 'pictures') {
    const hero = one('[role="dialog"] img.picture-hero');
    const original = hero?.currentSrc && new URL(hero.currentSrc);
    // All three fixture records fit here. Count stale placeholders even when
    // the viewer overlays the grid, independently of image decode/actionability.
    const members = all('.picture-grid [data-picture-path]');
    const paths = members.filter(el => usable(el) && loaded(el.querySelector('img')));
    return { section, settled, count, worldFilter: !!one('[aria-label="Remove world filter W042"]'),
      members: members.map(picture), pictures: paths.map(picture), viewer: !!one('.picture-stage[role="dialog"]')?.clientHeight,
      original: original?.origin === location.origin ? /^\/__fixture\/photos\/(P\d{3})\.png$/.exec(original.pathname)?.[1] ?? null : null,
      width: hero?.naturalWidth ?? 0, height: hero?.naturalHeight ?? 0, decoded: loaded(hero) && usable(hero),
      fallback: !!one('.picture-fallback'), closeTarget: usable(one('[role="dialog"] [aria-label="Close"]')) };
  }
  const list = one('.library .list');
  if (section !== 'worlds' || !list) return { section: null };
  const box = list.getBoundingClientRect();
  const top = box.top + list.clientTop, left = box.left + list.clientLeft;
  const drawer = one('.drawer:not(.pinned):not(.closing)');
  const right = Math.min(left + list.clientWidth, drawer?.getBoundingClientRect().left ?? innerWidth);
  const cards = [...list.querySelectorAll('.gallery-row [data-world-id]')].map(node => ({ node, rect: node.getBoundingClientRect() }))
    .filter(({ node, rect }) => visible(node) && rect.width > 0 && rect.height > 0 && rect.bottom > top && rect.top < top + list.clientHeight &&
      rect.right > left && rect.left < right)
    .sort((a, b) => a.rect.top - b.rect.top || a.rect.left - b.rect.left);
  if (mode === 'favorite') {
    const heading = drawer?.querySelector('h2')?.textContent?.trim();
    const button = [...(drawer?.querySelectorAll('button[aria-pressed]') ?? [])]
      .find(el => /^(Favorite|Favorited)$/.test(el.textContent.trim()));
    const filter = [...view.querySelectorAll('button.chip')].find(el => el.textContent.trim() === 'Favorited');
    return { section, settled, count, cards: cards.slice(0, 12).map(({ node }) => world(node.dataset.worldId)),
      drawer: drawer ? (/^W\d{3}$/.test(heading) ? heading : 'unknown') : null,
      pressed: button ? button.getAttribute('aria-pressed') === 'true' : null,
      filter: filter?.getAttribute('aria-pressed') === 'true' };
  }
  if (mode === 'tags') {
    const rows = all('[aria-label="Filters"] .tag-row').filter(visible);
    const row = name => rows.find(el => el.querySelector('.tag-label')?.textContent.trim() === name);
    const pressed = name => row(name)?.getAttribute('aria-pressed') === 'true';
    const names = ['Film', 'Quiet'];
    return { section, settled, count, all: pressed('All'), selected: names.filter(pressed),
      counts: names.map(name => Number(row(name)?.querySelector('.tag-count')?.textContent) || 0),
      cards: cards.slice(0, 12).map(({ node }) => world(node.dataset.worldId)),
      pills: all('.active-tags .tag-pill').filter(visible).slice(0, 12)
        .map(el => names.find(tag => el.getAttribute('aria-label') === `Remove ${tag}`) ?? 'unknown') };
  }
  const first = cards[0];
  function tile(node, alias) {
    const img = node.querySelector('img');
    if (!loaded(img) || !visible(img) || !img.clientWidth || !img.clientHeight) return false;
    const url = new URL(img.currentSrc);
    return url.origin === location.origin && url.pathname === `/__fixture/tiles/${alias}.png`;
  }
  function selectedCard() {
    const selected = cards.filter(({ node }) => node.matches('.card.selected'));
    if (selected.length !== 1) return null;
    const { node, rect } = selected[0];
    const alias = world(node.dataset.worldId);
    const open = node.querySelector('button.card-open');
    const name = open?.querySelector('.card-name');
    if (!alias || !visible(name) || name.textContent.trim() !== alias || !tile(open, alias)) return null;
    // The unpinned drawer covers the card's center at both supported sizes.
    const x = (Math.max(rect.left, left) + Math.min(rect.right, right)) / 2;
    const y = (Math.max(rect.top, top) + Math.min(rect.bottom, top + list.clientHeight)) / 2;
    return open.contains(document.elementFromPoint(x, y)) ? alias : null;
  }
  const strip = [...(drawer?.querySelectorAll('.world-shot-strip .world-shot') ?? [])];
  const sort = one('[aria-label="Sort"]')?.value;
  const chips = all('.rail-chip-row .chip:is([aria-pressed="true"], .not)');
  const library = one('input.search')?.value === '' && !one('.active-tags .tag-pill') &&
    one('[aria-label="Search source"] [aria-pressed="true"]')?.textContent.trim() === 'Library';
  let filter = 'nondefault';
  if (library && !chips.length && !one('.clear-filters')) filter = '';
  if (library && chips.length === 1 && visible(chips[0]) && chips[0].getAttribute('aria-pressed') === 'true' &&
      chips[0].textContent.trim() === 'Unvisited' && one('.clear-filters')) filter = 'unvisited';
  return { section, settled, count, width: list.clientWidth, height: list.clientHeight, scrollTop: list.scrollTop,
    extent: list.scrollHeight - list.clientHeight,
    topId: world(first?.node.dataset.worldId), offset: first ? first.rect.top - top : null,
    remaining: first ? first.rect.bottom - top : null, decoded: loaded(first?.node.querySelector('img')),
    selected: selectedCard(),
    drawer: visible(drawer) && drawer.querySelector('h2')?.textContent === 'W042' ? 'W042' : null,
    filter,
    sort: sort === 'added' ? sort : null, inverted: one('[aria-label="Sort direction"]')?.getAttribute('aria-pressed') !== 'false',
    strip: strip.map(picture), stripCount: Number(drawer?.querySelector('.world-pictures-link .muted')?.textContent.replace(/\D/g, '')) || 0,
    stripLoaded: strip.length === 2 && strip.every(node => node.matches('button:enabled') &&
      node.getAttribute('aria-disabled') !== 'true' && usable(node) && tile(node, picture(node))),
  };
}

export const readWorlds = page => page.evaluate(snapshot);
export const readTags = page => page.evaluate(snapshot, 'tags');
export const readFavorite = page => page.evaluate(snapshot, 'favorite');

export function compareReturn(before, after) {
  const fields = ['section', 'selected', 'drawer', 'stripCount', 'stripLoaded', 'filter', 'sort', 'inverted', 'width', 'height', 'topId'];
  const errors = fields.filter(field => before[field] !== after[field]);
  if (before.strip?.join() !== after.strip?.join()) errors.push('strip');
  if (!Number.isFinite(after.offset) || Math.abs(before.offset - after.offset) > 2) errors.push('offset');
  return errors;
}

function scopedGallery(s) {
  return s.section === 'pictures' && s.worldFilter && s.count === 2 && s.members?.join() === 'P042,P043';
}

export function heroReady(s) {
  return scopedGallery(s) && s.viewer && s.closeTarget && s.original === 'P042' &&
    s.width === 960 && s.height === 540 && s.decoded && !s.fallback;
}

export function galleryReady(s) {
  return scopedGallery(s) && !s.viewer && s.pictures.join() === 'P042,P043';
}
