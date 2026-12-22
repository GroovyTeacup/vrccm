import assert from 'node:assert/strict';
import test from 'node:test';
import { withBrowser } from '../browser.mjs';
import { commands, reply } from '../fixtures/ipc.mjs';
import { readWorlds } from '../observe.mjs';
import { makeRecipe } from '../registry.mjs';
import { decideReturn } from '../scenarios/world-picture.mjs';
import { createSteps, match } from '../steps.mjs';

const admitted = new Set([...commands, 'worlds_vrchat_search', 'world_preview', 'world_set_favorite', 'visits_recent']);
const button = (page, name) => page.getByRole('button', { name, exact: true });

function worlds(respond, run) {
  return withBrowser(process.cwd(), runtime => runtime.withPage(makeRecipe('worlds.drawer'), async session => {
    await session.page.locator('.card-open').filter({ hasText: 'W001' }).waitFor();
    await run(session);
  }, { admitted, respond }));
}

// Hold one already-validated fixture reply at the webview boundary. A deliberate
// rejection here is an application error, not a fixture contract violation.
async function hold(page, command, start) {
  await page.evaluate(expected => {
    const ipc = window.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    delete window.releaseReply;
    ipc.invoke = async (cmd, ...args) => {
      if (cmd !== expected) return invoke(cmd, ...args);
      ipc.invoke = invoke;
      const value = await invoke(cmd, ...args);
      await new Promise((resolve, reject) => {
        window.releaseReply = error => error ? reject(new Error(error)) : resolve();
      });
      return value;
    };
  }, command);
  await start();
  await page.waitForFunction(() => !!window.releaseReply);
  return error => page.evaluate(async message => {
    window.releaseReply(message);
    // Let the promise continuations and React's commit run before checking absence.
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  }, error);
}

function remote(run) {
  const searches = [];
  function respond(data, cmd, args) {
    if (cmd === 'auth_account') return { userId: data.worlds[0].authorId, displayName: 'Fixture' };
    if (cmd === 'worlds_search') return data.worlds.slice(0, 1);
    if (cmd === 'visits_recent') return [];
    if (cmd === 'world_preview') return reply(data, 'world_get', args);
    if (cmd !== 'worlds_vrchat_search') return reply(data, cmd, args);
    searches.push(args);
    const { query, offset } = args;
    const world = data.worlds[offset ? 4 : { Blue: 1, Amber: 2, Cedar: 3 }[query]];
    const hit = { ...world, name: `${query} ${world.name}`, favorites: 0, thumbnailUrl: '', authorTags: [], inLibrary: false };
    return { hits: [hit], offset, hasMore: query === 'Blue' && offset === 0 };
  }
  return worlds(respond, async ({ page }) => {
    await button(page, 'VRChat').click();
    const input = page.getByLabel('Search VRChat by world name');
    const search = async term => {
      await input.fill(term);
      await input.press('Enter');
    };
    const titles = page.locator('.remote-row .row-title');
    await search('Blue');
    await button(page, 'More').waitFor();
    assert.deepEqual(await titles.allTextContents(), ['Blue W002']);
    await run({ page, input, search, searches, titles });
  });
}

test('Back to a cached remote page ignores a later reply for the abandoned search', () => remote(async ({ page, input, search, searches, titles }) => {
  const finish = await hold(page, 'worlds_vrchat_search', () => search('Amber'));
  await button(page, 'Back').click();
  await button(page, 'More').waitFor();
  assert.equal(await input.inputValue(), 'Blue');
  assert.deepEqual(await titles.allTextContents(), ['Blue W002']);
  assert.deepEqual(searches.map(s => s.query), ['Blue', 'Amber']);
  await finish();
  assert.deepEqual(await titles.allTextContents(), ['Blue W002']);
  assert.ok(await button(page, 'More').isEnabled());
}));

test('clearing a search keeps a late reply out of the next pending query', () => remote(async ({ page, search, titles }) => {
  const finish = await hold(page, 'worlds_vrchat_search', () => search('Amber'));
  await search('');
  await page.getByText('Type a world name to search VRChat.').waitFor();
  await finish();
  const complete = await hold(page, 'worlds_vrchat_search', () => search('Cedar'));
  const pending = await titles.allTextContents();
  await complete();
  await titles.filter({ hasText: 'Cedar W004' }).waitFor();
  assert.deepEqual(pending, []);
}));

test('More after Back resumes at the consumed page boundary, not the number of visible hits', () => remote(async ({ page, search, searches, titles }) => {
  await search('');
  await page.getByText('Type a world name to search VRChat.').waitFor();
  await button(page, 'Back').click();
  await button(page, 'More').click();
  await titles.filter({ hasText: 'Blue W005' }).waitFor();
  assert.deepEqual(searches, [{ query: 'Blue', offset: 0 }, { query: 'Blue', offset: 20 }]);
  assert.deepEqual(await titles.allTextContents(), ['Blue W002', 'Blue W005']);
}));

test('an empty parsed page still offers More when the API has another raw page', () => worlds((data, cmd, args) => {
  if (cmd === 'auth_account') return { userId: data.worlds[0].authorId, displayName: 'Fixture' };
  if (cmd === 'worlds_vrchat_search') {
    const hit = { ...data.worlds[1], authorTags: [], inLibrary: true, thumbnailUrl: '' };
    return { hits: args.offset === 20 ? [hit] : [], offset: args.offset, hasMore: args.offset === 0 };
  }
  return reply(data, cmd, args);
}, async ({ page }) => {
  await button(page, 'VRChat').click();
  const input = page.getByLabel('Search VRChat by world name');
  await input.fill('Blue');
  await input.press('Enter');
  await button(page, 'More').click({ timeout: 2500 });
  await page.locator('.remote-row .row-title').filter({ hasText: 'W002' }).waitFor();
}));

for (const destination of ['Pictures', 'Visited']) {
  test(`a late remote preview cannot open after switching to ${destination}`, () => remote(async ({ page, titles }) => {
    const finish = await hold(page, 'world_preview', () => titles.click());
    const target = destination === 'Pictures' ? button(page, destination)
      : button(page.getByRole('group', { name: 'Search source' }), destination);
    await target.click();
    if (destination === 'Pictures') await page.locator('.view:not([hidden]) .picture-grid').waitFor();
    else await page.getByText('No visits recorded yet.').waitFor();
    await finish();
    assert.equal(await target.getAttribute('aria-pressed'), 'true');
    assert.equal(await page.locator('.drawer').count(), 0);
  }));
}

function filtered(data, cmd, args) {
  if (cmd === 'tags_summary') return [];
  if (cmd !== 'worlds_search') return reply(data, cmd, args);
  const rows = data.worlds.map((world, i) => ({ ...world, favorited: i >= 24, visitCount: i >= 96 ? 1 : 0 }));
  return rows.filter(w => (!args.query.neverVisited || !w.visitCount) && (!args.query.favoritedOnly || w.favorited));
}

test('a failed filter change does not let Ctrl+A target the previous library rows', () => worlds(filtered, async ({ page }) => {
  const filter = button(page, 'Favorited');
  const fail = await hold(page, 'worlds_search', () => filter.click());
  await fail('Filter unavailable');
  await page.getByText('Filter unavailable').waitFor();
  assert.doesNotMatch(await page.locator('.view:not([hidden]) .library .list-meta').innerText(), /\d+ worlds?/);
  assert.equal(await filter.getAttribute('aria-pressed'), 'true');
  await filter.press('Control+a');
  const bulk = page.getByRole('region', { name: 'Bulk actions' });
  assert.deepEqual(await bulk.locator('.selection-count').allTextContents(), []);
  assert.equal(await page.locator('.card-open').filter({ hasText: 'W001' }).count(), 0);
  await button(page, 'Retry').click();
  await page.locator('.card-open').filter({ hasText: 'W025' }).waitFor();
  assert.equal(await page.getByText('Filter unavailable').count(), 0);
}));

test('Back and Forward restore each filtered gallery’s own clipped row and offset', () => worlds(filtered, async session => {
  const { page } = session;
  const { step } = createSteps(session);
  async function position(name, count, scrollTop) {
    await button(page, name).click();
    await page.locator('.list-meta').getByText(`${count} worlds`, { exact: true }).waitFor();
    await page.locator('.view:not([hidden]) .library .list').evaluate((list, y) => { list.scrollTop = y; }, scrollTop);
    return step({ name, read: readWorlds, expected: { count, scrollTop },
      decide: s => match(s.count === count && s.scrollTop === scrollTop && s.topId && s.decoded) });
  }
  // Overlapping rows have different indices, so applying an anchor before the
  // destination rows arrive cannot accidentally work by index fallback.
  const first = await position('Unvisited', 96, 2100);
  const second = await position('Favorited', 72, 900);
  for (const [name, before] of [['Back', first], ['Forward', second]]) {
    await step({ name, action: () => button(page, name).click(), read: readWorlds,
      expected: { topId: before.topId, offset: before.offset }, decide: (s, info) => decideReturn(before, s, info) });
  }
}));

test('a delayed favorite updates the row without reopening a closed drawer', () => worlds((data, cmd, args) => {
  if (cmd !== 'world_set_favorite') return reply(data, cmd, args);
  return { ...reply(data, 'world_get', { id: args.id }), favorited: args.favorited };
}, async ({ page }) => {
  await button(page, 'List').click();
  const row = page.locator('.row').filter({ hasText: 'W001' });
  await row.locator('.row-title').click();
  const drawer = page.locator('.drawer');
  const finish = await hold(page, 'world_set_favorite', () => button(drawer, 'Favorite').click());
  await page.keyboard.press('Escape');
  await drawer.waitFor({ state: 'detached' });
  await finish();
  await row.locator('.fav[aria-pressed="true"]').waitFor();
  assert.equal(await drawer.count(), 0);
}));
