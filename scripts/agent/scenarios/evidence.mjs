export const worldAlias = id => typeof id === 'string' && /^wrld_00000000-0000-4000-8000-000000000\d{3}$/.test(id)
  ? `W${id.slice(-3)}` : 'unknown';

// Sequences are assigned at invocation. Never reach past a failure or fall
// back to an older success while the latest matching request is outstanding.
export function checkpointReply({ steps, events, failedStep, failureSequence }, step, previous, command, scope = () => true) {
  const sequence = name => steps.find(entry => entry.step === name)?.sequence;
  const since = previous ? sequence(previous) : 0;
  const through = sequence(step) ?? (failedStep === step ? failureSequence : undefined);
  if (!Number.isSafeInteger(since) || !Number.isSafeInteger(through)) return;
  const event = events.findLast(e => e.cmd === command && e.seq > since && e.seq <= through && scope(e));
  return event?.ms !== undefined ? event : undefined;
}
