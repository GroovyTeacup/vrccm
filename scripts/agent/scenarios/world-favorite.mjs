import { createSteps, match } from '../steps.mjs';
import { readFavorite } from '../observe.mjs';
import { checkpointReply, worldAlias } from './evidence.mjs';

const id = 'wrld_00000000-0000-4000-8000-000000000002';


export const rustCommands = ['worlds_search', 'world_set_favorite'];
export const expectedFavorites = ['W002'];

export function observeReply(event, args, value) {
  if (event.cmd === 'world_set_favorite') event.favorite = args?.favorited === true && value?.favorited === true && value.id === id;
  if (event.cmd === 'worlds_search' && Array.isArray(value)) {
    event.favoritesOnly = args?.query?.favoritedOnly === true;
    if (event.favoritesOnly) event.members = value.slice(0, 2).map(row => worldAlias(row?.id));
  }
}

export function rustEvidence(trace) {
  const write = checkpointReply(trace, 'favorite', 'drawer', 'world_set_favorite');
  const query = checkpointReply(trace, 'filtered', 'return', 'worlds_search');
  if (write?.favorite === false) return { status: 'fail', assertions: 1, step: 'favorite',
    command: 'world_set_favorite', expected: true, actual: false };
  if (query?.favoritesOnly && (query.count !== 1 || query.members?.join() !== 'W002')) {
    return { status: 'fail', assertions: write?.favorite === true ? 2 : 1, step: 'filtered', command: 'worlds_search',
      expected: expectedFavorites, actual: { members: query.members, count: query.count } };
  }
  if (write?.favorite !== true || !query?.favoritesOnly) return { status: 'blocked', assertions: 0,
    actual: 'Incomplete Rust replies for favorite checkpoints' };
  return { status: 'pass', assertions: 2 };
}

export async function runJourney(session, caseId, checkpoint) {
  const { page } = session;
  const active = page.locator('.view:not([hidden])');
  const drawer = active.locator('.drawer');
  const card = active.locator(`[data-world-id="${id}"] .card-open`);
  const button = name => drawer.getByRole('button', { name, exact: true });
  const filter = active.getByRole('button', { name: 'Favorited', exact: true });
  const { step, finish } = createSteps(session, checkpoint);
  const latest = (info, cmd) => info.events.findLast(e => e.cmd === cmd && e.seq > info.since && e.ms !== undefined);
  await step({ name: 'gallery', read: readFavorite, expected: { count: 128, filter: false },
    decide: (s, info) => match(s.section === 'worlds' && s.count === 128 && !s.filter && latest(info, 'worlds_search')?.count === 128) });
  await step({ name: 'drawer', action: () => card.click(), read: readFavorite, expected: { drawer: 'W002', pressed: false },
    decide: s => match(s.drawer === 'W002' && s.pressed === false) });
  await step({ name: 'favorite', action: () => button('Favorite').click(), read: readFavorite, expected: { drawer: 'W002', pressed: true },
    decide: (s, info) => match(s.drawer === 'W002' && s.pressed === true && latest(info, 'world_set_favorite')?.favorite === true) });
  await step({ name: 'return', action: () => page.keyboard.press('Escape'), read: readFavorite, expected: { drawer: null },
    decide: s => match(s.section === 'worlds' && s.drawer === null) });
  await step({ name: 'filtered', action: () => filter.click(), read: readFavorite, expected: { filter: true, cards: expectedFavorites },
    decide: (s, info) => {
      const query = latest(info, 'worlds_search');
      return match(s.section === 'worlds' && s.filter && s.count === 1 && s.cards.join() === 'W002' &&
        query?.favoritesOnly === true && query.count === 1 && query.members?.join() === 'W002');
    } });
  return finish(caseId);
}
