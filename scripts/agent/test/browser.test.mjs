import test from 'node:test';
import assert from 'node:assert/strict';
import { withBrowser, withPage, allowedRequest } from '../browser.mjs';
import { bounded } from '../deadline.mjs';
import { reply } from '../fixtures/ipc.mjs';
import { BACK, CLOSE, makeRecipe } from '../registry.mjs';
import { mkdtemp, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { runSelection } from '../run.mjs';

const recipe = makeRecipe('worlds.drawer');

test('only frontend GETs on this exact loopback origin are served', () => {
  const origin = 'http://127.0.0.1:31600';
  for (const path of ['/src/main.tsx', '/node_modules/vite/dist/client/env.mjs']) {
    assert.ok(allowedRequest(origin, origin + path, 'GET'), path);
  }
  for (const url of ['https://example.invalid/p.png', 'vrchat://launch', 'http://127.0.0.1:1422/invoke',
    origin + '/.cursor/state', origin + '/@fs/elsewhere', origin + '/src-tauri/schema.sql', origin + '/sample-data/x']) {
    assert.equal(allowedRequest(origin, url, 'GET'), false);
  }
  const fsRoot = 'C:/scratch/vrccm-vite-123';
  assert.ok(allowedRequest(origin, `${origin}/@fs/${fsRoot}/deps/@tauri-apps_api_core.js?v=abcdef`, 'GET', fsRoot));
  assert.equal(allowedRequest(origin, `${origin}/node_modules/.vite-agent-abc/deps/react.js`, 'GET', fsRoot), false);
  assert.ok(allowedRequest(origin, `${origin}/@fs/${fsRoot}/deps/react.js`, 'GET', fsRoot));
  assert.equal(allowedRequest(origin, `${origin}/@fs/C:/other/deps/react.js`, 'GET', fsRoot), false);
  assert.equal(allowedRequest(origin, origin + '/', 'POST'), false);
});

test('React boots with hidden-view reads, isolated preferences and no live bridge', async () => {
  await withBrowser(process.cwd(), async ({ withPage }) => {
    for (let i = 0; i < 2; i++) await withPage(recipe, async ({ page, ledger }) => {
      await page.locator('.view:not([hidden]) .card-name').filter({ hasText: /^W001$/ }).waitFor();
      const sections = page.getByRole('navigation', { name: 'Sections' });
      assert.equal(await sections.getByRole('button', { name: 'Worlds', exact: true }).getAttribute('aria-pressed'), 'true');
      assert.equal(await page.locator('.view:not([hidden]) .gallery-virtual').count(), 1);
      assert.equal(await page.locator('.view:not([hidden]) .list-meta > span').innerText(), '128 worlds');
      assert.equal(await page.evaluate(() => localStorage.getItem('previous-case')), null);
      await page.evaluate(() => localStorage.setItem('previous-case', '1'));
      for (const cmd of ['settings_get', 'pictures_search', 'vr_take_pending_open']) {
        assert.ok(ledger.events.some(event => event.cmd === cmd), cmd);
      }
      assert.deepEqual(ledger.violations, []);
    });
    await assert.rejects(withPage(recipe, ({ page }) => page.evaluate(() => new Promise(resolve => {
      const socket = new WebSocket(location.origin.replace('http:', 'ws:') + '/unexpected');
      socket.onclose = () => resolve();
    }))), /socket/);
    await assert.rejects(withPage(recipe, ({ page }) => page.evaluate(async () => {
      await window.__TAURI_INTERNALS__.invoke('unknown').catch(() => {});
    })), /ipc/);
  });
});

test('VRCX category picker accepts keyboard input and adds worlds without importing', async () => {
  const first = 'wrld_00000000-0000-4000-8000-000000000001';
  const second = 'wrld_00000000-0000-4000-8000-000000000002';
  await withBrowser(process.cwd(), async ({ withPage }) => {
    await withPage(recipe, async ({ page, ledger }) => {
      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      await page.getByRole('button', { name: 'Import worlds', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Import worlds' });
      const picker = dialog.getByRole('button', { name: /VRCX Local Favorites/ });
      const worlds = dialog.getByRole('textbox', { name: 'Worlds', exact: true });
      await worlds.fill(first);

      await picker.click();
      const rows = dialog.getByRole('group', { name: 'VRCX favorite categories' }).locator('label');
      const rowHeights = await rows.evaluateAll(labels => labels.map(label => label.getBoundingClientRect().height));
      assert.equal(rowHeights.length, 2);
      assert.ok(rowHeights.every(height => height >= 20 && height <= 26), `category row heights: ${rowHeights}`);
      await dialog.getByRole('checkbox', { name: /Scenic/ }).press('Space');
      await dialog.getByRole('checkbox', { name: /Scenic/ }).press('Escape');
      assert.equal(await picker.getAttribute('aria-expanded'), 'false');
      assert.equal(await picker.evaluate(element => document.activeElement === element), true);
      await picker.click();
      await worlds.focus();
      assert.equal(await picker.getAttribute('aria-expanded'), 'false');
      await picker.click();
      await dialog.getByRole('checkbox', { name: /Games/ }).check();
      assert.equal(await dialog.getByText('2 unique worlds', { exact: true }).isVisible(), true);
      const priorCalls = ledger.events.length;
      await dialog.getByRole('button', { name: 'Add to list' }).click();
      assert.equal(await worlds.inputValue(), `${first}\n${second}`);
      assert.equal(await picker.getAttribute('aria-expanded'), 'false');
      assert.equal(ledger.events.length, priorCalls);
    }, { respond: (data, cmd, args) => {
      const fallback = reply(data, cmd, args);
      return cmd === 'vrcx_world_favorites' ? {
        path: 'fixture.sqlite3', categories: [{ name: 'Games', worldIds: [first] }, { name: 'Scenic', worldIds: [first, second] }],
      } : fallback;
    } });
  });
});

test('diagnostics do not print page content, private paths or query strings', async t => {
  const lines = [];
  t.mock.method(console, 'error', (...parts) => lines.push(parts.join(' ')));
  const original = process.env.VRCCM_AGENT_DIAGNOSTIC;
  process.env.VRCCM_AGENT_DIAGNOSTIC = '1';
  try {
    await withBrowser(process.cwd(), async runtime => {
      await assert.rejects(runtime.withPage(recipe, ({page}) => page.evaluate(async () => {
        console.error('PRIVATE_SENTINEL');
        await fetch('/blocked?value=PRIVATE_SENTINEL').catch(() => {});
      })), /console|network/);
    });
  } finally {
    if (original === undefined) delete process.env.VRCCM_AGENT_DIAGNOSTIC;
    else process.env.VRCCM_AGENT_DIAGNOSTIC = original;
  }
  assert.doesNotMatch(lines.join(' '), /PRIVATE_SENTINEL/);
});

test('a caught malformed event subscription cannot go unreported', async () => {
  await withBrowser(process.cwd(), async ({ withPage }) => {
    await assert.rejects(withPage(recipe, async ({ page, ledger }) => {
      await page.evaluate(async () => {
        for (const cmd of ['plugin:event|listen', 'plugin:event|unlisten']) {
          await window.__TAURI_INTERNALS__.invoke(cmd, null).catch(() => {});
        }
      });
      assert.equal(ledger.violations.length, 2);
    }), /ipc/);
  });
});

test('parallel contexts produce two independent evidence folders', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-pair-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const root = process.cwd();
  const result = await runSelection(root, recipe, dir, use => withBrowser(root, use), t.signal, { policy: 'pair', reverse: true });
  assert.deepEqual(result.order.started, [CLOSE, BACK]);
  assert.ok(result.checks.every(c => c.status === 'pass'), JSON.stringify(result.checks));
  for (const id of [BACK, CLOSE]) assert.ok((await stat(join(dir, id, 'steps.json'))).size > 0);
});

test('aborting during page creation drains the pending browser operation', async () => {
  const creating = Promise.withResolvers(), pendingPage = Promise.withResolvers();
  const noOp = async () => {};
  const context = { setDefaultTimeout() {}, exposeFunction: noOp, addInitScript: noOp,
    routeWebSocket: noOp, route: noOp, close: noOp,
    newPage() { creating.resolve(); return pendingPage.promise; } };
  const browser = { newContext: async () => context,
    async close() { pendingPage.reject(new Error('Owned browser disconnected')); } };
  const controller = new AbortController();
  const run = withPage({ browser, images: new Map() }, recipe, () => assert.fail('Unexpected page'), controller.signal);
  try {
    await bounded(creating.promise, 1000);
    controller.abort();
    await assert.rejects(bounded(run, 1000), /aborted|disconnected/i);
  } finally {
    await browser.close();
    await run.catch(() => {});
  }
});

test('a thrown callback closes the context and its owned server', async () => {
  let closedPage, origin;
  await assert.rejects(withBrowser(process.cwd(), runtime => {
    origin = runtime.origin;
    return runtime.withPage(recipe, async ({ page }) => {
      assert.equal((await fetch(origin, { signal: AbortSignal.timeout(2000) })).status, 404);
      closedPage = page;
      throw new Error('intentional failure');
    });
  }), /intentional failure/);
  assert.ok(closedPage.isClosed());
  await assert.rejects(fetch(origin, { signal: AbortSignal.timeout(1000) }));
});
