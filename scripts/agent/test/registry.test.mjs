import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { describe, entries, resolve, validate, makeRecipe } from '../registry.mjs';

const root = process.cwd();
const cases = ['navigation.world-picture-return', 'navigation.world-picture-close'];

test('a case runs by itself; the drawer includes both logic suites and both cases', () => {
  assert.deepEqual(resolve('worlds.drawer'), {
    id: 'worlds.drawer', logic: ['src/navigation.test.ts', 'src/scrollAnchor.test.ts'], cases,
  });
  for (const id of cases) assert.deepEqual(resolve(id), { id, logic: [], cases: [id] });
  assert.throws(() => resolve('changed'));
  assert.throws(() => resolve('constructor'));
});

test('tag checks select only their own case and fixture', () => {
  assert.deepEqual(resolve('worlds.tags'), { id: 'worlds.tags', logic: [], cases: ['tags.filter'] });
  assert.equal(makeRecipe('tags.filter').fixture, 'tags-v1');
  assert.equal(makeRecipe('worlds.tags').fixture, 'tags-v1');
  assert.equal(makeRecipe(cases[0]).fixture, 'gallery-v1');
  assert.ok(describe(root, 'worlds.tags').entryPoints.some(e => e.symbol === 'filterTag'));
});

test('Rust recipes are opt-in and only available to mapped cases', () => {
  assert.equal(makeRecipe('worlds.tags').version, 1);
  const recipe = makeRecipe('worlds.tags', true, 'compact', true);
  assert.equal(recipe.version, 2);
  assert.equal(recipe.backend, 'rust');
  const close = makeRecipe(cases[1], true, 'compact', true);
  assert.equal(close.backend, 'rust');
  assert.equal(close.fixture, 'gallery-v1');
  assert.equal(makeRecipe(cases[1]).version, 1);
  assert.throws(() => makeRecipe('worlds.drawer', false, 'desktop', true), /Rust/);
});

test('bad feature links fail discovery instead of silently shrinking coverage', () => {
  validate(root, entries);
  const [feature] = entries;
  for (const change of [
    { cases: [] }, { cases: ['missing'] }, { logic: ['not-present.test.ts'] },
    { entryPoints: [['src/App.tsx', 'NotDefined']] }, { entryPoints: [['missing.ts', 'App']] },
  ]) assert.throws(() => validate(root, [{ ...feature, ...change }]));
  assert.throws(() => validate(root, [feature, feature]));
});

test('context is one JSON card with current declaration locations, not a browser session', () => {
  const card = describe(root, 'worlds.drawer');
  assert.ok(card.entryPoints.some(e => e.symbol === 'openWorldGallery' && e.path === 'src/App.tsx'));
  assert.ok(card.entryPoints.every(e => e.line > 0));
  const cli = (...args) => spawnSync(process.execPath, ['scripts/agent.mjs', ...args, '--json'], { encoding: 'utf8', timeout: 5000, windowsHide: true });
  const result = cli('context', 'worlds.drawer');
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), card);
  for (const args of [['context', 'unknown'], ['list', '--oops'], ['help', 'extra']]) {
    const invalid = cli(...args);
    assert.equal(invalid.status, 2);
    assert.ok(JSON.parse(invalid.stdout).error);
  }
});
