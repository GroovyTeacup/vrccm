import { isDeepStrictEqual } from 'node:util';

export class ContractError extends Error {}

const reads = {
  settings_get: { hasAuthCookie: false, hasTwoFactorCookie: false, cookieRevision: 0, pictureFolders: [], tagMaps: [], autoAddWorlds: false, loadError: null },
  auth_account: null, presence_get: null, vr_take_pending_open: null, own_user_id: '',
  vrcx_world_favorites: null,
  vrcx_status: { found: false, path: null, importedVisits: 0 }, capabilities: { vr: true, steamvr: false },
  saved_filters_list: [], tags_list: [],
};
const worldFilter = { query: '', tags: [], platforms: [], releaseStatuses: [], favoritedOnly: false,
  neverVisited: false, untagged: false, exclude: [], authorId: '', authorName: '', sort: 'added' };

export const commands = new Set([...Object.keys(reads), 'worlds_search', 'tags_summary', 'world_get', 'world_visits',
  'world_pictures', 'pictures_count', 'pictures_months', 'pictures_search', 'pictures_get', 'thumbs_request', 'thumbs_backfill']);

function summary({ fileSize, instanceId, note, players, ...row }) {
  return row;
}

function requireMatch(ok) {
  if (!ok) throw new ContractError('Unexpected fixture input');
}

// Explicit answers, not a second implementation of the Rust query engine.
const taggedReplies = [
  { tags: [], ids: null, counts: [2, 2] },
  { tags: ['Film'], ids: [1, 2], counts: [2, 1] },
  { tags: ['Film', 'Quiet'], ids: [2], counts: [1, 1] },
  { tags: ['Quiet'], ids: [2, 3], counts: [1, 2] },
];

export function reply({ worlds, pictures, tagged }, cmd, args = {}) {
  requireMatch(commands.has(cmd) && args !== null && typeof args === 'object');
  const exact = expected => requireMatch(isDeepStrictEqual(args, expected));
  const picture = path => {
    const found = pictures.find(p => p.path === path);
    requireMatch(found);
    return found;
  };
  if (Object.hasOwn(reads, cmd)) {
    if (cmd === 'vrcx_world_favorites') {
      requireMatch(typeof args.browse === 'boolean');
      exact({ browse: args.browse });
    } else exact({});
    if (tagged && cmd === 'tags_list') return ['Film', 'Quiet'];
    return structuredClone(reads[cmd]);
  }
  switch (cmd) {
    case 'worlds_search': case 'tags_summary':
      if (tagged) {
        const choice = taggedReplies.find(r => isDeepStrictEqual(args.query?.tags, r.tags));
        requireMatch(choice);
        exact({ query: { ...worldFilter, tags: choice.tags } });
        if (cmd === 'worlds_search') return choice.ids?.map(i => worlds[i - 1]) ?? worlds;
        return ['Film', 'Quiet'].map((name, i) => ({ name, source: 'user', count: choice.counts[i] }));
      }
      exact({ query: worldFilter });
      return cmd === 'worlds_search' ? worlds : [];
    case 'world_get': case 'world_visits': {
      exact({ id: args.id });
      const world = worlds.find(w => w.id === args.id);
      requireMatch(world);
      return cmd === 'world_get' ? world : { count: 0, timedCount: 0, firstAt: null, lastAt: null, totalMs: 0 };
    }
    case 'world_pictures': {
      exact({ worldId: args.worldId, limit: 16 });
      requireMatch(worlds.some(w => w.id === args.worldId));
      const rows = pictures.filter(p => p.worldId === args.worldId);
      return { total: rows.length, pictures: rows.map(summary) };
    }
    case 'pictures_months': case 'pictures_search': {
      const months = cmd === 'pictures_months';
      const worldId = months ? args.worldId : args.query?.worldId;
      requireMatch(worldId === '' || worldId === worlds[41].id);
      const filter = { query: '', worldId, includeWithoutMetadata: false, includeStickers: false, favoritedOnly: false };
      exact(months ? filter : { query: { ...filter, months: [], sort: 'taken' } });
      const rows = pictures.filter(p => !worldId || p.worldId === worldId);
      return months ? [{ month: '2026-11', count: rows.length }] : rows.map(summary);
    }
    case 'pictures_count': exact({}); return pictures.length;
    case 'pictures_get': {
      exact({ path: args.path });
      const { thumb, ...detail } = picture(args.path);
      return detail;
    }
    case 'thumbs_request':
      exact({ paths: args.paths, replace: args.replace });
      requireMatch(Array.isArray(args.paths) && typeof args.replace === 'boolean');
      return args.paths.map(path => ({ path, thumb: picture(path).thumb, failed: false }));
    case 'thumbs_backfill':
      exact({ enabled: args.enabled });
      requireMatch(typeof args.enabled === 'boolean');
      return null;
    default: throw new ContractError('Unhandled fixture command');
  }
}

// Serialized into a fresh context. No imports or references to the host process.
export function installFixture({ origin, mediaKeys, externalPicture }) {
  if (location.origin !== origin || window !== window.top) return;
  localStorage.setItem('vrccm.worldLayout', 'gallery');
  const names = new Set(['vr-open-picture', 'presence', 'world-added', 'world-visited', 'pictures-index',
    'picture-added', 'picture-thumbs', 'tauri://drag-drop']);
  const callbacks = new Map();
  const listeners = new Map();
  let counter = 0;
  const reject = () => window.fixtureInvoke('invalid-fixture-action', {});
  window.__TAURI_INTERNALS__ = {
    async invoke(cmd, args = {}) {
      if (!args || typeof args !== 'object' || Array.isArray(args)) return reject();
      if (cmd === 'plugin:event|listen') {
        if (!names.has(args.event) || !callbacks.has(args.handler)) return reject();
        listeners.set(++counter, { event: args.event, handler: args.handler });
        return counter;
      }
      if (cmd === 'plugin:event|unlisten') {
        const listener = listeners.get(args.eventId);
        if (!listener || listener.event !== args.event) return reject();
        callbacks.delete(listener.handler);
        listeners.delete(args.eventId);
        return null;
      }
      return window.fixtureInvoke(cmd, args);
    },
    convertFileSrc(key) {
      if (!mediaKeys.includes(key)) {
        void reject().catch(() => {});
        throw new Error('Unknown fixture image');
      }
      return `${origin}/__fixture/${key}`;
    },
    transformCallback(fn) { callbacks.set(++counter, fn); return counter; },
    unregisterCallback(id) { callbacks.delete(id); },
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  };
  if (externalPicture) {
    window.fixtureOpenOutsideGallery = () => {
      const entry = [...listeners].find(([, listener]) => listener.event === 'vr-open-picture');
      if (!entry) return false;
      const [id, { handler }] = entry;
      const callback = callbacks.get(handler);
      if (!callback) return false;
      callback({ id, event: 'vr-open-picture', payload: 'photos/P099.png' });
      return true;
    };
  }
  // The API also invokes this hook before plugin:event|unlisten handles cleanup.
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.open = () => { void reject().catch(() => {}); return null; };
  window.addEventListener('click', event => {
    const link = event.target.closest?.('a[href]');
    if (link && new URL(link.href).origin !== origin) {
      event.preventDefault();
      void reject().catch(() => {});
    }
  }, true);
}
