import { relative } from 'node:path';
import { caseSeed } from './fixtures/gallery.mjs';
import { resolve, scenarios } from './registry.mjs';
import { evaluateCase } from './report.mjs';
import { buildHost, RustHostError, withHost } from './rust-process.mjs';
import { worldAlias } from './scenarios/evidence.mjs';

const elapsed = start => Math.round(performance.now() - start);


async function inspectFavorites(path) {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path, { readOnly: true });
  try { return db.prepare('SELECT id FROM worlds WHERE favorited = 1 ORDER BY id LIMIT 129').all().map(row => worldAlias(row.id)); }
  finally { db.close(); }
}
function check(id, layer, status, fields = {}) {
  return { id, layer, status, assertions: 0, evidence: [], durationMs: 0, ...fields };
}

export async function runRustCase(root, recipe, dir, withRuntime, signal, isStale, options = {}) {
  const [id] = resolve(recipe.selectionId).cases;
  const rustId = `${id}.rust`;
  const order = { started: [], finished: [] };
  const start = performance.now(), exercised = new Set();
  const timings = {};
  let browserMs = 0, ui, persistence, trace, scenario, blockedReason;
  const fields = {};
  const write = scenarios.get(id)?.verifiesFavorites === true;
  const persistenceId = `${id}.persistence`;
  const blocked = message => check(rustId, 'rust-fixture', 'blocked', { actual: message, expected: 'completed real Rust fixture' });
  try {
    if (await isStale()) throw new RustHostError('Source changed before Rust build');
    const build = await (options.build ?? buildHost)(root, signal);
    timings.buildMs = build.buildMs;
    if (await isStale()) throw new RustHostError('Source changed before browser verification');
    scenario = await scenarios.get(id).load();
    const result = await (options.host ?? withHost)(build, id, (options.seed ?? caseSeed)(recipe.fixture), signal, async host => {
      const begin = performance.now();
      order.started.push(id);
      try {
        await withRuntime(async runtime => {
          ui = await evaluateCase(runtime, recipe, id, dir, undefined, {
            admitted: new Set(host.admitted),
            observe: scenario.observeReply,
            onTrace: record => { trace = record; },
            respond: async (_, cmd, args) => {
              const value = await host.invoke(cmd, args);
              exercised.add(cmd);
              return value;
            },
          });
          ui.evidence = ui.evidence.map(file => relative(root, file).replaceAll('\\', '/'));
        });
      } finally {
        browserMs = elapsed(begin);
        order.finished.push(id);
      }
      return { substitutions: host.substitutions, initialFavorites: host.initialFavorites.map(worldAlias) };
    }, write ? async path => {
      await options.beforeInspect?.(path);
      return inspectFavorites(path);
    } : undefined);
    Object.assign(timings, result.timings);
    Object.assign(fields, { substitutions: result.value.substitutions, ...result.summary,
      initialFavorites: result.value.initialFavorites, durationMs: elapsed(start) });
    if (write) {
      const initial = result.value.initialFavorites, actual = result.inspection;
      const expected = scenario.expectedFavorites;
      persistence = check(persistenceId, 'rust-fixture', initial.length === 0 && actual.join() === expected.join() ? 'pass' : 'fail',
        { assertions: 2, actual, expected, initialFavorites: initial, durationMs: result.timings.inspectionMs });
    }
    if (result.summary.rejected > 0) blockedReason = 'Rust fixture rejected a required request';
  } catch (error) {
    blockedReason = error instanceof RustHostError ? error.message : 'Rust fixture setup, execution or cleanup unavailable';
  }
  const proof = trace && scenario?.rustEvidence?.(trace);
  fields.commands = [...exercised].sort();
  const unmet = (scenario?.rustCommands ?? ['worlds_search', 'tags_summary']).filter(cmd => !exercised.has(cmd));
  if (scenario && unmet.length) {
    fields.unmet = unmet;
    blockedReason ??= 'Required Rust commands did not finish';
  }
  const rust = !proof || (blockedReason && proof.status === 'pass')
    ? { ...blocked(blockedReason ?? 'Required Rust reply evidence unavailable'), ...fields }
    : check(rustId, 'rust-fixture', proof.status, { ...fields, ...proof });
  if (blockedReason && proof && proof.status !== 'pass') {
    rust.missingEvidence = [proof.missingEvidence, blockedReason].filter(Boolean).join('; ');
  }
  if (write && !persistence) persistence = check(persistenceId, 'rust-fixture', 'blocked', { actual: 'Post-exit SQLite inspection unavailable' });
  return { checks: [ui ?? check(id, 'browser-fixture', 'blocked', { actual: 'Rust-backed browser case did not complete' }), rust,
    ...(persistence ? [persistence] : [])],
    order, policy: 'serial', logicMs: 0, browserMs, totalMs: elapsed(start), timings };
}
