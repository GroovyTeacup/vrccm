import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

import { entries } from '../registry.mjs';

const root = process.cwd();
function cli(...args) {
  return spawnSync(process.execPath, ['scripts/agent.mjs', ...args], { cwd:root, encoding:'utf8', timeout:10000, windowsHide:true });
}

test('documented commands return one JSON value and preserve the verification pointer', async () => {
  const prior = await readFile(join(root, 'artifacts/agent/last.json'), 'utf8').catch(() => null);
  for (const args of [['list','--json'], ['context','worlds.tags','--json'], ['doctor','--json']]) {
    const result = cli(...args);
    assert.ok([0,2].includes(result.status), result.stderr);
    const lines = result.stdout.trim().split(/\r?\n/).filter(Boolean);
    assert.equal(lines.length, 1, result.stdout);
    const value = JSON.parse(lines[0]);
    if (args[0] === 'list') {
      assert.deepEqual(value.map(f => f.id), entries.map(f => f.id));
      assert.equal(value.find(f => f.id === 'worlds.tags')?.rust, 'optional');
    }
    if (args[0] === 'context') {
      assert.deepEqual(value.checks, ['tags.filter']);
      assert.match(value.rust.command, /verify worlds.tags --rust/);
    }
    if (args[0] === 'doctor') assert.equal(typeof value.ready, 'boolean');
  }
  assert.equal(await readFile(join(root, 'artifacts/agent/last.json'), 'utf8').catch(() => null), prior);
});

test('doctor reports a missing browser with an explicit provisioning hint, never installs it', () => {
  const child = spawnSync(process.execPath, ['scripts/agent.mjs', 'doctor', '--json'], {
    cwd:root, encoding:'utf8', timeout:10000, windowsHide:true,
    env:{...process.env, PLAYWRIGHT_BROWSERS_PATH:join(root,'artifacts/agent/missing-browser-cache')},
  });
  assert.equal(child.status, 2);
  const result = JSON.parse(child.stdout);
  assert.equal(result.checks.chromium, false);
  assert.match(result.hint, /playwright install chromium/);
});

test('unsupported modes, conflicting flags and unknown targets fail with code 2', () => {
  for (const args of [['verify','worlds.drawer','--native'], ['verify','worlds.drawer','--warm','--cold'],
    ['verify','worlds.drawer','--rust'], ['verify','worlds.tags','--rust','--warm'],
    ['verify','worlds.tags','--rust','--rust'], ['rerun','--rust'],
    ['probe','tags.filter','@missing.json','--rust'], ['probe','worlds.drawer','@missing.json'],
    ['context','unknown'], ['verify','changed']]) {
    const result = cli(...args, '--json');
    assert.equal(result.status, 2, `${args}: ${result.stdout}`);
    assert.ok(JSON.parse(result.stdout).error);
  }
});
