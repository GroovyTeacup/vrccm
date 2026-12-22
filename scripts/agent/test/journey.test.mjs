import assert from 'node:assert/strict';
import test from 'node:test';
import { BACK, CLOSE, makeRecipe } from '../registry.mjs';
import { withBrowser } from '../browser.mjs';
import { compareReturn, heroReady, galleryReady, readWorlds } from '../observe.mjs';
import { reply } from '../fixtures/ipc.mjs';
import { inject } from './faults.mjs';
import { JourneyFailure } from '../steps.mjs';
import { runJourney } from '../scenarios/world-picture.mjs';

test('restoration compares row and signed geometry, including the two-pixel boundary', () => {
  const before = { section: 'worlds', selected: 'W042', drawer: 'W042', filter: '', sort: 'added', inverted: false,
    topId: 'W039', offset: -17, scrollTop: 900, width: 960, height: 500 };
  for (const offset of [-15, -19]) assert.deepEqual(compareReturn(before, { ...before, offset }), []);
  for (const [field, value] of Object.entries({ offset: -14, section: 'pictures', topId: 'W001', drawer: null,
    filter: 'different', selected: 'W041', sort: 'visited', inverted: true, width: 0 })) {
    assert.ok(compareReturn(before, { ...before, [field]: value }).includes(field), field);
  }
  assert.ok(compareReturn(before, { ...before, offset: null }).includes('offset'));
});

test('the gallery and hero must be visible in Pictures, never a hidden match or a thumbnail', () => {
  const state = { section: 'pictures', worldFilter: true, count: 2, members: ['P042', 'P043'], pictures: ['P042', 'P043'], viewer: false };
  assert.ok(galleryReady(state));
  assert.ok(!galleryReady({ ...state, section: 'worlds' }));
  assert.ok(!galleryReady({ ...state, pictures: ['P099', 'P042'] }));
  const hero = { ...state, viewer: true, closeTarget: true, original: 'P042', decoded: true, width: 960, height: 540 };
  assert.ok(heroReady(hero));
  const stale = { members: ['P042', 'P043', 'P099'] };
  assert.ok(!heroReady({ ...hero, ...stale, count: 3 }));
  assert.ok(!galleryReady({ ...state, ...stale }));
  for (const patch of [{ decoded: false }, { width: 160 }, { original: 'P043' }, { closeTarget: false }, { viewer: false }]) {
    assert.ok(!heroReady({ ...hero, ...patch }));
  }
});

test('the browser step deadline also bounds a never-resolving frame wait', async () => {
  const { bounded } = await import('../deadline.mjs');
  await assert.rejects(bounded(new Promise(() => {}), 20), { name: 'TimeoutError' });
});

test('Back restores the clipped Worlds row; Close shows just W042 photos in either order', async () => {
  await withBrowser(process.cwd(), async runtime => {
    for (const [id, preset] of [[BACK, 'desktop'], [CLOSE, 'desktop'], [CLOSE, 'compact'], [BACK, 'compact']]) {
      const states = {};
      const result = await runtime.withPage(makeRecipe(id, false, preset), session => runJourney(session, id, (step, state) => {
        states[step] = state;
      }));
      assert.equal(result.status, 'pass');
      assert.equal(states.drawer.drawer, 'W042');
      assert.equal(states.drawer.selected, 'W042');
      assert.equal(states.drawer.stripLoaded, true);
      assert.deepEqual(states.drawer.strip, ['P042', 'P043']);
      assert.ok(states.drawer.offset <= -8 && states.drawer.remaining >= 8);
      assert.equal(states.hero.original, 'P042');
      if (id === BACK) {
        assert.equal(states.return.section, 'worlds');
        assert.equal(states.return.selected, 'W042');
        assert.equal(states.return.stripLoaded, true);
        assert.deepEqual(states.return.strip, ['P042', 'P043']);
        assert.equal(states.return.topId, states.drawer.topId);
        assert.ok(Math.abs(states.return.offset - states.drawer.offset) <= 2);
      } else {
        assert.deepEqual(states.close.pictures, ['P042', 'P043']);
        assert.equal(states.close.viewer, false);
      }
    }
  });
});


test('drawer rejects hidden or mismatched selections and unusable second shots', async () => {
  const accepted = [];
  await withBrowser(process.cwd(), async runtime => {
    for (const fault of ['hidden-selection', 'wrong-caption', 'hidden-strip', 'covered-strip', 'disabled-strip']) {
      try {
        await inject(runtime, fault).withPage(makeRecipe(BACK), session => runJourney(session, BACK));
        accepted.push(fault);
      } catch (error) {
        if (!(error instanceof JourneyFailure)) throw error;
        assert.equal(error.step, 'drawer', `${fault}: ${error.message}`);
        assert.deepEqual(error.actual.violations, [], fault);
        assert.equal(error.actual.drawer, 'W042');
        if (fault.endsWith('-strip')) {
          assert.deepEqual(error.actual.strip, ['P042', 'P043']);
          assert.equal(error.actual.stripLoaded, false);
        } else assert.equal(error.actual.selected, null);
      }
    }
  });
  assert.deepEqual(accepted, []);
});

test('Back rejects an offscreen selected card or a first strip control hidden only on return', async () => {
  await withBrowser(process.cwd(), async runtime => {
    for (const [content, selected, loaded] of [
      ['.gallery-row .card.selected { transform: translateY(200vh) }', null, true],
      ['.world-shot[data-picture-path="photos/P042.png"] { visibility: hidden }', 'W042', false],
    ]) {
      await assert.rejects(runtime.withPage(makeRecipe(BACK), session => runJourney(session, BACK, async step => {
        if (step === 'hero') await session.page.addStyleTag({ content });
      })), error => {
        if (!(error instanceof JourneyFailure)) throw error;
        assert.equal(error.step, 'return');
        assert.equal(error.reason, 'restoration mismatch');
        assert.deepEqual(error.actual.violations, []);
        assert.equal(error.actual.selected, selected);
        assert.equal(error.actual.stripLoaded, loaded);
        return true;
      });
    }
  });
});

test('Back preserves Unvisited, not just any non-default filter, in a separate scripted control', async () => {
  await withBrowser(process.cwd(), async runtime => {
    const reads = new Set();
    const respond = (data, cmd, args) => {
      if (['worlds_search', 'tags_summary'].includes(cmd) && args.query.neverVisited === true) {
        // All synthetic worlds are unvisited. Only this test accepts the extra query.
        reads.add(cmd);
        return reply(data, cmd, { ...args, query: { ...args.query, neverVisited: false } });
      }
      return reply(data, cmd, args);
    };
    const states = {};
    await runtime.withPage(makeRecipe(BACK), async session => {
      const { page } = session;
      await runJourney(session, BACK, async (step, state) => {
        states[step] = state;
        if (step === 'gallery') {
          await page.getByRole('button', { name: 'Unvisited', exact: true }).click();
          await page.locator('.view:not([hidden]) .clear-filters').waitFor();
        }
      });
      assert.deepEqual(reads, new Set(['worlds_search', 'tags_summary']));
      assert.equal(states.drawer.filter, 'unvisited');
      assert.equal(states.return.filter, 'unvisited');
      await page.evaluate(() => {
        const chips = [...document.querySelectorAll('.view:not([hidden]) .rail-chip-row button')];
        for (const chip of chips) chip.setAttribute('aria-pressed', String(chip.textContent.trim() === 'Untagged'));
      });
      assert.deepEqual(compareReturn(states.drawer, await readWorlds(page)), ['filter']);
    }, { respond });
  });
});
