import assert from 'node:assert/strict';
import test from 'node:test';
import { withBrowser } from '../browser.mjs';
import { commands, reply } from '../fixtures/ipc.mjs';
import { makeRecipe } from '../registry.mjs';

const button = (scope, name) => scope.getByRole('button', { name, exact: true });
const photo = 'photos/P042.png';

function pictures(run, options) {
  return withBrowser(process.cwd(), runtime => runtime.withPage(makeRecipe('worlds.drawer'), async ({ page, ledger }) => {
    await button(page.getByRole('navigation', { name: 'Sections' }), 'Pictures').click();
    const view = page.locator('.view:not([hidden]) .pictures');
    const card = view.locator(`.card-open[data-picture-path="${photo}"]`);
    await card.waitFor();
    await run({ page, ledger, view, card });
  }, options));
}

// Reject only after fixture validation, so an unexpected command still fails the test.
async function rejectNext(page, command) {
  await page.evaluate(expected => {
    const ipc = window.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    ipc.invoke = async (cmd, ...args) => {
      if (cmd !== expected) return invoke(cmd, ...args);
      ipc.invoke = invoke;
      await invoke(cmd, ...args);
      return new Promise((_, reject) => {
        window.rejectReply = message => reject(new Error(message));
      });
    };
  }, command);
  return async message => {
    await page.waitForFunction(() => !!window.rejectReply);
    await page.evaluate(error => window.rejectReply(error), message);
  };
}

function emptyFavorites(data, cmd, args) {
  const filter = cmd === 'pictures_search' ? args.query : cmd === 'pictures_months' ? args : null;
  if (filter?.favoritedOnly) {
    const expected = { query: '', worldId: '', includeWithoutMetadata: false, includeStickers: false, favoritedOnly: true };
    assert.deepEqual(args, cmd === 'pictures_months' ? expected : { query: { ...expected, sort: 'taken', months: [] } });
    return [];
  }
  return reply(data, cmd, args);
}

test('Back to the same picture retains loaded detail and restores the panel scroll', () => pictures(async ({ page, view, card, ledger }) => {
  await card.click();
  const panel = view.locator('.picture-drawer');
  const player = panel.getByText('Fixture player 59', { exact: true });
  await player.waitFor();
  await button(view, 'Details').focus();
  await button(panel, 'Pin').click();
  await button(panel, 'Unpin').waitFor();
  await panel.evaluate(node => { node.scrollTop = 180; });
  assert.equal(await panel.evaluate(node => node.scrollTop), 180);
  await button(page.getByRole('navigation', { name: 'Sections' }), 'Settings').click();
  await panel.waitFor({ state: 'hidden' });
  await button(page, 'Back').click();
  await view.locator('.picture-stage:focus').waitFor();
  await player.waitFor();
  assert.equal(await panel.evaluate(node => node.scrollTop), 180);
  assert.deepEqual(ledger.events.filter(e => e.cmd === 'pictures_get').map(e => e.picture), ['P042']);
}, { respond(data, cmd, args) {
  const value = reply(data, cmd, args);
  if (cmd !== 'pictures_get' || args.path !== photo) return value;
  return { ...value, players: Array.from({ length: 60 }, (_, i) => ({ id: `fixture-${i}`, displayName: `Fixture player ${i}` })) };
} }));

test('an outside photo can be favorited by keyboard and rolls back a rejected write', () => pictures(async ({ page, view }) => {
  await button(view, 'Favorited').click();
  await view.getByText('No favorited pictures match these filters.').waitFor();
  assert.equal(await page.evaluate(() => window.fixtureOpenOutsideGallery()), true);
  const viewer = view.getByRole('dialog', { name: 'W099' });
  await button(viewer, 'Details').focus();
  await button(viewer, 'Pin').click();
  const favorite = viewer.locator('.picture-drawer .action-row button');
  assert.equal(await favorite.getAttribute('aria-pressed'), 'false');
  const fail = await rejectNext(page, 'picture_set_favorite');
  await viewer.press('f');
  await viewer.locator('.action-row [aria-pressed="true"]').waitFor();
  await fail('Favorite unavailable');
  assert.equal(await viewer.getByRole('alert').innerText(), 'Favorite unavailable');
  assert.equal(await favorite.getAttribute('aria-pressed'), 'false');
}, { externalPicture: true, admitted: new Set([...commands, 'picture_set_favorite']), respond(data, cmd, args) {
  if (cmd !== 'picture_set_favorite') return emptyFavorites(data, cmd, args);
  assert.deepEqual(args, { path: 'photos/P099.png', favorited: true });
  return { ...reply(data, 'pictures_get', { path: args.path }), favorited: true };
} }));

test('a failed Pictures filter cannot claim the previous cards or count; Back recovers them', () => pictures(async ({ page, view, card }) => {
  const count = view.locator('.list-meta > span');
  assert.equal(await count.innerText(), '3 pictures');
  const fail = await rejectNext(page, 'pictures_search');
  const filter = button(view, 'Favorited');
  await filter.click();
  await fail('Filter unavailable');
  await view.getByText('Filter unavailable').waitFor();
  assert.equal(await filter.getAttribute('aria-pressed'), 'true');
  assert.equal(await view.locator('.picture-card').count(), 0);
  assert.equal(await count.innerText(), 'Pictures unavailable');
  await button(page, 'Back').click();
  await card.waitFor();
  assert.equal(await filter.getAttribute('aria-pressed'), 'false');
  assert.equal(await count.innerText(), '3 pictures');
  await view.getByText('Filter unavailable').waitFor({ state: 'hidden' });
}, { respond: emptyFavorites }));
