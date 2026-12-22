import assert from 'node:assert/strict';
import test from 'node:test';
import { caseSeed, gallery } from '../fixtures/gallery.mjs';
import { ContractError, reply } from '../fixtures/ipc.mjs';

const id = 'wrld_00000000-0000-4000-8000-000000000042';
const query = { query: '', tags: [], platforms: [], releaseStatuses: [], favoritedOnly: false, neverVisited: false,
  untagged: false, exclude: [], authorId: '', authorName: '', sort: 'added' };
const filter = { query: '', worldId: id, includeWithoutMetadata: false, includeStickers: false, favoritedOnly: false };

test('Rust seed projects input facts rather than reply fields', () => {
  const seed = caseSeed();
  assert.equal(seed.version, 1);
  assert.equal(seed.worlds.length, 128);
  assert.deepEqual(seed.worlds.slice(0, 3).map(w => w.userTags), [['Film'], ['Film', 'Quiet'], ['Quiet']]);
  assert.deepEqual(seed.pictures.map(p => p.path), ['photos/P099.png', 'photos/P042.png', 'photos/P043.png']);
  assert.ok(seed.worlds.every(w => !('favorited' in w) && !('visitCount' in w)));
  assert.ok('addedAt' in seed.worlds[0]);
});

test('drawer seed preserves distinct gallery facts without tag scenario state', () => {
  const seed = caseSeed('gallery-v1');
  assert.ok(seed.worlds.every(w => w.userTags.length === 0));
  assert.deepEqual(seed.pictures.filter(p => p.worldId === id).map(p => p.path), ['photos/P042.png', 'photos/P043.png']);
  assert.equal(seed.pictures.find(p => p.path === 'photos/P099.png').worldId, seed.worlds[98].id);
});

test('four known tag query shapes have distinct membership, counts and independent state', () => {
  const data = gallery('tags-v1');
  assert.deepEqual(reply(data, 'tags_list'), ['Film', 'Quiet']);
  assert.deepEqual(data.worlds[1].userTags, ['Film', 'Quiet']);
  for (const [tags, ids, counts] of [
    [[], ['W001', 'W002', 'W003'], [2, 2]], [['Film'], ['W001', 'W002'], [2, 1]],
    [['Film', 'Quiet'], ['W002'], [1, 1]], [['Quiet'], ['W002', 'W003'], [1, 2]],
  ]) {
    const args = { query: { ...query, tags } };
    assert.deepEqual(reply(data, 'worlds_search', args).slice(0, 3).map(w => w.name), ids);
    assert.deepEqual(reply(data, 'tags_summary', args).map(t => t.count), counts);
  }
  for (const patch of [{tags:['Film'], sort:'name'}, {tags:['Unknown']}, {tags:['Quiet','Film']}]) {
    assert.throws(() => reply(data, 'worlds_search', { query: { ...query, ...patch } }), ContractError);
  }
  data.worlds[1].userTags.pop();
  assert.deepEqual(gallery('tags-v1').worlds[1].userTags, ['Film','Quiet']);
  assert.deepEqual(gallery().worlds[1].userTags, []);
});

test('fresh galleries have unique ordered rows and never inherit storage or account state', () => {
  const data = gallery();
  const rows = reply(data, 'worlds_search', { query });
  assert.equal(new Set(rows.map(w => w.id)).size, 128);
  assert.equal(rows[41].id, id);
  assert.ok(rows.slice(1).every((w, i) => w.addedAt < rows[i].addedAt));
  assert.deepEqual(reply(data, 'worlds_search', { query }), rows);
  rows[0].note = 'mutated';
  assert.equal(gallery().worlds[0].note, '');
  for (const cmd of ['auth_account', 'presence_get', 'vr_take_pending_open']) assert.equal(reply(data, cmd), null);
  for (const cmd of ['tags_list', 'saved_filters_list']) assert.deepEqual(reply(data, cmd), []);
  assert.deepEqual(reply(data, 'tags_summary', { query }), []);
  assert.equal(reply(data, 'own_user_id'), '');
  assert.deepEqual(reply(data, 'settings_get').pictureFolders, []);
  assert.equal(reply(data, 'vrcx_status').found, false);
  assert.deepEqual(reply(data, 'capabilities'), { vr: true, steamvr: false });
});

test('strip, filtered gallery and month counts agree without returning the distractor', () => {
  const data = gallery();
  assert.equal(reply(data, 'world_get', { id }).name, 'W042');
  assert.equal(reply(data, 'world_visits', { id }).count, 0);
  const strip = reply(data, 'world_pictures', { worldId: id, limit: 16 });
  assert.equal(strip.total, 2);
  assert.deepEqual(strip.pictures.map(p => p.fileName), ['P042.png', 'P043.png']);
  assert.equal(reply(data, 'pictures_count'), 3);
  for (const [worldId, count] of [['', 3], [id, 2]]) {
    assert.deepEqual(reply(data, 'pictures_months', { ...filter, worldId }), [{ month: '2026-11', count }]);
    const rows = reply(data, 'pictures_search', { query: { ...filter, worldId, sort: 'taken', months: [] } });
    assert.equal(rows.length, count);
    if (worldId) assert.deepEqual(rows, strip.pictures);
    assert.ok(rows.every(p => !('players' in p)));
  }
  const path = 'photos/P042.png';
  const detail = reply(data, 'pictures_get', { path });
  assert.equal(detail.width, 960);
  assert.equal(Object.hasOwn(detail, 'thumb'), false);
  assert.equal(strip.pictures[0].thumb, 'tiles/P042.png');
  assert.deepEqual(reply(data, 'thumbs_request', { paths: [path], replace: false }), [{ path, thumb: 'tiles/P042.png', failed: false }]);
  assert.equal(data.media['tiles/P042.png'].width, 160);
  assert.equal(reply(data, 'thumbs_backfill', { enabled: true }), null);
});

test('a new argument, endpoint or path cannot silently succeed', () => {
  const data = gallery();
  for (const [cmd, args] of [
    ['world_pictures', { id, limit: 16 }], ['worlds_search', { query, extra: true }], ['pictures_search', filter],
    ['worlds_search', { query: { ...query, neverVisited: true } }], ['tags_summary', { query: { ...query, neverVisited: true } }],
    ['pictures_get', { path: 'missing' }], ['pictures_months', { ...filter, worldId: 'missing' }],
    ['thumbs_request', { paths: ['missing'], replace: true }], ['settings_get', { extra: true }],
    ['world_delete', { id }], ['pictures_reindex_if_empty'], ['plugin:opener|open_url'], ['not_a_command'], ['constructor'],
  ]) assert.throws(() => reply(data, cmd, args), ContractError, cmd);
});
