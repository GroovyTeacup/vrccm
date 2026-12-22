import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

export const BACK = 'navigation.world-picture-return';
export const CLOSE = 'navigation.world-picture-close';
export const TAGS = 'tags.filter';
export const FAVORITE = 'favorites.persist';
export const notChecked = ['SQLite', 'native events', 'WebView2', 'headset'];
export const rustNotChecked = ['Tauri command extraction', 'native IPC', 'native events', 'WebView2', 'headset'];
const picture = { rust: 'optional', needsTiles: true, fixture: 'gallery-v1', load: () => import('./scenarios/world-picture.mjs') };
const common = { gallery: 'worlds', drawer: 'drawer', hero: 'viewer' };
export const regions = { worlds: '.library .list', drawer: '.drawer', viewer: '.picture-stage',
  pictures: '.picture-frame', filters: '.workspace' };
export const scenarios = new Map([
  [BACK, { ...picture, targets: { ...common, return: 'worlds' } }],
  [CLOSE, { ...picture, targets: { ...common, close: 'pictures' } }],
  [TAGS, { rust: 'optional', fixture: 'tags-v1', load: () => import('./scenarios/tag-filter.mjs'),
    targets: { initial: 'filters', film: 'filters', intersection: 'filters', toggle: 'filters',
      replace: 'filters', remove: 'filters', reselect: 'filters', all: 'filters' } }],
  [FAVORITE, { rust: 'required', verifiesFavorites: true, fixture: 'tags-v1', load: () => import('./scenarios/world-favorite.mjs'),
    targets: { gallery: 'worlds', drawer: 'drawer', favorite: 'drawer', return: 'worlds', filtered: 'worlds' } }],
]);
const presets = { desktop: { width: 1280, height: 720 }, compact: { width: 960, height: 640 } };
export function rustMode(id) {
  const { cases } = resolve(id);
  return cases.length === 1 ? scenarios.get(cases[0])?.rust : undefined;
}

export function makeRecipe(selectionId, shots = false, preset = 'desktop', rust = false) {
  if (!Object.hasOwn(presets, preset) || typeof shots !== 'boolean') throw new UsageError('Expected --preset desktop|compact');
  const { cases } = resolve(selectionId);
  const fixture = scenarios.get(cases[0])?.fixture;
  if (!fixture || cases.some(id => scenarios.get(id)?.fixture !== fixture)) throw new UsageError('Incompatible fixture selection');
  const mode = rustMode(selectionId);
  if (rust && !mode) throw new UsageError('Rust verification is not mapped for this selection');
  const backend = rust || mode === 'required';
  return { version: backend ? 2 : 1, ...(backend ? { backend: 'rust' } : {}), selectionId, fixture, seed: 42, target: 'browser-fixture',
    viewport: { ...presets[preset] }, scale: 1, locale: 'en-US', timezone: 'UTC', shots };
}

export const entries = [{
  id: 'worlds.drawer',
  summary: 'Open a drawer photo, then return to Worlds or close into its Pictures gallery.',
  logic: ['src/navigation.test.ts', 'src/scrollAnchor.test.ts'],
  cases: [BACK, CLOSE],
  entryPoints: [
    ['src/App.tsx', 'openWorldGallery'], ['src/views/WorldsView.tsx', 'WorldsView', 'selectWorld'],
    ['src/components/WorldResults.tsx', 'WorldResults', 'GalleryCard'],
    ['src/components/WorldDrawer.tsx', 'WorldDrawer', 'WorldShot'],
    ['src/views/PicturesView.tsx', 'PicturesView', 'closePicture'],
    ['src/components/PictureViewer.tsx', 'PictureViewer'],
    ['src/components/NavigationBar.tsx', 'NavigationBar'], ['src/useNavigation.ts', 'useNavigation'],
    ['src/navigation.ts', 'worldPicturesState'], ['src/scrollAnchor.ts', 'anchorOffset'], ['src/styles.css', '.drawer'],
  ],
  invariants: [
    'Hidden sections stay mounted; scope actions to the active view.',
    'Rows are virtualized. Measure the top visible world and offset, not DOM totals.',
    'Back restores the drawer and scroll. Close reveals the world-filtered photo gallery.',
  ],
}, {
  id: 'worlds.tags', summary: 'Filter the world library with tag clicks, Ctrl toggles, pills and All.',
  logic: [], cases: [TAGS],
  entryPoints: [['src/views/WorldsView.tsx', 'filterTag'], ['src/components/TagRail.tsx', 'TagRail', 'TagRows'],
    ['src/components/WorldResults.tsx', 'WorldResults'], ['src/api.ts', 'worldsSearch', 'tagsSummary']],
  invariants: ['Plain click replaces. Ctrl/Meta toggles a tag in the intersection.',
    'Rail counts describe the current results. Check card IDs, not just totals.',
    'Default is scripted IPC; use the cold Rust path to exercise SQL.'],
}, {
  id: 'worlds.favorite', summary: 'Favorite a world, filter the gallery, and verify the SQLite write after Rust exits.',
  logic: [], cases: [FAVORITE],
  entryPoints: [['src/views/WorldsView.tsx', 'favoriteWorld', 'toggleFlag'], ['src/components/WorldDrawer.tsx', 'WorldDrawer'],
    ['src/api.ts', 'worldSetFavorite', 'worldsSearch']],
  invariants: ['A fresh library starts unfavorited. The first click on Favorited includes favorites.',
    'The write is verified through a fresh read-only SQLite connection, not the UI response.'],
}];

export class UsageError extends Error {}

function locations(root, feature) {
  return feature.entryPoints.flatMap(([path, ...symbols]) => {
    const lines = readFileSync(join(root, path), 'utf8').split(/\r?\n/);
    return symbols.map(symbol => {
      const line = lines.findIndex(text => symbol.startsWith('.')
        ? text.trim() === `${symbol} {`
        : /^(?:export )?(?:async )?(?:const|function) (\w+)/.exec(text.trim())?.[1] === symbol) + 1;
      if (!line) throw new UsageError(`Missing declaration: ${path} ${symbol}`);
      return { path, symbol, line };
    });
  });
}

export function validate(root, features = entries) {
  const ids = new Set(scenarios.keys());
  for (const entry of features) {
    if (ids.has(entry.id) || !entry.cases.length || new Set(entry.cases).size !== entry.cases.length ||
        entry.cases.some(id => !scenarios.has(id))) throw new UsageError('Invalid feature or case links');
    ids.add(entry.id);
    for (const file of entry.logic) if (!statSync(join(root, file), { throwIfNoEntry: false })?.isFile()) {
      throw new UsageError(`Missing suite: ${file}`);
    }
    locations(root, entry);
  }
}

export function resolve(id) {
  const feature = entries.find(entry => entry.id === id);
  if (feature) return { id, logic: [...feature.logic], cases: [...feature.cases] };
  if (scenarios.has(id)) return { id, logic: [], cases: [id] };
  throw new UsageError('Unknown target. Run node scripts/agent.mjs list');
}

export function describe(root, id) {
  const feature = entries.find(entry => entry.id === id);
  if (!feature) throw new UsageError('Expected a feature ID. Run node scripts/agent.mjs list');
  const { summary, invariants, cases, logic } = feature;
  const mode = rustMode(id);
  const command = `node scripts/agent.mjs verify ${id}`;
  return { id, summary, entryPoints: locations(root, feature), invariants, checks: [...logic, ...cases],
    notChecked: mode === 'required' ? rustNotChecked : notChecked, command,
    ...(mode ? { rust: { command: mode === 'optional' ? `${command} --rust` : command,
      prerequisites: ['offline Cargo cache', 'Chromium'], notChecked: rustNotChecked } } : {}) };
}
