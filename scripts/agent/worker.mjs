import { createServer } from 'node:net';
import { once } from 'node:events';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { endpoint, frame, newOwner, nonce, revision, sessionFile, sign } from './session.mjs';
import { createRenderer } from './browser.mjs';
import { canonicalRecipe } from './workspace.mjs';
import { verify } from './run.mjs';
import { exitFor } from './report.mjs';
import { UsageError } from './registry.mjs';

async function serve({ idleMs }) {
  if (!Number.isInteger(idleMs) || idleMs < 100 || idleMs > 300000) throw new Error();
  const root = process.cwd();
  const file = await sessionFile(root);
  const record = await newOwner(root);
  const renderer = createRenderer();
  let timer, active, stopping, idleSince = Date.now(), used = false;
  const sockets = new Set();
  const server = createServer(socket => {
    sockets.add(socket);
    socket.once('close', () => sockets.delete(socket));
    socket.on('error', () => {});
    handle(socket).catch(() => socket.destroy());
  });
  server.maxConnections = 8;

  function shutdown(replySocket) {
    // Stop accepting work before yielding. The accepted stop socket must remain
    // open for the acknowledgement, so don't wait for server.close's callback.
    stopping ??= (async () => {
      clearTimeout(timer);
      server.close();
      for (const socket of sockets) if (socket !== replySocket) socket.destroy();
      if (active) {
        active.controller.abort();
        await active.done.promise;
      }
      await renderer.close();
      const stored = await readFile(file, 'utf8').catch(() => null);
      if (stored === JSON.stringify(record)) await rm(file, { force:true });
      if (process.connected) process.disconnect();
    })();
    return stopping;
  }
  function terminate() {
    shutdown().catch(() => { process.exitCode = 2; });
  }
  function expire() {
    idleSince = Date.now();
    timer = setTimeout(terminate, idleMs);
  }
  async function perform(message, socket) {
    if (stopping) throw new UsageError('Worker stopping');
    if (message.kind === 'health') return { state:'ready', busy:Boolean(active), idleMs:active ? 0 : Date.now() - idleSince };
    if (active) throw new UsageError('Worker busy');
    if (message.kind === 'stop') {
      await shutdown(socket);
      return { state:'stopped' };
    }
    if (message.kind !== 'run' || Object.keys(message).some(k => !['kind','expected','previous','recipe'].includes(k)) ||
        !/^[0-9a-f]{64}$/.test(message.expected) || message.previous !== undefined && !/^[0-9a-f]{64}$/.test(message.previous)) {
      throw new UsageError('Invalid request');
    }
    const recipe = canonicalRecipe(message.recipe);
    if (recipe.backend === 'rust') throw new UsageError('Rust verification is cold only');
    clearTimeout(timer);
    const controller = new AbortController();
    const done = Promise.withResolvers();
    active = { controller, done };
    const cancel = () => controller.abort();
    socket.once('close', cancel);
    let retire = false;
    try {
      if (socket.destroyed) throw new UsageError('Client disconnected');
      if (record.revision !== await revision(root) || used && !renderer.connected()) {
        retire = true;
        throw new UsageError('Stale worker; request a new session');
      }
      const result = await verify(root, recipe, { browser:renderer.use, signal:controller.signal, previous:message.previous,
        expected:message.expected, mode:used ? 'warm' : 'cold' });
      used = exitFor(result.checks) === 0;
      if (!used) await renderer.close();
      return result;
    } catch (error) {
      used = false;
      await renderer.close();
      throw error;
    } finally {
      socket.off('close', cancel);
      active = null;
      done.resolve();
      if (retire) await shutdown(socket);
      else if (!stopping) expire();
    }
  }
  async function handle(socket) {
    const challenge = nonce();
    socket.write(JSON.stringify({ challenge, proof:sign(record, 'worker', challenge) }) + '\n');
    const { token, message, proof } = await frame(socket, 4096, 2500);
    if (proof !== sign(record, 'client', challenge, token, message)) return socket.destroy();
    let result;
    try { result = await perform(message, socket); }
    catch (error) { result = { error:error instanceof UsageError ? error.message : 'Worker run blocked or stale. Check doctor.' }; }
    if (!socket.destroyed) socket.end(JSON.stringify({ result, mac:sign(record, 'result', token, result) }) + '\n');
  }
  server.listen(endpoint(record));
  await once(server, 'listening');
  try {
    await writeFile(file, JSON.stringify(record), { flag:'wx', mode:0o600 });
    process.send({ ready:true, instance:record.instance });
    expire();
    process.once('SIGINT', terminate);
    process.once('SIGTERM', terminate);
  } catch (error) {
    await shutdown();
    throw error;
  }
}

if (process.send) process.once('message', options => {
  serve(options).catch(() => { if (process.connected) process.send({ ready:false }); });
});
