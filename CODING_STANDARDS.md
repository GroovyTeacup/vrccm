# VRCCM review standards

For reviewers only. Apply the sections relevant to the change, not a checklist of mandatory findings. Follow `AGENTS.md` for project constraints and safe verification. Leave mechanical checks to the compiler, linters and tests.

## Scope and correctness

- Establish the intended behavior and review the actual change, including relevant uncommitted work. Trace affected entry points through their production callers and consumers.
- Compare behavior before and after. Check realistic empty, malformed, duplicate and partial inputs. Preserve meaningful distinctions such as unknown occupancy versus zero.
- Separate regressions and newly exposed defects from unrelated pre-existing issues. Report significant unrelated risks separately; do not block on them.
- Use established user expectations to identify breakage. Ask about ambiguous requirements rather than treating an unrequested feature as missing.

## Simplicity and maintainability

- Identify branches, hidden side effects or mixed responsibilities that make a specific outcome hard to verify. Explain which path is difficult to follow; length alone is not a finding.
- Flag misleading names, units or comments when they invite misuse, such as confusing local visit counts with API visits.
- Trace who owns each decision. Look for business rules duplicated across layers that must change together, not just similar syntax. Consider whether sharing would couple independent behavior.
- Check whether an abstraction, dependency or configuration option solves a current problem. Identify the extra work it imposes on callers before recommending removal.
- Look for redundant state that can drift from its source. Identify the update that leaves it stale and account for deliberate snapshots or cached results.
- Keep recommendations proportionate. Prefer a focused correction that preserves unrelated edits and formatting over a broad refactor or speculative infrastructure.

## Behavioral evidence

- A regression must exercise the production decision responsible for the defect. Distinguish a helper test from verification of its real caller and wiring.
- Derive expected values independently from the implementation. Prefer real domain functions, disposable storage and synthetic external responses over business-logic mocks.
- A passing build proves compilation, not behavior. State which layers were actually exercised: unit, database, browser, native WebView2 or hardware.

## Error handling and diagnostics

- Trace a failed operation to the caller. Look for false success, stuck progress, lost input or an unavailable retry. Distinguish harmless best-effort work from required steps.
- Check whether errors identify the failed operation and give the user a useful next step. Inspect logs and error messages for credentials, private content and unnecessary personal details.

## Persistence and recovery

- Treat related database, cache-row and file changes as one operation. On failure, preserve previously valid user data and leave a retryable state.
- Check both sides of recovery: the failed operation and the next attempt. Cached files must be atomic, validated before becoming authoritative, and safe to rebuild.
- Preserve local-only fields, visits and user choices when refreshing API-owned data. Do not infer unknown history from gaps or stale timestamps.
- Migrations must leave schema and version markers consistent after an error or interruption.

## Authentication and privacy

- Trace credentials through the complete path: request construction, response cookies, persistent settings, backend caches, mounted frontend consumers and logout.
- Send session cookies only to the exact host that needs them. Never include credentials in CDN, asset, screenshot or diagnostic requests without a specific verified requirement.
- Retrying a request requires considering idempotency. Do not automatically retry uploads, login/session creation or one-time verification codes after an ambiguous network or server failure.
- Offline or expired-auth behavior should degrade to the safest useful local result rather than discard independent local evidence.

## Trust boundaries

- Follow deep links, imported metadata, log entries and remote data to the operation they control. Check validation where the backend acts on the input, not just in the UI.
- For file or privileged operations, verify that the input cannot select unintended paths, targets or permissions. Consider malformed and oversized inputs.

## Asynchronous state

- When state is invalidated, mounted consumers must be notified and in-flight responses must not overwrite newer state.
- Validate a response against the configuration or generation that initiated it before caching, clearing credentials or publishing UI state.
- Review cancellation, replacement and retry races, not only the successful response path.

## Resource ownership and performance

- Identify who releases listeners, timers, workers and native handles on failure, cancellation and shutdown. Check repeated starts and stops, including views that stay mounted while hidden.
- Trace work per item and per interaction. Look for repeated queries, original-image decodes, unbounded queues or retained data as the library grows. Check whether background work delays visible results.
- Check for blocking work on latency-sensitive threads and locks held across unrelated slow operations. Describe the affected interaction and distinguish inferred cost from measured latency.

## Cross-layer changes

- For Rust, Tauri and React changes, trace the whole path: frontend request, command extraction, domain operation, serialized response/event and rendered consumer.
- Keep test fixtures and DTO contracts aligned with the real serialized shape. A fixture that passes while omitting a field is not evidence of integration correctness.
- Prefer the cheapest layer that catches the failure. Add native WebView2 checks only for behavior that browser, Rust-domain and direct inspection cannot establish.
- Check whether casts, non-null assertions or panic paths rely on guarantees the producer actually provides. Consider missing fields and older persisted values when contracts change.

## Interaction and accessibility

- Walk the changed flow through loading, empty, error and success states. Check focus, selection, scroll position and navigation on return.
- Verify primary actions remain discoverable and usable with keyboard and VR controls where applicable. Check accessible names, target size and alternatives to hover or right-click.

## Findings and approval

- Lead with the highest-impact findings. For each, give `file:line`, the trigger, evidence, consequence and smallest proportionate correction. Group symptoms with the same cause.
- Distinguish reproduced behavior from conclusions established by inspection. If a necessary fact is missing, ask a specific question or name the verification gap instead of asserting a defect.
- Withhold approval for missing evidence only when it prevents assessing a material requirement. Name the requirement and the smallest safe check that would resolve the uncertainty.
- **Critical:** severe harm such as data loss or credential exposure. Block approval.
- **Important:** a material regression, unmet requirement or concrete reliability or maintenance risk. State what needs correction before approval or why explicit deferral is reasonable.
- **Minor:** a localized improvement with limited impact. Non-blocking. Omit personal preferences.
- Give a verdict and identify any blockers. Report deferred coverage, unverified wiring and assumptions explicitly rather than weakening assertions or implying broader confidence. If nothing actionable remains, say so.
