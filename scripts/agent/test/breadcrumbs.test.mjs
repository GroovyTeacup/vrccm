import assert from 'node:assert/strict';
import test from 'node:test';
import { withBrowser } from '../browser.mjs';
import { TAGS, makeRecipe } from '../registry.mjs';

test('history crumbs fit the row and keep both endpoints visible', async () => {
  await withBrowser(process.cwd(), runtime => runtime.withPage(makeRecipe(TAGS), async ({ page }) => {
    const filters = page.locator('.view:not([hidden]) [aria-label="Filters"]');
    const history = page.getByRole('navigation', { name: 'Browsing history' });
    const row = history.locator(':scope > .crumbs');
    const current = row.locator('[aria-current="page"]');
    for (let i = 0; i < 11; i++) {
      const filter = i % 2 === 0 ? 'Film' : 'Quiet';
      await filters.locator('button.tag-row').filter({ has: page.getByText(filter, { exact: true }) }).click();
      await current.getByText(filter, { exact: true }).waitFor();
    }

    await page.getByRole('navigation', { name: 'Sections' }).getByRole('button', { name: 'Settings' }).click();
    await current.getByText('Settings', { exact: true }).waitFor();

    const assertFits = async () => {
      const overflow = await row.evaluate(node => node.scrollWidth - node.clientWidth);
      assert.ok(overflow <= 1, `crumb row overflowed by ${overflow}px`);
    };
    const crumbs = row.locator(':scope > button.crumb');
    assert.equal(await crumbs.count(), 13, 'all short entries should fit at desktop width without collapsing');
    await assertFits();

    await page.setViewportSize({ width: 480, height: 720 });
    const earlier = row.getByRole('button', { name: /earlier steps/ });
    const later = row.getByRole('button', { name: /later steps/ });
    const assertEndpoints = async () => {
      assert.equal(await crumbs.first().innerText(), 'Worlds');
      assert.equal(await crumbs.last().innerText(), 'Settings');
      await assertFits();
    };
    await earlier.waitFor();
    await assertEndpoints();

    const back = history.getByRole('button', { name: 'Back', exact: true });
    for (let i = 0; i < 6; i++) await back.click();
    await earlier.waitFor();
    await later.waitFor();
    await assertEndpoints();
    for (let i = 0; i < 6; i++) await back.click();
    await later.waitFor();
    await assertEndpoints();
    assert.equal(await current.innerText(), 'Worlds');
    assert.ok(await back.isDisabled());
    const forward = history.getByRole('button', { name: 'Forward', exact: true });
    await later.click();
    const lastHidden = row.getByRole('menu').getByRole('menuitem').last();
    assert.doesNotMatch(await lastHidden.innerText(), /Settings/);
    await lastHidden.click();
    assert.ok(await forward.isEnabled());
    await crumbs.last().click();
    assert.ok(await forward.isDisabled());

    await earlier.click();
    const firstHidden = row.getByRole('menu').getByRole('menuitem').first();
    assert.match(await firstHidden.innerText(), /Film/);
    await firstHidden.click();
    assert.ok(await back.isEnabled());
    await crumbs.first().click();
    assert.ok(await back.isDisabled());
    await assertEndpoints();

    await page.setViewportSize({ width: 1280, height: 720 });
    await earlier.waitFor({ state: 'hidden' });
    await later.waitFor({ state: 'hidden' });
    assert.equal(await crumbs.count(), 13, 'widening the window restores all crumbs');
    await assertFits();
  }));
});
