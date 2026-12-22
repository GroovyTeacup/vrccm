import { isDeepStrictEqual as equal } from 'node:util';
import { readTags } from '../observe.mjs';
import { checkpointReply, worldAlias } from './evidence.mjs';
import { createSteps, match } from '../steps.mjs';

function observedQuery({ events, since }, pills, count) {
  return ['worlds_search', 'tags_summary'].every(cmd => {
    const latest = events.findLast(event => event.cmd === cmd && event.seq > since);
    return latest?.ms !== undefined && equal(latest.tags, pills) && latest.count === (cmd === 'worlds_search' ? count : 2);
  });
}

const all = { pills: [], count: 128, first: 'W001', counts: [2, 2] };
const film = { pills: ['Film'], count: 2, cards: ['W001', 'W002'], counts: [2, 1] };
const both = { pills: ['Film', 'Quiet'], count: 1, cards: ['W002'], counts: [1, 1] };
const quiet = { pills: ['Quiet'], count: 2, cards: ['W002', 'W003'], counts: [1, 2] };
const checkpoints = { initial: all, film, intersection: both, toggle: film, replace: quiet,
  remove: all, reselect: film, all };

export function rustEvidence(trace) {
  let assertions = 0, previous;
  for (const [step, expected] of Object.entries(checkpoints)) {
    if (!trace.steps.some(entry => entry.step === step) && step !== trace.failedStep) break;
    for (const cmd of ['worlds_search', 'tags_summary']) {
      const reply = checkpointReply(trace, step, previous, cmd);
      if (!reply || !equal(reply.tags, expected.pills)) continue;
      assertions++;
      const actual = cmd === 'worlds_search' ? { count: reply.count, members: expected.cards ? reply.members : reply.members?.slice(0, 1) }
        : { count: reply.count, counts: reply.tagCounts };
      const want = cmd === 'worlds_search' ? { count: expected.count, members: expected.cards ?? [expected.first] }
        : { count: 2, counts: expected.counts };
      if (!equal(actual, want)) return { status: 'fail', assertions, step, command: cmd, expected: want, actual };
    }
    previous = step;
  }
  return assertions === 16 ? { status: 'pass', assertions } :
    { status: 'blocked', assertions, actual: 'Incomplete replies for tag checkpoints' };
}

export function observeReply(event, args, value) {
  if (!['worlds_search', 'tags_summary'].includes(event.cmd)) return;
  const tags = args?.query?.tags;
  if (Array.isArray(tags)) event.tags = tags.slice(0, 2).map(name => ['Film', 'Quiet'].includes(name) ? name : 'unknown');
  if (!Array.isArray(value)) return;
  if (event.cmd === 'worlds_search') {
    event.members = value.slice(0, 3).map(row => worldAlias(row?.id));
  } else {
    event.tagCounts = ['Film', 'Quiet'].map(tag => value.find(row => row.name === tag && row.source === 'user')?.count ?? 0);
  }
}

export async function runJourney(session, id, checkpoint) {
  const { page } = session;
  const { step, finish } = createSteps(session, checkpoint);
  const active = page.locator('.view:not([hidden])');
  const rail = active.locator('[aria-label="Filters"]');
  const click = (label, extend = false) => () => rail.locator('button.tag-row').filter({
    has: page.locator('.tag-label').filter({ hasText: new RegExp(`^${label}$`) }),
  }).click({ modifiers: extend ? ['Control'] : [] });


  for (const [name, action, expected] of [
    ['initial', null, all], ['film', click('Film'), film], ['intersection', click('Quiet', true), both],
    ['toggle', click('Quiet', true), film], ['replace', click('Quiet'), quiet],
    ['remove', () => active.getByRole('button', { name: 'Remove Quiet', exact: true }).click(), all],
    ['reselect', click('Film'), film], ['all', click('All'), all],
  ]) {
    const { pills, count, cards, counts } = expected;
    await step({ name, action, expected, read: readTags, decide: (s, info) => match(
      s.section === 'worlds' && observedQuery(info, pills, count) && s.count === count && s.all === !pills.length &&
      equal(s.selected, pills) && equal(s.pills, pills) && equal(s.counts, counts) &&
      (cards ? equal(s.cards, cards) : s.cards[0] === expected.first)) });
  }
  return finish(id);
}
