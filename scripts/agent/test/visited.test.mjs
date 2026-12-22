import assert from 'node:assert/strict';
import test from 'node:test';
import { withBrowser } from '../browser.mjs';
import { commands, reply } from '../fixtures/ipc.mjs';
import { makeRecipe } from '../registry.mjs';

const admitted = new Set([...commands, 'visits_recent', 'world_preview', 'world_thumbnail',
  'world_add', 'world_refresh', 'world_delete', 'plugin:opener|open_url']);

function scenario(run) {
  const state = { saved: false, name: 'W001', previews: 0, thumbnails: 0, launches: [] };
  async function respond(data, cmd, args) {
    const first = { ...data.worlds[0], name: state.name };
    switch (cmd) {
      case 'visits_recent':
        assert.deepEqual(args, { all: true });
        await state.delayVisits;
        return [first, data.worlds[1]].map((world, index) => ({
          worldId: world.id, worldName: world.name, count: index ? 5 : 3,
          lastAt: index ? '2026-11-01T08:00:00' : '2026-11-02T08:00:00',
          totalMs: index ? 3000 : 0, photoCount: index ? 1 : 4,
          inLibrary: index === 1 || state.saved, thumbnailImageUrl: null,
          thumbnailPath: index === 1 || state.saved ? world.thumbnailPath : null,
        }));
      case 'worlds_search':
        return state.saved ? [first, data.worlds[1]] : [data.worlds[1]];
      case 'world_get':
        if (args.id === first.id && !state.saved) throw new Error('Not in library');
        return reply(data, cmd, args);
      case 'world_preview':
        state.previews++;
        return first;
      case 'world_thumbnail':
        return ++state.thumbnails === 1 ? null : first.thumbnailPath;
      case 'world_add':
        assert.equal(args.input, first.id);
        state.saved = true;
        return { world: first, ok: true, message: '', code: '' };
      case 'world_refresh':
        state.name = 'Renamed';
        return { world: { ...first, name: state.name }, ok: true, message: '', code: '' };
      case 'world_delete':
        await state.delayDelete;
        state.saved = false;
        return null;
      case 'plugin:opener|open_url':
        state.launches.push(args.url);
        return null;
      default:
        return reply(data, cmd, args);
    }
  }
  return withBrowser(process.cwd(), runtime => runtime.withPage(makeRecipe('worlds.drawer'), async ({ page }) => {
    const button = name => (['Visited', 'Library'].includes(name) ? page.getByRole('group', { name: 'Search source' }) : page)
      .getByRole('button', { name, exact: true });
    const cards = page.locator('.visited-world');
    await button('Visited').click();
    await cards.nth(1).waitFor();
    await run({ page, button, cards, state });
  }, { admitted, respond }));
}

test('Visited sorts independently of Library and restores direction with Back', () => scenario(async ({ page, cards, button }) => {
  await page.setViewportSize({ width: 960, height: 640 });
  const sort = page.getByRole('combobox', { name: 'Sort', exact: true });
  const direction = button('Sort direction');
  const first = name => cards.first().getByText(name, { exact: true }).waitFor();
  assert.deepEqual(await sort.locator('option').allTextContents(), [
    'Recently visited', 'Most visited by me', 'Time spent by me', 'Photos taken', 'Name',
  ]);
  await first('W001');
  await direction.click();
  await first('W002');
  await sort.selectOption('myvisits');
  await first('W002');
  assert.ok(await direction.evaluate(node => node.getBoundingClientRect().right <= window.innerWidth));
  await direction.click();
  await first('W001');
  await sort.selectOption('timespent');
  await first('W002');
  await direction.click();
  await first('W002'); // Untimed stays last in both directions.
  await sort.selectOption('photos');
  await first('W001');
  await direction.click();
  await first('W002');
  await button('List').click();
  await sort.selectOption('name');
  await first('W001');
  await button('Back').click();
  await first('W002');
  assert.equal(await sort.inputValue(), 'photos');
  assert.equal(await direction.getAttribute('title'), 'Ascending');
  await button('Library').click();
  assert.equal(await sort.inputValue(), 'added');
  await button('Visited').click();
  assert.equal(await sort.inputValue(), 'photos');
  await first('W002');
}));

test('Visited retries a missing thumbnail and restores a filtered list with Back', () => scenario(async ({ page, button, cards, state }) => {
  await page.locator('.visited-world img').waitFor();
  await page.getByLabel('Search visited worlds').fill('w002');
  await page.getByText('1 world', { exact: true }).waitFor();
  await button('Library').click();
  await page.getByLabel('Search worlds', { exact: true }).waitFor();
  await button('Back').click();
  await page.getByText('1 world', { exact: true }).waitFor();
  assert.equal(await page.getByLabel('Search visited worlds').inputValue(), 'w002');
  assert.match(await cards.first().innerText(), /W002/);
  await page.getByLabel('Search visited worlds').fill('');
  await cards.nth(1).waitFor();
  await cards.first().locator('img').waitFor();
  assert.equal(state.thumbnails, 2);
}));

test('sidebar Add and drawer Refresh update Visited membership and searchable name', () => scenario(async ({ page, cards }) => {
  const first = cards.first();
  await page.getByRole('textbox', { name: 'World id or link' }).fill(await first.getAttribute('data-world-id'));
  await page.locator('.add-form button').click();
  await first.locator('.visit-add').waitFor({ state: 'hidden' });
  await page.locator('.drawer').getByText('Refresh', { exact: true }).click();
  await first.getByText('Renamed').waitFor();
  await page.keyboard.press('Escape');
  await page.getByLabel('Search visited worlds').fill('renamed');
  await page.getByText('1 world', { exact: true }).waitFor();
  assert.match(await first.innerText(), /Renamed/);
}));

test('a Library deletion completing in Visited invalidates membership and the old preview', () => scenario(async ({ page, cards, button, state }) => {
  const first = cards.first();
  await first.locator('.card-open').click();
  await page.locator('.drawer').getByText('Add', { exact: true }).click();
  await page.locator('.drawer').getByText('Favorite', { exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await button('Library').click();
  let release;
  state.delayDelete = new Promise(resolve => { release = resolve; });
  await page.locator('.card-open').filter({ hasText: 'W001' }).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Remove from library' }).click();
  await page.getByRole('menuitem', { name: 'Confirm remove' }).click();
  await button('Visited').click();
  await first.waitFor();
  release();
  await first.locator('.visit-add').waitFor();
  await first.locator('.card-open').click();
  await page.locator('.drawer').getByText('Add', { exact: true }).waitFor();
  assert.equal(state.previews, 2);
}));

test('membership changes reach the open drawer before delayed history reads', () => scenario(async ({ page, cards, state, button }) => {
  const first = cards.first();
  let release;
  state.delayVisits = new Promise(resolve => { release = resolve; });
  try {
    await first.locator('.card-open').click();
    await page.locator('.drawer').getByText('Add', { exact: true }).click();
    await first.locator('.visit-add').waitFor({ state: 'hidden' });
    await page.locator('.drawer').getByText('Favorite', { exact: true }).waitFor();
    assert.equal(state.previews, 1);
    // Keyboard navigation keeps the detail in history even when the drawer overlays the switcher.
    await button('Library').press('Enter');
    await page.locator('.drawer').waitFor({ state: 'hidden' });
    await page.locator('.card-open').filter({ hasText: 'W001' }).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Remove from library' }).click();
    await page.getByRole('menuitem', { name: 'Confirm remove' }).click();
    await page.locator('.card-open').filter({ hasText: 'W001' }).waitFor({ state: 'hidden' });
    await button('Back').click();
    await page.locator('.drawer').getByText('Add', { exact: true }).waitFor();
    assert.equal(state.previews, 2);
  } finally {
    release();
  }
}));

test('inline join targets saved and unsaved worlds without selecting or adding them', () => scenario(async ({ page, button, cards, state }) => {
  for (const layout of ['Gallery', 'List']) {
    await button(layout).click();
    for (const index of [0, 1]) {
      const card = cards.nth(index);
      const id = await card.getAttribute('data-world-id');
      const name = layout === 'Gallery' ? `Open W00${index + 1} in-game` : 'Open In-Game';
      await card.getByRole('button', { name, exact: true }).click();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
      assert.ok(state.launches.at(-1).startsWith(`vrchat://launch?ref=vrccm.app&id=${id}:`));
      assert.equal(await page.locator('.visited-world.selected').count(), 0);
    }
  }
  assert.equal(state.launches.length, 4);
  assert.equal(state.saved, false);
  assert.equal(state.previews, 0);
}));
