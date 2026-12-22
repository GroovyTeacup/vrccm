import { createServer } from 'node:http';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withDeadline } from './deadline.mjs';
import { tmpdir } from 'node:os';
import { chromium } from 'playwright';
import { createServer as createVite } from 'vite';
import react from '@vitejs/plugin-react';
import { gallery } from './fixtures/gallery.mjs';
import { childEnv } from './workspace.mjs';

import { commands, installFixture, reply } from './fixtures/ipc.mjs';
const VITE_ENV = fileURLToPath(new URL('./dist/client/env.mjs', import.meta.resolve('vite/package.json')));

export function allowedRequest(origin, url, method, cacheDir) {
  const parsed = new URL(url);
  const { origin: host, pathname } = parsed;
  if (method !== 'GET' || origin !== host) return false;
  let decodedPath;
  try { decodedPath = decodeURIComponent(pathname); } catch { return false; }
  if (decodedPath.includes('\\') || decodedPath.split('/').includes('..')) return false;
  if (decodedPath.startsWith('/@fs/')) {
    const normalize = path => process.platform === 'win32' ? path.replaceAll('\\', '/').toLowerCase() : path;
    const file = normalize(decodedPath.slice(5));
    if (file === normalize(VITE_ENV)) return true;
    if (!cacheDir) return false;
    const prefix = `${normalize(cacheDir)}/deps/`;
    return file.startsWith(prefix) && /^[\w@.-]+\.js$/.test(file.slice(prefix.length));
  }
  return ['/', '/index.html', '/@vite/client', '/@vite/env', '/@react-refresh', '/node_modules/vite/dist/client/env.mjs'].includes(decodedPath) ||
    /^\/src\/[\w/.-]+\.(?:tsx?|css)$/.test(decodedPath);
}

// Draw once without network access. Subsequent cases reuse only the PNG bytes.
async function renderMedia(browser, media) {
  const page = await browser.newPage();
  try {
    const encoded = await page.evaluate(items => {
      const canvas = document.createElement('canvas');
      const ctx = canvas.getContext('2d');
      return Object.entries(items).map(([key, { width, height, color }]) => {
        canvas.width = width;
        canvas.height = height;
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, width, height);
        ctx.fillStyle = '#ffffff30';
        ctx.fillRect(width / 8, height / 8, width / 4, height / 4);
        return [key, canvas.toDataURL('image/png').split(',')[1]];
      });
    }, media);
    return new Map(encoded.map(([key, value]) => [key, Buffer.from(value, 'base64')]));
  } finally {
    await page.close();
  }
}

function monitor(data, respond, { admitted = commands, observe } = {}) {
  let sequence = 0;
  const events = [], pending = new Map(), violations = [];
  function violate(kind) {
    if (violations.length < 12) violations.push(kind);
  }
  async function invoke(cmd, args) {
    const start = performance.now();
    const event = { seq: ++sequence, cmd: admitted.has(cmd) ? cmd : 'unknown' };
    const world = data.worlds.find(w => w.id === (args?.worldId ?? args?.query?.worldId ?? args?.id));
    const picture = data.pictures.find(p => p.path === args?.path);
    if (world) event.world = world.name;
    if (picture) event.picture = picture.fileName.slice(0, 4);
    events.push(event);
    if (events.length > 100) events.shift();
    pending.set(event.seq, event);
    try {
      if (!admitted.has(cmd)) {
        if (observe) violate('admission:unknown');
        throw new Error('Unknown command');
      }
      const value = await respond(data, cmd, args);
      if (observe) observe(event, args, value);
      if (Array.isArray(value)) event.count = value.length;
      if (!observe && data.tagged && (cmd === 'worlds_search' || cmd === 'tags_summary')) {
        event.tags = args.query.tags.map(name => ['Film', 'Quiet'].includes(name) ? name : 'unknown').slice(0, 2);
      }
      return value;
    } catch {
      violate(`${observe ? 'adapter' : 'ipc'}:${event.cmd}`);
      throw new Error('Fixture command rejected');
    } finally {
      event.ms = Math.round(performance.now() - start);
      pending.delete(event.seq);
    }
  }
  return { events, pending, violations, invoke, violate };
}

export async function withPage({ browser, origin, images, vite, key, cacheDir }, recipe, fn, signal, { respond, admitted, observe, onFailure, externalPicture = false } = {}) {
  const started = performance.now();
  if (recipe.backend === 'rust' && (!respond || !admitted)) throw new Error('Missing Rust fixture binding');
  const ledger = monitor(gallery(recipe.fixture), respond ?? reply, { admitted, observe });
  let page, context;
  // Closing a context does not always settle an in-flight newPage(). Until
  // a page exists, close the owned browser to disconnect its pending calls.
  let closing;
  const cancel = () => { closing ??= (page ? context : browser).close().catch(() => {}); };
  signal.addEventListener('abort', cancel, { once:true });
  try {
    context = await browser.newContext({ viewport: recipe.viewport, deviceScaleFactor: recipe.scale,
      locale: recipe.locale, timezoneId: recipe.timezone, serviceWorkers: 'block' });
    signal.throwIfAborted();
    context.setDefaultTimeout(5000);
    await context.exposeFunction('fixtureInvoke', ledger.invoke);
    await context.addInitScript(installFixture, { origin, mediaKeys: [...images.keys()], externalPicture });
    await context.routeWebSocket('**/*', socket => {
      const url = new URL(socket.url());
      // Vite 6 still injects a middleware client with HMR disabled. A local
      // mock accepts its handshake; no socket ever connects to a server.
      if (url.hostname === '127.0.0.1' && url.pathname === '/' && vite.config.webSocketToken &&
          url.searchParams.get('token') === vite.config.webSocketToken) return;
      ledger.violate('socket');
      return socket.close();
    });
    await context.route('**/*', route => {
      const request = route.request();
      const url = new URL(request.url());

      if (url.origin === origin && url.pathname.startsWith('/__fixture/') && request.method() === 'GET') {
        const body = images.get(url.pathname.slice('/__fixture/'.length));
        if (body) return route.fulfill({ contentType: 'image/png', body });
      }
      if (allowedRequest(origin, url, request.method(), cacheDir) && (!request.isNavigationRequest() || url.href === origin + '/')) {
        return route.continue({ headers: { ...request.headers(), 'x-vrccm-fixture': key } });
      }

      ledger.violate('network');
      return route.abort();
    });

    page = await context.newPage();
    signal.throwIfAborted();
    page.on('pageerror', () => ledger.violate('runtime'));
    page.on('console', message => { if (message.type() === 'error') ledger.violate('console'); });
    page.on('requestfailed', request => {
      if (request.failure()?.errorText !== 'net::ERR_ABORTED') ledger.violate('network');
    });

    context.on('page', popup => { ledger.violate('popup'); void popup.close().catch(() => {}); });
    await page.goto(origin, { waitUntil: 'domcontentloaded', timeout: 30000 });
    const value = await fn({ page, ledger, resetMs: performance.now() - started });
    if (ledger.violations.length) throw new Error(ledger.violations[0]);
    return value;
  } catch (error) {
    if (!signal.aborted && page && onFailure) return await onFailure({ page, ledger }, error);
    throw error;
  } finally {
    signal.removeEventListener('abort', cancel);
    if (closing) await closing;
    else await context?.close();
  }
}

async function startFrontend(root, signal) {
  const cacheDir = await mkdtemp(join(tmpdir(), 'vrccm-vite-'));
  const key = randomUUID();
  let vite, server, origin;
  async function close() {
    const closing = server?.listening ? new Promise(resolve => server.close(resolve)) : null;
    server?.closeAllConnections();
    try { await Promise.all([closing, vite?.close()]); }
    finally { await rm(cacheDir, { recursive: true, force: true, maxRetries: 3 }); }
  }
  try {
    vite = await createVite({ root, cacheDir, configFile: false, envFile: false, envPrefix: [],
      publicDir: false, plugins: [react()], logLevel: 'silent', optimizeDeps: { entries: ['index.html'] },
      server: { middlewareMode: true, watch: null, hmr: false, cors: false, fs: { strict: true, allow: [root, cacheDir] } } });
    signal.throwIfAborted();
    server = createServer((request, response) => {
      if (!origin || request.headers['x-vrccm-fixture'] !== key || request.headers.host !== new URL(origin).host ||
          !allowedRequest(origin, origin + request.url, request.method, cacheDir)) {
        response.writeHead(404).end();
        return;
      }


      vite.middlewares(request, response);
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening', { signal });
    origin = `http://127.0.0.1:${server.address().port}`;
    return { origin, vite, key, cacheDir, close };
  } catch (error) {
    await close();
    throw error;
  }
}

// One owner, never a shared page. Vite has no watcher in this harness, so
// reusing its module graph across revisions would silently test old code.
export function createRenderer() {
  let browser, images, frontend, revision;
  async function close() {
    const resources = [frontend?.close(), browser?.close()];
    browser = images = frontend = revision = undefined;
    await Promise.all(resources);
  }
  async function use(root, fn, signal, fingerprint) {
    await withDeadline(60000, signal, async startup => {
      startup.addEventListener('abort', () => { void browser?.close().catch(() => {}); }, { once:true });
      if (browser && !browser.isConnected()) throw new Error('Renderer disconnected');
      if (!browser) {
        browser = await chromium.launch({ headless:true, env:childEnv(), timeout:60000 });
        startup.throwIfAborted();
        images = await renderMedia(browser, gallery().media);
      }
      if (!frontend || !fingerprint || revision !== fingerprint) {
        await frontend?.close();
        frontend = undefined;
        startup.throwIfAborted();
        frontend = await startFrontend(root, startup);
        revision = fingerprint;
      }
    });
    const resources = { browser, images, ...frontend };
    return fn({ origin: frontend.origin, version: browser.version(),
      withPage: (recipe, action, options) => withDeadline(30000, signal,
        deadline => withPage(resources, recipe, action, deadline, options)) });
  }
  return { use, close, connected: () => Boolean(browser?.isConnected()) };
}

export async function withBrowser(root, fn, signal) {
  const renderer = createRenderer();
  try { return await renderer.use(root, fn, signal); }
  finally { await renderer.close(); }
}
