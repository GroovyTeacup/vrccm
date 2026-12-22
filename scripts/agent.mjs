#!/usr/bin/env node
import { fileURLToPath } from 'node:url';
import { describe, entries, makeRecipe, rustMode, UsageError, validate } from './agent/registry.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const args = process.argv.slice(2);
const json = args.includes('--json');
if (json) args.splice(args.indexOf('--json'), 1);
function print(value, text) {
  console.log(json ? JSON.stringify(value) : text);
}

try {
  const warm = args.includes('--warm');
  const mode = warm ? '--warm' : '--cold';
  if (args.includes(mode)) {
    if (!['verify', 'rerun'].includes(args[0]) || args.filter(a => a === '--warm' || a === '--cold').length !== 1) {
      throw new UsageError('Choose --warm or --cold for verify or rerun');
    }
    args.splice(args.indexOf(mode), 1);
  }
  const rust = args.includes('--rust');
  if (rust) {
    if (args[0] !== 'verify' || args.filter(arg => arg === '--rust').length !== 1) {
      throw new UsageError('Use --rust once, with verify');
    }
    args.splice(args.indexOf('--rust'), 1);
  }
  const shots = args[0] === 'verify' && args.includes('--shots');
  if (shots) args.splice(args.indexOf('--shots'), 1);
  const at = args.indexOf('--preset');
  let preset = 'desktop';
  if (at >= 0) {
    if (!['verify', 'probe'].includes(args[0]) || !args[at + 1]) throw new UsageError('Expected --preset desktop|compact');
    preset = args.splice(at, 2)[1];
  }
  const [command = 'help', id, ...extra] = args;
  if (extra.length !== (command === 'probe' ? 1 : 0)) throw new UsageError('Unexpected arguments. Run node scripts/agent.mjs help');
  if (command === 'help' && !id) {
    const usage = 'node scripts/agent.mjs help | list | context <feature> | doctor | stop | verify <feature-or-case> [--rust] [--shots] [--preset desktop|compact] [--warm|--cold] | probe <case> @file|- [--preset desktop|compact] | rerun [run-id] [--warm|--cold] [--json]';
    print({ usage }, usage);
  } else if (command === 'list' && !id) {
    validate(root);
    const features = entries.map(({ id, cases }) => ({ id, cases, rust: rustMode(id) }));
    print(features, features.map(f => `${f.id}: ${f.cases.join(', ')}${f.rust ? ` (Rust ${f.rust})` : ''}`).join('\n'));
  } else if (command === 'context' && id) {
    const card = describe(root, id);
    print(card, [card.summary, ...card.entryPoints.map(e => `${e.path}:${e.line} ${e.symbol}`),
      ...card.invariants, `Checks: ${card.checks.join(', ')}`, `Not checked: ${card.notChecked.join(', ')}`, card.command,
            ...(card.rust && card.rust.command !== card.command ? [card.rust.command] : [])].join('\n'));
  } else if (command === 'doctor' && !id) {
    const { doctor } = await import('./agent/session.mjs');
    const result = await doctor(root);
    const missing = Object.keys(result.checks).filter(key => !result.checks[key]);
    print(result, `${result.ready ? 'Ready' : `Blocked: ${missing.join(', ')}`} | worker: ${result.session.state}${result.session.busy ? ' (busy)' : ''}${result.session.compatible ? '' : ' (incompatible)'}${result.hint ? `\n${result.hint}` : ''}`);
    if (!result.ready) process.exitCode = 2;
  } else if (command === 'stop' && !id) {
    const { stop } = await import('./agent/session.mjs');
    const result = await stop(root);
    print(result, `Worker: ${result.state}`);
  } else if (command === 'probe') {
    const { probe, readRequest } = await import('./agent/probe.mjs');
    const request = await readRequest(root, id, extra[0]);
    const result = await probe(root, makeRecipe(id, false, preset), request);
    console.log(JSON.stringify(result));
    process.exitCode = result.status === 'observed' ? 0 : result.status === 'fail' ? 1 : 2;
  } else if ((command === 'verify' && id) || command === 'rerun') {
    const prior = command === 'rerun' ? await (await import('./agent/workspace.mjs')).loadRecord(root, id) : null;
    const recipe = prior?.recipe ?? makeRecipe(id, shots, preset, rust);
        if (warm && recipe.backend === 'rust') throw new UsageError('Rust verification is cold only');
    const verify = warm ? (await import('./agent/session.mjs')).warmVerify : (await import('./agent/run.mjs')).verify;
    const { exitFor, format } = await import('./agent/report.mjs');
    const result = await verify(root, recipe, { previous: prior?.fingerprint });
    console.log(format(result, json));
    process.exitCode = exitFor(result.checks);
  } else throw new UsageError('Invalid arguments. Run node scripts/agent.mjs help');
} catch (error) {
  const message = error instanceof UsageError ? error.message : 'Cannot read project inputs or write verification artifacts';
  print({ error: message }, message);
  process.exitCode = 2;
}
