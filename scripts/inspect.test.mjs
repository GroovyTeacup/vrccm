import assert from 'node:assert/strict';
import { link, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { duplexPair } from 'node:stream';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { serve } from './dev-lifecycle.mjs';
import { connect, prepareScreenshot, runStatus, runTurn, selectDebugPage } from './inspect.mjs';

const page = { id: 'ONE', type: 'page', url: 'http://localhost:1420/', webSocketDebuggerUrl: 'ws://127.0.0.1:9222/devtools/page/ONE' };

test('only a unique, local app target is selected', () => {
  assert.equal(selectDebugPage([page]), page.webSocketDebuggerUrl);
  assert.throws(() => selectDebugPage([page, page]));
  assert.throws(() => selectDebugPage([{ ...page, url: 'http://example.invalid/?app=:1420' }]));
  assert.throws(() => selectDebugPage([{ ...page, webSocketDebuggerUrl: 'ws://example.invalid:9222/devtools/page/ONE' }]));
  assert.throws(() => selectDebugPage([{ ...page, webSocketDebuggerUrl: 'ws://127.0.0.1:9222/devtools/page/OTHER' }]));
  assert.throws(() => selectDebugPage([{ ...page, url: 'http://127.0.0.1:1420/' }]));
});

const loopback = { ...page, id: 'TWO', url: 'http://127.0.0.1:1420/', webSocketDebuggerUrl: 'ws://localhost:9222/devtools/page/TWO' };

test('legacy modes accept a single loopback page but never guess the page or socket', () => {
  assert.equal(selectDebugPage([loopback, { ...page, type: 'worker' }], false), loopback.webSocketDebuggerUrl);
  for (const strict of [true, false]) {
    assert.throws(() => selectDebugPage([page, loopback], strict));
    assert.throws(() => selectDebugPage([{ ...page, id: 'OTHER' }], strict));
    assert.throws(() => selectDebugPage([{ ...page, id: undefined }], strict));
    assert.throws(() => selectDebugPage([{ ...page, webSocketDebuggerUrl: `${page.webSocketDebuggerUrl}?target=OTHER` }], strict));
  }
});

function fixture({ disabled = false, covered = false, native = true, hidden = false, offscreen = false, multiple = false,
  rows = [[90, 42, 280, 85]], drawer = [300, 0, 800, 600], pinned = false } = {}) {
  let section = 'Pictures', listen, frames = 0;
  const calls = [];
  const rect = (left, top, right, bottom) => ({ left, top, right, bottom, width: right - left, height: bottom - top });
  const back = { matches: () => disabled, checkVisibility: () => !hidden, contains: el => el === back,
    getBoundingClientRect: () => offscreen ? rect(-10, 20, 0, 40) : rect(10, 20, 30, 40) };
  const cards = rows.map((bounds, i) => ({ checkVisibility: () => true, matches: sel => i === 0 && sel === '.selected',
    dataset: { worldId: 'DO_NOT_REPORT' }, getBoundingClientRect: () => rect(...bounds) }));
  const list = { scrollTop: 123, clientTop: 0, clientLeft: 0, clientWidth: 300, clientHeight: 200,
    getBoundingClientRect: () => rect(80, 50, 380, 250), querySelectorAll: () => cards };
  const visible = { checkVisibility: () => true };
  const panel = { ...visible, matches: sel => sel === '.pinned' && pinned, getBoundingClientRect: () => rect(...drawer) };
  const view = { querySelector: selector => {
    if (selector === '.library .list') return section === 'Worlds' ? list : null;
    if (selector === '.drawer:not(.closing)') return section === 'Worlds' && drawer ? panel : null;
    return section === 'Pictures' ? visible : null;
  } };
  const doc = { elementFromPoint: () => covered ? {} : back, querySelectorAll: selector => {
    if (selector.includes('Browsing history')) return multiple ? [back, back] : [back];
    if (selector.includes('Sections')) return [{ getAttribute: () => section }];
    return [view];
  } };
  const session = {
    async send(method, params) {
      calls.push([method, params]);
      if (params?.type === 'mouseReleased') {
        section = 'Worlds';
        listen?.('Runtime.exceptionThrown', { message: 'DO_NOT_REPORT' });
      }
    },
    evaluate(expression) {
      calls.push(['evaluate']);
      return runInNewContext(expression, { document: doc, innerWidth: 800, innerHeight: 600,
        location: { origin: 'http://localhost:1420' }, window: { isTauri: native, __TAURI_INTERNALS__: {} },
        URL, setTimeout, clearTimeout, requestAnimationFrame: cb => { frames++; cb(); } });
    },
    onEvent(callback) { listen = callback; return () => { listen = undefined; }; },
  };
  return { session, calls, frames: () => frames, listening: () => Boolean(listen) };
}

test('snapshot is bounded to the fixed observation and never sends input or captures by default', async () => {
  const { session, calls, listening } = fixture();
  const result = await runTurn(session, 'snapshot');
  assert.deepEqual(JSON.parse(JSON.stringify(result)), { action: 'snapshot', before: null,
    after: { section: 'pictures', backEnabled: true, worldDrawerOpen: false, pictureViewerOpen: true, worlds: null }, exceptions: 0 });
  assert.ok(calls.every(([method]) => !/^(Input|Page)\./.test(method)));
  assert.equal(listening(), false);
});

test('Back clicks once, waits for paint, and captures only when requested', async () => {
  const { session, calls, frames, listening } = fixture();
  const result = await runTurn(session, 'back', async () => {
    assert.equal(frames(), 2);
    return 'artifacts/inspect/back.png';
  });
  assert.deepEqual(calls.filter(([method]) => method.startsWith('Input.')).map(([, args]) => args), [
    { type: 'mousePressed', x: 20, y: 30, button: 'left', buttons: 1, clickCount: 1 },
    { type: 'mouseReleased', x: 20, y: 30, button: 'left', buttons: 0, clickCount: 1 },
  ]);
  assert.equal(result.before.section, 'pictures');
  assert.equal(result.after.section, 'worlds');
  assert.deepEqual(JSON.parse(JSON.stringify(result.after.worlds)), { scrollTop: 123, topRowOffset: -8, selectedVisible: true });
  assert.equal(result.exceptions, 1);
  assert.equal(result.screenshot, 'artifacts/inspect/back.png');
  assert.doesNotMatch(JSON.stringify(result), /DO_NOT_REPORT/);
  assert.equal(listening(), false);
});

test('Worlds skips fully covered cards for both selection and first visible row', async () => {
  const selected = [300, 42, 410, 85];
  const drawer = [300, 50, 380, 250]; // Covers just the portion inside the scrollport.
  for (const [rows, offset] of [[[selected, [90, 93, 240, 130]], 43], [[selected], null]]) {
    const { after } = await runTurn(fixture({ rows, drawer }).session, 'back');
    assert.equal(after.worldDrawerOpen, true);
    assert.equal(after.worlds.selectedVisible, false);
    assert.equal(after.worlds.topRowOffset, offset);
  }
});

test('pinned, absent and partially overlapping drawers leave visible card fragments in the first row', async () => {
  for (const options of [{ pinned: true }, { drawer: null }, { drawer: [301, 0, 800, 600] }, { drawer: [300, 51, 800, 600] }]) {
    const { after } = await runTurn(fixture({ rows: [[300, 42, 370, 85]], ...options }).session, 'back');
    assert.equal(after.worldDrawerOpen, options.drawer !== null);
    assert.equal(after.worlds.selectedVisible, true);
    assert.equal(after.worlds.topRowOffset, -8);
  }
});

test('navigation during discovery prevents input and arbitrary state fields are not returned', async () => {
  const { session, calls } = fixture();
  const original = session.evaluate;
  session.evaluate = expression => ({ point: { x: 20, y: 30 }, state: { ...original(expression).state, secret: 'DO_NOT_REPORT' } });
  assert.doesNotMatch(JSON.stringify(await runTurn(session, 'snapshot')), /DO_NOT_REPORT/);
  const old = session.onEvent;
  session.onEvent = cb => { const unsubscribe = old(cb); const read = session.evaluate; session.evaluate = expr => {
    const value = read(expr); cb('Runtime.executionContextsCleared'); return value;
  }; return unsubscribe; };
  await assert.rejects(runTurn(session, 'back'), /changed/i);
  assert.ok(calls.every(([method]) => !method.startsWith('Input.')));
});

test('ineligible Back buttons and non-native pages receive no click', async () => {
  for (const flags of [{ disabled: true }, { covered: true }, { native: false }, { hidden: true }, { offscreen: true }, { multiple: true }]) {
    const { session, calls, listening } = fixture(flags);
    await assert.rejects(runTurn(session, 'back'));
    assert.ok(calls.every(([method]) => !method.startsWith('Input.')));
    assert.equal(listening(), false);
  }
});

class Socket extends EventTarget {
  static mode;
  constructor() { super(); queueMicrotask(() => this.dispatchEvent(new Event('open'))); }
  send(raw) {
    const { id } = JSON.parse(raw);
    if (Socket.mode === 'close') this.close();
    else if (Socket.mode === 'null') this.dispatchEvent(new MessageEvent('message', { data: 'null' }));
        else if (Socket.mode === 'error') this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ id, error: { message: 'DO_NOT_REPORT' } }) }));
  }
  close() { this.dispatchEvent(new Event('close')); }
}

test('CDP protocol errors, disconnects and missing replies fail without raw protocol messages', async () => {
  for (const mode of ['close', 'error', 'timeout', 'null']) {
    Socket.mode = mode;
    const session = await connect({ timeoutMs: 40, fetchTarget: async () => ({ ok: true, json: async () => [page] }), Socket });
    try {
      await assert.rejects(session.send('Runtime.enable'), err => /closed|failed|timed out|invalid/i.test(err.message) && !err.message.includes('DO_NOT_REPORT'));
    } finally { session.close(); }
  }
});

const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg==';

test('turn screenshot output is exclusive and refuses a redirected parent', async t => {
  const root = await mkdtemp(join(tmpdir(), 'vrccm-inspect-test-'));
  const outside = await mkdtemp(join(tmpdir(), 'vrccm-inspect-outside-'));
  t.after(async () => { await rm(root, { recursive: true, force: true }); await rm(outside, { recursive: true, force: true }); });
  const path = 'artifacts/inspect/check.png';
  const peer = { send: async () => ({ data: png }) };
  for (const wrong of ['outside.png', 'artifacts/inspect/../outside.png', 'artifacts/inspect/a.png:stream']) {
    assert.throws(() => prepareScreenshot(root, wrong));
  }
  assert.throws(() => prepareScreenshot(root, 'Artifacts/Inspect/check.png'));
  const capture = prepareScreenshot(root, path);
  await writeFile(join(root, path), 'sentinel');
  await assert.rejects(capture(peer));
  assert.equal(await readFile(join(root, path), 'utf8'), 'sentinel');
  await rm(join(root, 'artifacts', 'inspect'), { recursive: true });
  await symlink(outside, join(root, 'artifacts', 'inspect'), 'junction');
  assert.throws(() => prepareScreenshot(root, path));
  await rm(join(root, 'artifacts', 'inspect'));
  await mkdir(join(root, 'artifacts', 'inspect'));
  assert.equal(await prepareScreenshot(root, path)(peer), path);
  assert.deepEqual(await readFile(join(root, path)), Buffer.from(png, 'base64'));
  assert.throws(() => prepareScreenshot(root, path), /already exists/);
});

test('CLI exits even when the debugger never completes its close handshake', () => {
  const source = `import { pathToFileURL } from 'node:url'; import { resolve } from 'node:path';
    globalThis.fetch = async () => ({ ok: true, json: async () => [${JSON.stringify(page)}] });
    globalThis.WebSocket = class extends EventTarget {
      constructor() { super(); setInterval(() => {}, 50); queueMicrotask(() => this.dispatchEvent(new Event('open'))); }
      send(raw) { const {id, method} = JSON.parse(raw); this.dispatchEvent(new MessageEvent('message', {data: JSON.stringify({id, error: {message: 'private'}})})); }
      close() {}
    };
    process.argv = [process.execPath, resolve('scripts/inspect.mjs'), 'turn', 'snapshot'];
    await import(pathToFileURL(process.argv[1]).href);`;
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', source], { encoding: 'utf8', timeout: 3000 });
  assert.equal(result.error, undefined);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Runtime.enable failed/);
  assert.doesNotMatch(result.stderr, /private/);
});

test('invalid CLI turn usage fails before discovery or bridge setup', () => {
  const result = spawnSync(process.execPath, ['scripts/inspect.mjs', 'turn', 'delete'], { encoding: 'utf8', timeout: 2000 });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /turn (?:snapshot|back)|snapshot\|back/);
  assert.equal(result.stdout, '');
});

// Run the actual CLI in a disposable cwd. Neither discovery nor the socket can reach a debugger.
function cli(cwd, args, targets = [page], image = png, changeFile = false) {
  const source = `import { pathToFileURL } from 'node:url';
    import { writeFileSync } from 'node:fs';
    globalThis.fetch = async () => {
      if (!${Boolean(targets)}) throw new Error('Unexpected discovery');
      return { ok: true, json: async () => ${JSON.stringify(targets)} };
    };
    globalThis.WebSocket = class extends EventTarget {
      constructor() { super(); queueMicrotask(() => this.dispatchEvent(new Event('open'))); }
      send(raw) {
        const { id, method, params } = JSON.parse(raw);
        if (${changeFile} && method === 'Page.captureScreenshot') writeFileSync('out.png', 'changed');
        const result = method === 'Page.captureScreenshot' ? { data: ${JSON.stringify(image)} } : { result: { value: params.expression } };
        this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ id, result }) }));
      }
      close() {}
    };
    await import(pathToFileURL(process.argv[1]).href);`;
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', source, join(import.meta.dirname, 'inspect.mjs'), ...args],
    { cwd, encoding: 'utf8', timeout: 4000 });
  assert.ifError(result.error);
  return result;
}

async function scratch(t) {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-inspect-cli-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

const launcher = { pid: 45102, startedAt: 100, port: '1422', token: 'synthetic-only', version: 1, ownerKey: 'ab'.repeat(32) };
const capabilities = { vr: true, steamvr: false };

async function statusFixture(t, onHealth) {
  const stateFile = join(await scratch(t), 'synthetic.json');
  await writeFile(stateFile, JSON.stringify(launcher));
  const calls = [];
  let accept;
  const io = {
    stateFile, pid: 45103, now: () => 200, pidStatus: () => 'live',
    connect() {
      const [client, server] = duplexPair();
      accept(server);
      return client;
    },
    async fetch(url, init) {
      const { cmd, args } = JSON.parse(init.body);
      calls.push(cmd);
      assert.equal(url, 'http://127.0.0.1:1422/invoke');
      assert.equal(init.headers.Authorization, `Bearer ${launcher.token}`);
      assert.equal(init.redirect, 'error');
      assert.deepEqual(args, {});
      return { ok: true, status: 200, json: async () => cmd === 'capabilities' ? capabilities : 7 };
    },
  };
  await serve({ ...io, pid: launcher.pid, startedAt: launcher.startedAt, listen: (_, handler) => { accept = handler; } },
    launcher, async action => { calls.push(action); await onHealth?.(stateFile); return true; });
  return { io, calls };
}

test('status proves launcher ownership before each bearer and keeps its successful output', async t => {
  const { io, calls } = await statusFixture(t);
  assert.deepEqual(await runStatus(io), { bridge: 'up on :1422', capabilities, pictures: 7 });
  assert.deepEqual(calls, ['health', 'capabilities', 'health', 'pictures_count']);
  assert.equal(await readFile(io.stateFile, 'utf8'), JSON.stringify(launcher));
});

test('status never sends a bearer for missing, malformed, legacy or stale records and never cleans them up', async t => {
  const { io, calls } = await statusFixture(t);
  io.connect = () => { calls.push('connect'); throw new Error('Unexpected connection'); };
  await rm(io.stateFile);
  await assert.rejects(runStatus(io));
  for (const [record, pid] of [
    [{ ...launcher, port: '1422@invalid' }, 'live'], [{ ...launcher, ownerKey: 'invalid' }, 'live'],
    [{ ...launcher, ownerKey: undefined, version: undefined }, 'live'], [{ ...launcher, pid: io.pid }, 'live'],
    [launcher, 'dead'], [launcher, 'unknown'],
  ]) {
    io.pidStatus = () => pid;
    const raw = JSON.stringify(record);
    await writeFile(io.stateFile, raw);
    await assert.rejects(runStatus(io));
    assert.deepEqual(calls, []);
    assert.equal(await readFile(io.stateFile, 'utf8'), raw);
  }
});

test('status with a live PID but no valid ownership proof sends nothing to the bridge', async t => {
  const { io, calls } = await statusFixture(t);
  io.connect = () => {
    const [client, server] = duplexPair();
    server.end('unverified\n');
    return client;
  };
  await assert.rejects(runStatus(io));
  assert.deepEqual(calls, []);
});

test('status refuses a valid health acknowledgment if the launch changed before it arrived', async t => {
  const { io, calls } = await statusFixture(t, file => writeFile(file, JSON.stringify({ ...launcher, startedAt: 101 })));
  await assert.rejects(runStatus(io), /ownership/);
  assert.deepEqual(calls, ['health']);
});

test('status stops when the descriptor changes during the first response', async t => {
  const { io, calls } = await statusFixture(t);
  const fetch = io.fetch;
  io.fetch = async (...args) => {
    const response = await fetch(...args);
    await writeFile(io.stateFile, JSON.stringify({ ...launcher, startedAt: 101 }));
    return response;
  };
  await assert.rejects(runStatus(io));
  assert.deepEqual(calls, ['health', 'capabilities']);
});

test('shot, eval and turn reject ambiguous discovery; legacy eval still prints JSON', async t => {
  const dir = await scratch(t);
  const other = { ...loopback, url: page.url };
  for (const args of [['eval', '1'], ['shot', 'out.png'], ['turn', 'snapshot']]) {
    const result = cli(dir, args, [page, other]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Expected one VRCCM page/);
    assert.equal(result.stdout, '');
  }
  const result = cli(dir, ['eval', '1', '+', '2'], [loopback]);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout), '1 + 2');
});

test('shot accepts cwd-relative and absolute PNG destinations and can replace a previous capture', async t => {
  const dir = await scratch(t);
  await mkdir(join(dir, 'my shots'));
  const otherPng = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
  for (const [path, image] of [['out.png', png], ['out.png', otherPng], [join(dir, 'my shots', 'after.1.PNG'), png]]) {
    const result = cli(dir, ['shot', path], [page], image);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), `wrote ${path}`);
    assert.deepEqual(await readFile(resolve(dir, path)), Buffer.from(image, 'base64'));
  }
  const denied = cli(dir, ['turn', 'snapshot', '--shot', 'out.png'], null);
  assert.match(denied.stderr, /artifacts\/inspect/);
});

test('shot can still create its documented artifacts/inspect destination', async t => {
  const dir = await scratch(t);
  const path = 'artifacts/inspect/view.png';
  const result = cli(dir, ['shot', path]);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(await readFile(join(dir, path)), Buffer.from(png, 'base64'));
});

test('shot does not overwrite a destination changed while capturing', async t => {
  const dir = await scratch(t);
  const file = join(dir, 'out.png');
  await writeFile(file, Buffer.from(png, 'base64'));
  const result = cli(dir, ['shot', 'out.png'], [page], png, true);
  assert.equal(result.status, 1);
  assert.equal(await readFile(file, 'utf8'), 'changed');
});

test('shot rejects non-images, hard links and redirected directories before discovery', async t => {
  const dir = await scratch(t);
  await writeFile(join(dir, 'notes.png'), 'sentinel');
  await writeFile(join(dir, 'original.png'), Buffer.from(png, 'base64'));
  await link(join(dir, 'original.png'), join(dir, 'alias.png'));
  await mkdir(join(dir, 'real', 'nested'), { recursive: true });
  await symlink(join(dir, 'real'), join(dir, 'redirect'), 'junction');
  for (const path of ['notes.png', 'alias.png', 'redirect/nested/file.png', 'out.txt', 'out.png:other.png', 'NUL.png']) {
    const result = cli(dir, ['shot', path], null);
    assert.equal(result.status, 1, path);
    assert.doesNotMatch(result.stderr, /DevTools unavailable/);
  }
  assert.equal(await readFile(join(dir, 'notes.png'), 'utf8'), 'sentinel');
  assert.deepEqual(await readFile(join(dir, 'original.png')), Buffer.from(png, 'base64'));
});
