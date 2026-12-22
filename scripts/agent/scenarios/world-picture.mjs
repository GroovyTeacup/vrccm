import { isDeepStrictEqual as equal } from 'node:util';
import { BACK, CLOSE } from '../registry.mjs';
import { checkpointReply, worldAlias } from './evidence.mjs';
import { createSteps, match } from '../steps.mjs';
import { readWorlds, compareReturn, galleryReady, heroReady } from '../observe.mjs';

const active = '.view:not([hidden])';
const card = `${active} [data-world-id="wrld_00000000-0000-4000-8000-000000000042"] .card-open`;
const strip = `${active} .drawer [data-picture-path="photos/P042.png"]`;

// An unchanged but wrong row isn't terminal until WorldResults' restore budget expires.
export const RESTORE_MS = 1500;
export function decideReturn(before, s, { readyMs, pending }) {
  if (pending.length || !s.settled || !s.decoded || !s.topId || s.section !== 'worlds' ||
      s.width !== before.width || s.height !== before.height || s.count !== before.count ||
      s.filter !== before.filter || s.sort !== before.sort || s.inverted !== before.inverted ||
      !(s.extent >= before.scrollTop - 1) || s.drawer !== before.drawer) return match(false);
  if (!compareReturn(before, s).length) return match(true);
  return readyMs >= RESTORE_MS ? { state: 'fail', reason: 'restoration mismatch' } : match(false);
}

async function positionCard(page) {
  const list = page.locator(`${active} .library .list`);
  const delta = await list.evaluate(node => {
    const [first, second] = node.querySelectorAll('.gallery-row');
    const a = first.getBoundingClientRect();
    const pitch = second.getBoundingClientRect().top - a.top;
    const target = a.top - node.getBoundingClientRect().top - node.clientTop + Math.floor(41 / first.childElementCount) * pitch;
    return Math.round(target - Math.min((node.clientHeight - a.height) / 2, pitch / 2));
  });
  await list.hover();
  await page.mouse.wheel(0, delta);
  await page.locator(card).click();
  await page.locator(strip).scrollIntoViewIfNeeded();
}

export const rustCommands = ['worlds_search', 'world_pictures', 'pictures_search', 'pictures_months', 'pictures_get'];

const pictureAlias = path => typeof path === 'string' ? /^photos\/(P(?:042|043|099))\.png$/.exec(path)?.[1] ?? 'unknown' : 'unknown';
const finite = value => Number.isFinite(value) ? value : null;

export function observeReply(event, args, value) {
  const { cmd } = event;
  if (!rustCommands.includes(cmd)) return;
  event.reply = { invalid: true };
  const summaries = rows => ({ pictures: rows.slice(0, 4).map(row => {
    const picture = pictureAlias(row?.path);
    return { picture, world: worldAlias(row?.worldId), width: finite(row?.width), height: finite(row?.height),
      tile: picture !== 'unknown' && row?.thumb === `tiles/${picture}.png` };
  }) });
  if (cmd === 'worlds_search' && Array.isArray(value)) event.reply = { count: value.length, first: worldAlias(value[0]?.id) };
  if (cmd === 'world_pictures' && Array.isArray(value?.pictures)) event.reply = { total: finite(value.total), ...summaries(value.pictures) };
  if (cmd === 'pictures_search' || cmd === 'pictures_months') {
    const q = cmd === 'pictures_search' ? args?.query : args;
    event.scope = q?.worldId === '' ? 'all' : worldAlias(q?.worldId);
    const defaultFilters = q?.query === '' && q.includeWithoutMetadata === false && q.includeStickers === false && q.favoritedOnly === false;
    event.defaultQuery = defaultFilters && (cmd === 'pictures_months' || q.sort === 'taken' && Array.isArray(q.months) && q.months.length === 0);
    if (Array.isArray(value)) event.reply = cmd === 'pictures_search' ? { count: value.length, ...summaries(value) } :
      { count: value.length, november: finite(value.find(row => row?.month === '2026-11')?.count) };
  }
  if (cmd === 'pictures_get' && value && typeof value === 'object' && !Array.isArray(value)) event.reply = { picture: pictureAlias(value.path),
    world: worldAlias(value.worldId), width: finite(value.width), height: finite(value.height), thumb: Object.hasOwn(value, 'thumb') };
}

export function rustEvidence(trace) {
  const two = { pictures: [{ picture: 'P042', world: 'W042', width: 960, height: 540, tile: true },
    { picture: 'P043', world: 'W042', width: 540, height: 960, tile: true }] };
  const checks = [
    ['gallery', null, 'worlds_search', () => true, { count: 128, first: 'W001' }],
    ['gallery', null, 'pictures_search', e => e.scope === 'all' && e.defaultQuery, { count: 3, members: ['P099', 'P042', 'P043'] }],
    ['drawer', 'gallery', 'world_pictures', e => e.world === 'W042', { total: 2, ...two }],
    ['hero', 'drawer', 'pictures_search', e => e.scope === 'W042' && e.defaultQuery, { count: 2, ...two }],
    ['hero', 'drawer', 'pictures_months', e => e.scope === 'W042' && e.defaultQuery, { count: 1, november: 2 }],
    ['hero', 'drawer', 'pictures_get', e => e.picture === 'P042', { picture: 'P042', world: 'W042', width: 960, height: 540, thumb: false }],
  ];
  let assertions = 0, failure;
  const missing = [];
  for (const [step, previous, command, scope, expected] of checks) {
    const reply = checkpointReply(trace, step, previous, command, scope);
    if (!reply?.reply) { missing.push({ step, command }); continue; }
    assertions++;
    // The unfiltered read only establishes the distractor is available. The
    // scoped strip and search verify associations and full observed summaries.
    const value = reply.reply;
    const actual = step === 'gallery' && command === 'pictures_search' && Array.isArray(value.pictures)
      ? { count: value.count, members: value.pictures.map(row => row.picture) } : value;
    if (!equal(actual, expected)) failure ??= { status: 'fail', step, command, expected, actual };
  }
  // Keep the first demonstrated mismatch, but incomplete coverage takes exit precedence.
  const proof = failure ?? (missing.length ? { status: 'blocked', ...missing[0], actual: 'Incomplete picture replies for checkpoint' }
    : { status: 'pass' });
  if (missing.length) proof.missingEvidence = `Missing replies: ${missing.map(m => `${m.step}/${m.command}`).join(', ')}`;
  return { ...proof, assertions };
}

export async function runJourney(session, id, checkpoint) {
  if (![BACK, CLOSE].includes(id)) throw new Error('Unknown journey');
  const { page } = session;
  const { step, finish } = createSteps(session, checkpoint);
  const completed = cmd => session.ledger.events.findLast(e => e.cmd === cmd && e.ms !== undefined);
  await step({ name: 'gallery', read: readWorlds, expected: { section: 'worlds', topId: 'W001', count: 128 },
    decide: s => match(s.section === 'worlds' && s.topId === 'W001' && s.count === 128 && s.decoded && s.filter === '' &&
      s.sort === 'added' && !s.inverted && completed('worlds_search')?.count === 128) });
  const before = await step({ name: 'drawer', action: () => positionCard(page), read: readWorlds,
    expected: { selected: 'W042', strip: ['P042', 'P043'], stripLoaded: true, clipped: true },
    decide: s => match(s.selected === 'W042' && s.drawer === 'W042' && s.stripCount === 2 && s.stripLoaded &&
      s.strip.join() === 'P042,P043' && s.decoded && s.scrollTop > 0 && s.topId && s.topId !== 'W001' &&
      s.offset <= -8 && s.remaining >= 8 && completed('world_pictures')?.world === 'W042') });
  await step({ name: 'hero', action: () => page.locator(strip).click(), read: readWorlds,
    expected: { original: 'P042', width: 960, height: 540, decoded: true, closeTarget: true, members: ['P042', 'P043'] },
    decide(s) {
      const detail = completed('pictures_get'), rows = completed('pictures_search');
      if (s.viewer && detail && s.fallback) return { state: 'fail', reason: 'original decode failed' };
      if (s.decoded && s.original !== 'P042' && detail?.picture === s.original) return { state: 'fail', reason: 'wrong original' };
      return match(heroReady(s) && rows?.world === 'W042' && rows.count === 2 && detail?.picture === 'P042');
    } });
  if (id === BACK) {
    await step({ name: 'return', action: () => page.keyboard.press('Alt+ArrowLeft'), read: readWorlds,
      expected: { section: 'worlds', topId: before.topId, offset: before.offset, tolerance: 2, drawer: 'W042',
        selected: 'W042', strip: before.strip, stripLoaded: true, filter: before.filter },
      decide: (s, info) => decideReturn(before, s, info) });
  } else {
    await step({ name: 'close', action: () => page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click(),
      read: readWorlds, expected: { section: 'pictures', viewer: false, world: 'W042', pictures: ['P042', 'P043'] },
      decide: s => match(galleryReady(s)) });
  }
  return finish(id);
}
