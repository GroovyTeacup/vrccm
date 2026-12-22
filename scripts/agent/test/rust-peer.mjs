import { createInterface } from 'node:readline';
import { existsSync, writeFileSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const mode = process.argv[2];
if (mode === 'empty') process.exit(0);
if (mode === 'build-tree') {
  const leaf = spawn(process.execPath, [fileURLToPath(import.meta.url), 'build-leaf', process.argv[3]],
    { stdio: ['ignore', 'inherit', 'inherit'], windowsHide: true });
  leaf.unref();
  for (let i = 0; i < 200 && !existsSync(process.argv[3]); i++) {
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  process.exit(0);
}
if (mode === 'build-leaf') {
  writeFileSync(process.argv[3], String(process.pid));
  await new Promise(resolve => setTimeout(resolve, 10000));
  process.exit(0);
}
const lines = createInterface({ input: process.stdin });
for await (const line of lines) {
  const { version, nonce, kind, id } = JSON.parse(line);
  const send = (row, split = false) => {
    const text = JSON.stringify({ version, nonce, ...row });
    if (split) process.stderr.write(text.slice(0, 17));
    process.stderr.write((split ? text.slice(17) : text) + '\n');
  };
  if (kind === 'init') {
    writeFileSync('case.db', 'owned test file');
    if (mode === 'bad-nonce') { send({ kind: 'ready', nonce: 'bad' }); continue; }
    if (mode === 'bad-utf8') { process.stderr.write(Buffer.from([0xff, 10])); continue; }
    if (mode === 'oversized') { process.stderr.write(' '.repeat(1024 * 1024 + 1)); continue; }
    if (mode === 'bad-json') { process.stderr.write('not json\n'); continue; }
    send({ kind: 'ready', commands: ['worlds_search'], substitutions: [], initialFavorites: [],
      ...(mode === 'extra-key' ? { extra: true } : {}) }, true);
  } else if (kind === 'invoke') {
    if (mode === 'missing') process.exit(0);
    if (mode === 'hung') continue;
    if (mode === 'truncated') { process.stderr.write('{"kind":'); break; }
    send({ kind: 'result', id, ok: true, value: id }, true);
    if (mode === 'duplicate') send({ kind: 'result', id, ok: true, value: id });
  } else if (kind === 'finish') {
    send({ kind: 'done', processed: id, rejected: 0 });
    if (mode === 'extra-frame') send({ kind: 'done', processed: id, rejected: 0 });
    if (mode === 'stalled-exit') { await new Promise(resolve => setTimeout(resolve, 30000)); }
    break;
  }
}
