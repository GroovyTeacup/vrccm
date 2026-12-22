#!/usr/bin/env node
/** Inspect an already-running VRCCM development WebView2 window.
 * `turn` observes the real app, not a fixture or a regression verdict.
 */
import { closeSync, constants, existsSync, fstatSync, ftruncateSync, lstatSync, mkdirSync, openSync,
  readSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { current, recorded, request, root, runtime } from './dev-lifecycle.mjs';
const usage = 'Usage: node scripts/inspect.mjs turn snapshot|back [--shot artifacts/inspect/<name>.png]\n' +
  '       node scripts/inspect.mjs eval <js> | shot <file.png> | status\n' +
  'turn observes the current dev window, never starts it. Screenshots may contain personal data; keep them local.';
const loopbacks = ['127.0.0.1', 'localhost', '[::1]'];

export function selectDebugPage(targets, strict = true) {
  const matches = Array.isArray(targets) ? targets.filter(target => {
    try {
      const url = new URL(target.url);
      return target.type === 'page' && url.protocol === 'http:' && loopbacks.includes(url.hostname) && url.port === '1420' &&
        !url.username && !url.password;
    } catch { return false; }
  }) : [];
  // Legacy commands allow loopback aliases, not a choice between multiple pages.
  if (matches.length !== 1 || (strict && new URL(matches[0].url).origin !== 'http://localhost:1420')) {
    throw new Error('Expected one VRCCM page on :1420. Use an already-running development window.');
  }
  const { id, webSocketDebuggerUrl } = matches[0];
  const hosts = strict ? ['127.0.0.1'] : loopbacks;
  if (typeof id !== 'string' || !/^[\w-]+$/.test(id) ||
      !hosts.some(host => webSocketDebuggerUrl === `ws://${host}:9222/devtools/page/${id}`)) {
    throw new Error('Invalid local DevTools address');
  }
  return webSocketDebuggerUrl;
}

export async function connect({ timeoutMs = 4000, fetchTarget = fetch, Socket = WebSocket, strict = true } = {}) {
  let targets;
  try {
    const response = await fetchTarget('http://127.0.0.1:9222/json', { redirect: 'error', signal: AbortSignal.timeout(timeoutMs) });
    if (!response.ok) throw new Error();
    targets = await response.json();
  } catch { throw new Error('DevTools unavailable on :9222; start the development window yourself.'); }
  const ws = new Socket(selectDebugPage(targets, strict));
  let nextId = 0, closed = false;
  const pending = new Map(), listeners = new Set();
  const opening = Promise.withResolvers();
  const fail = reason => {
    if (closed) return;
    closed = true;
    opening.reject(new Error(reason));
    for (const { reject, timer } of pending.values()) {
      clearTimeout(timer);
      reject(new Error(reason));
    }
    pending.clear();
    listeners.clear();
    ws.close();
  };
  ws.addEventListener('open', () => opening.resolve(), { once: true });
  ws.addEventListener('error', () => fail('DevTools connection failed'));
  ws.addEventListener('close', () => fail('DevTools connection closed'));
  ws.addEventListener('message', event => {
    let message;
    try { message = JSON.parse(event.data); }
    catch { fail('Invalid DevTools response'); return; }
    if (!message || typeof message !== 'object' || Array.isArray(message)) { fail('Invalid DevTools response'); return; }
    if (typeof message.method === 'string') {
      for (const listener of listeners) listener(message.method, message.params);
    }
    const call = pending.get(message.id);
    if (!call) return;
    pending.delete(message.id);
    clearTimeout(call.timer);
    if (message.error) call.reject(new Error(`${call.method} failed`));
    else call.resolve(message.result);
  });
  const timer = setTimeout(() => fail('DevTools connection timed out'), timeoutMs);
  try { await opening.promise; } finally { clearTimeout(timer); }
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    if (closed) { reject(new Error('DevTools connection closed')); return; }
    const id = ++nextId;
    const timer = setTimeout(() => fail(`${method} timed out`), timeoutMs);
    pending.set(id, { method, resolve, reject, timer });
    try { ws.send(JSON.stringify({ id, method, params })); }
    catch { fail('DevTools send failed'); }
  });
  return {
    send,
    async evaluate(expression) {
      const result = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
      if (result.exceptionDetails) throw new Error('Page evaluation failed');
      return result.result?.value;
    },
    onEvent(callback) { listeners.add(callback); return () => listeners.delete(callback); },
    close: () => fail('DevTools connection closed'),
  };
}

// Serialized into the existing app page. Never emit DOM text, IDs or paths.
function observe() {
  const origin = new URL(location.origin);
  if (window.isTauri !== true || !window.__TAURI_INTERNALS__ || origin.origin !== 'http://localhost:1420') return null;
  const rail = [...document.querySelectorAll('nav[aria-label="Sections"] [aria-pressed="true"]')];
  const views = [...document.querySelectorAll('.view:not([hidden])')];
  const buttons = [...document.querySelectorAll('[role="navigation"][aria-label="Browsing history"] button[aria-label="Back"]')];
  const label = rail[0]?.getAttribute('aria-label');
  if (rail.length !== 1 || views.length !== 1 || !['Worlds', 'Pictures', 'Settings'].includes(label) || !buttons.length) return null;
  const section = label.toLowerCase(), view = views[0];
  const visible = el => Boolean(el?.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }));
  const button = buttons.length === 1 ? buttons[0] : null;
  const r = button?.getBoundingClientRect();
  let point = null;
  if (visible(button) && !button.matches(':disabled,[aria-disabled="true"]') && r.width > 0 && r.height > 0 &&
      r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight) {
    const x = (r.left + r.right) / 2, y = (r.top + r.bottom) / 2;
    if (button.contains(document.elementFromPoint(x, y))) point = { x, y };
  }
  const drawer = section === 'worlds' ? view.querySelector('.drawer:not(.closing)') : null;
  const worldDrawerOpen = visible(drawer);
  let worlds = null;
  if (section === 'worlds') {
    const list = view.querySelector('.library .list');
    if (list) {
      const box = list.getBoundingClientRect();
      const top = box.top + list.clientTop, left = box.left + list.clientLeft;
      const overlay = worldDrawerOpen && !drawer.matches('.pinned') ? drawer.getBoundingClientRect() : null;
      const cards = [...list.querySelectorAll('[data-world-id]')].filter(visible).map(el => ({ el, r: el.getBoundingClientRect() }))
        .filter(({ r }) => {
          // Only the fragment inside both viewports can peek out from behind the drawer.
          const x1 = Math.max(0, left, r.left), x2 = Math.min(innerWidth, left + list.clientWidth, r.right);
          const y1 = Math.max(0, top, r.top), y2 = Math.min(innerHeight, top + list.clientHeight, r.bottom);
          return x1 < x2 && y1 < y2 && (!overlay || x1 < overlay.left || x2 > overlay.right || y1 < overlay.top || y2 > overlay.bottom);
        })
        .sort((a, b) => a.r.top - b.r.top || a.r.left - b.r.left);
      worlds = { scrollTop: list.scrollTop, selectedVisible: cards.some(({ el }) => el.matches('.selected')),
        topRowOffset: cards.length ? Math.round((cards[0].r.top - top) * 100) / 100 : null };
    }
  }
  return { point, state: { section, backEnabled: Boolean(point), worldDrawerOpen,
    pictureViewerOpen: section === 'pictures' && visible(view.querySelector('.picture-stage[role="dialog"]')), worlds } };
}

export async function runTurn(session, action, capture) {
  if (!['snapshot', 'back'].includes(action)) throw new Error(usage);
  await session.send('Runtime.enable');
  let exceptions = 0, invalidated = false;
  const unsubscribe = session.onEvent(method => {
    if (method === 'Runtime.exceptionThrown') exceptions++;
    if (['Runtime.executionContextsCleared', 'Runtime.executionContextDestroyed'].includes(method)) invalidated = true;
  });
  let inputStarted = false;
  const read = async () => {
    const result = await session.evaluate(`(${observe})()`);
    if (invalidated) throw new Error('The inspected document changed');
    if (!result?.state) throw new Error('Expected the real VRCCM development window');
    const s = result.state;
    const flags = ['backEnabled', 'worldDrawerOpen', 'pictureViewerOpen'];
    if (!['worlds', 'pictures', 'settings'].includes(s.section) || flags.some(k => typeof s[k] !== 'boolean')) throw new Error('Invalid page observation');
    let worlds = null;
    if (s.worlds !== null) {
      if (s.section !== 'worlds' || !Number.isFinite(s.worlds?.scrollTop) || typeof s.worlds.selectedVisible !== 'boolean' ||
          !(s.worlds.topRowOffset === null || Number.isFinite(s.worlds.topRowOffset))) throw new Error('Invalid scroll observation');
      worlds = { scrollTop: s.worlds.scrollTop, selectedVisible: s.worlds.selectedVisible, topRowOffset: s.worlds.topRowOffset };
    }
    const p = result.point;
    if (p !== null && (!Number.isFinite(p?.x) || !Number.isFinite(p?.y) || p.x < 0 || p.y < 0)) throw new Error('Invalid input target');
    return { point: p && { x: p.x, y: p.y }, state: { section: s.section, backEnabled: s.backEnabled,
      worldDrawerOpen: s.worldDrawerOpen, pictureViewerOpen: s.pictureViewerOpen, worlds } };
  };
  try {
    const initial = await read();
    let after = initial.state;
    let paintObserved;
    if (action === 'back') {
      if (!initial.point || !initial.state.backEnabled) throw new Error('Back is not uniquely visible and actionable');
      inputStarted = true;
      const click = { ...initial.point, button: 'left', clickCount: 1 };
      await session.send('Input.dispatchMouseEvent', { ...click, type: 'mousePressed', buttons: 1 });
      if (invalidated) throw new Error('The inspected document changed during input');
      await session.send('Input.dispatchMouseEvent', { ...click, type: 'mouseReleased', buttons: 0 });
      paintObserved = await session.evaluate('new Promise(resolve => { const timer = setTimeout(() => resolve(false), 500); requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(timer); resolve(true); })); })');
      after = (await read()).state;
    }
    const screenshot = capture ? await capture(session) : undefined;
    return { action, before: action === 'back' ? initial.state : null, after, exceptions,
      ...(action === 'back' ? { paintObserved: paintObserved === true } : {}), ...(screenshot ? { screenshot } : {}) };
  } catch (error) {
    if (inputStarted) throw new Error(`Back input may have been applied; do not retry blindly. ${error.message}`);
    throw error;
  } finally { unsubscribe(); }
}

const pngHeader = Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'); // Signature and IHDR
const pngEnd = Buffer.from('0000000049454e44ae426082', 'hex'); // IEND

async function capturePng(session) {
  const shot = await session.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
  const bytes = Buffer.from(shot.data, 'base64');
  if (!bytes.subarray(0, pngHeader.length).equals(pngHeader) || !bytes.subarray(-pngEnd.length).equals(pngEnd)) {
    throw new Error('Screenshot was not a PNG');
  }
  return bytes;
}

function checkDirectory(dir, create = false) {
  if (create && !existsSync(dir)) mkdirSync(dir);
  const info = lstatSync(dir, { bigint: true });
  if (!info.isDirectory() || info.isSymbolicLink() || relative(dir, realpathSync(dir))) throw new Error('Unsafe screenshot directory');
  return info;
}

const sameFile = (a, b) => a.dev === b.dev && a.ino === b.ino;

// Legacy shot can refresh an existing PNG. Check before discovery and again on
// the actual write descriptor, without truncating or following a replacement.
function checkOrReplacePng(file, original, bytes) {
  const entry = lstatSync(file, { bigint: true });
  if (!entry.isFile() || entry.nlink !== 1n || !sameFile(original, entry) || relative(file, realpathSync(file))) {
    throw new Error('Unsafe screenshot file');
  }
  const fd = openSync(file, constants.O_RDWR | (constants.O_NOFOLLOW ?? 0));
  try {
    const info = fstatSync(fd, { bigint: true });
    const matches = (pattern, position) => {
      const buffer = Buffer.alloc(pattern.length);
      return readSync(fd, buffer, 0, buffer.length, position) === buffer.length && buffer.equals(pattern);
    };
    // On Windows lstat can report dev=0 while fstat supplies the volume ID.
    const sameVolume = entry.dev === info.dev || (process.platform === 'win32' && entry.dev === 0n);
    if (!sameVolume || original.ino !== info.ino || original.birthtimeNs !== info.birthtimeNs || info.nlink !== 1n ||
        info.mtimeNs !== original.mtimeNs || info.size !== original.size || info.size < 57n ||
        !matches(pngHeader, 0) || !matches(pngEnd, info.size - BigInt(pngEnd.length))) {
      throw new Error('Refusing to replace a changed or non-PNG file');
    }
    if (bytes) {
      writeFileSync(fd, bytes);
      ftruncateSync(fd, bytes.length);
    }
  } finally { closeSync(fd); }
}

function prepareLegacyScreenshot(path) {
  const file = resolve(path);
  if (!/\.png$/i.test(path) || /^[\\/]{2}/.test(file) || /:/.test(file.replace(/^[a-z]:[\\/]/i, '')) ||
      /(?:^|[\\/])(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]) *(?:\.|[\\/]|$)/i.test(file)) {
    throw new Error('Expected a local screenshot path ending in .png');
  }
  // Only the inspector's own output folders have ever been created implicitly.
  const create = dirname(file) === resolve('artifacts', 'inspect');
  if (create) checkDirectory(dirname(dirname(file)), true);
  const parent = checkDirectory(dirname(file), create);
  const original = lstatSync(file, { bigint: true, throwIfNoEntry: false });
  if (original) checkOrReplacePng(file, original);
  return async session => {
    const bytes = await capturePng(session);
    if (!sameFile(parent, checkDirectory(dirname(file)))) throw new Error('Screenshot directory changed');
    if (original) checkOrReplacePng(file, original, bytes);
    else writeFileSync(file, bytes, { flag: 'wx' });
    return path;
  };
}

export function prepareScreenshot(project, path) {
  const normalized = path?.replaceAll('\\', '/');
  if (!/^artifacts\/inspect\/[A-Za-z0-9][A-Za-z0-9_-]{0,80}\.png$/.test(normalized ?? '') ||
      /^(con|prn|aux|nul|com[1-9]|lpt[1-9])\.png$/i.test(normalized.split('/').at(-1))) {
    throw new Error('Screenshot path must be artifacts/inspect/<name>.png');
  }
  const base = realpathSync(project), parent = join(base, 'artifacts', 'inspect');

  const ancestor = checkDirectory(dirname(parent), true);
  const identity = checkDirectory(parent, true);
  const file = join(parent, normalized.split('/').at(-1));
  if (existsSync(file)) throw new Error('Screenshot already exists');
  return async session => {
    const bytes = await capturePng(session);
    if (!sameFile(ancestor, checkDirectory(dirname(parent))) || !sameFile(identity, checkDirectory(parent))) {
      throw new Error('Screenshot directory changed');
    }
    try { writeFileSync(file, bytes, { flag: 'wx' }); }
    catch { throw new Error('Screenshot could not be saved exclusively'); }
    return normalized;
  };
}

export async function runStatus(io) {
  // Lifecycle inspect() can retire stale records; status must never mutate them.
  const state = recorded(io);
  if (!state) throw new Error('No development bridge state. Start the app with npm run dev:up first.');
  const stillLive = () => current(io, state) && io.pidStatus(state.pid) === 'live';
  const invoke = async cmd => {
    if (!(await request(io, state, 'health')) || !stillLive()) throw new Error('Cannot verify development launcher ownership');
    const response = await io.fetch(`http://127.0.0.1:${state.port}/invoke`, {
      method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${state.token}` },
      body: JSON.stringify({ cmd, args: {} }), signal: AbortSignal.timeout(4000), redirect: 'error',
    });
    if (!response.ok) throw new Error(`bridge ${response.status}`);
    const body = await response.json();
    if (!stillLive()) throw new Error('Development launcher changed during status');
    return body;
  };
  return { bridge: `up on :${state.port}`, capabilities: await invoke('capabilities'), pictures: await invoke('pictures_count') };
}

async function main([command, ...rest]) {
  if (command === 'status') {
    console.log(JSON.stringify(await runStatus(runtime()), null, 2));
    return;
  }
  let capture;
  if (command === 'turn') {
    if (!['snapshot', 'back'].includes(rest[0]) || (rest.length !== 1 && !(rest.length === 3 && rest[1] === '--shot'))) throw new Error(usage);
    if (rest.length === 3) capture = prepareScreenshot(root, rest[2]);
  } else if (command === 'shot') {
    if (rest.length !== 1) throw new Error(usage);
    capture = prepareLegacyScreenshot(rest[0]);
  } else if (command !== 'eval' || !rest.length) throw new Error(usage);
  const session = await connect({ strict: command === 'turn' });
  try {
    if (command === 'turn') console.log(JSON.stringify(await runTurn(session, rest[0], capture), null, 2));
    else if (command === 'eval') console.log(JSON.stringify(await session.evaluate(rest.join(' ')), null, 2));
    else {
      await new Promise(resolve => setTimeout(resolve, 800));
      const saved = await capture(session);
      console.log(`wrote ${saved}`);
    }
  } finally { session.close(); }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { await main(process.argv.slice(2)); }
  catch (error) { console.error(error.code ? 'Inspector I/O failed; check the local output or debugger connection.' : error.message); process.exitCode = 1; }
  // A non-cooperating debugger can keep Node's graceful WebSocket close alive.
  // Only the CLI owns this exit fallback; importing the inspector never exits.
  setTimeout(() => process.exit(process.exitCode ?? 0), 500).unref();
}
