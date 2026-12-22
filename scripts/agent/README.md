# VRCCM development checks

Run from the project root. For a known behavior use one named verification. Add `--shots` for layout, use `rerun` after editing, and use `probe` for a single unfamiliar state. `--json` returns one machine-readable stdout value.

```sh
node scripts/agent.mjs list
node scripts/agent.mjs context worlds.drawer
node scripts/agent.mjs verify worlds.drawer --shots
node scripts/agent.mjs rerun --json
node scripts/agent.mjs verify worlds.tags --preset compact --shots
node scripts/agent.mjs probe navigation.world-picture-return @scripts/agent/examples/drawer.json --json
```

- `worlds.drawer` overlaps Vitest (navigation and scroll anchors) with two independent browser contexts. Both journeys use the default filters. Back checks the selected world, drawer, unchanged default filters and top visible row offset (±2 CSS px); Close reveals just that world's gallery. Select `navigation.world-picture-return` or `navigation.world-picture-close` to run one case without Vitest. Only the separate scripted control in `test/journey.test.mjs` selects **Unvisited** and verifies that Back restores that specific filter.
- `worlds.tags` runs `tags.filter`: plain selection, Ctrl-toggle, same-count replacement, pill removal and All. It checks the latest search and summary replies, visible IDs, counts and chips. Both features use real React/CSS and generated media with scripted IPC (`gallery-v1` or `tags-v1`), **not** Rust, SQLite, native events, WebView2 or a headset. No `dev:up` required.
- `--preset desktop` (default) uses 1280×720; `compact` uses 960×640. `rerun [run-id]` uses the original viewport, selection and capture setting on current source. A mid-run edit invalidates the result. No automatic retries.
- `probe` runs only through the requested named checkpoint. Supply a JSON file directly inside `scripts/agent/examples/` or `artifacts/agent/inputs/` via `@path`, or stdin `-` (4 KiB maximum). Example: `{"through":"drawer","target":"drawer"}`. Checkpoints and regions are defined in `registry.mjs`. An observation is not a verification pass. Probes write to `artifacts/agent/probes/`, never the replay pointer.

## Real Rust pilot

```sh
node scripts/agent.mjs verify worlds.tags --rust --shots
node scripts/agent.mjs verify worlds.favorite --preset compact --shots
node scripts/agent.mjs verify navigation.world-picture-close --rust --shots
node scripts/agent.mjs verify navigation.world-picture-return --rust --shots
node scripts/agent.mjs rerun --json
```

`--rust` is optional for `worlds.tags` / `tags.filter` and the two named drawer journeys (not `worlds.drawer`), required automatically for `worlds.favorite` / `favorites.persist`, and unavailable for other checks and probes. Rust recipes are cold only. They build the current offline Cargo library test executable once, then use an isolated child and fresh SQLite database over private pipes. `rerun` retains the backend selection. Provision the toolchain and locked crate cache beforehand; a missing prerequisite blocks rather than falling back to scripted replies.

The individual drawer journeys check real Rust picture replies separately from Chromium rendering and navigation behavior. Tile-cache reads use generated files; no indexing or thumbnail worker runs. The paired `worlds.drawer` remains scripted. The tag journey checks real Rust search and tag summaries; the favorite journey checks the UI, the real write and a fresh read-only SQLite connection after the child exits. The adapter reuses Rust domain functions and DTOs, not Tauri command extraction, native IPC/events, WebView2 or hardware. No desktop app, real account/data, VRChat traffic or SteamVR. Normal browser-only runs still do not use Cargo. Node 24.1 may print a `node:sqlite` experimental warning to stderr during the persistence check.

## Repeated edits

```sh
node scripts/agent.mjs doctor
node scripts/agent.mjs verify worlds.drawer --warm --shots
node scripts/agent.mjs rerun --warm
node scripts/agent.mjs stop
```

Ordinary checks are cold. `--warm` explicitly starts or reuses a checkout-specific local worker, expiring after five idle minutes. The first run reports `cold`; later calls reuse Chromium, not the page, storage or verdict. Changed frontend inputs rebuild the Vite session. After changing the harness or dependencies, stop the idle worker before restarting. `doctor` does not start or keep it alive. `stop` never kills processes by name or port and refuses busy or unverifiable sessions. Use `--cold` if warm ownership cannot be established. Stop before measuring native headless resource use.

## Results and setup

Exit 0 means the requested checks passed or the requested observation succeeded; 1 means a behavior failed; 2 means blocked, incomplete, stale, busy or invalid. Missing required evidence (including screenshots) takes precedence over a behavioral failure; the report retains both. Check `artifacts/agent/runs/<run-id>/result.json` for per-case observations, sanitized timelines and failure screenshots. Review screenshots alongside the checks; saving a PNG is not a visual verdict.

Counts have different units. For `logic`, `testCases` counts completed Vitest test cases (`assertionResults` entries), **not** individual expectations. The schema-v1 `assertions` field mirrors that count for compatibility (`countUnit: "test-cases"`). For browser fixtures, `assertions` counts journey checkpoints, including a failing step; for Rust fixtures it counts reply or persistence checks. Don't sum these as a single assertion total.

Only nonblocked verification passes and behavioral failures (exit 0 or 1) advance the default `rerun` pointer. Blocked or stale diagnostics can be replayed by explicit run ID while retained. Automatic pruning keeps up to 20 completed, ownership-validated verification runs, protecting the current replay target. Legacy directories without ownership stamps are excluded from pruning and that limit; compatible legacy reports remain replayable. Only one writer per checkout; if a hard kill leaves `artifacts/agent/active`, verify its owner has stopped before manually removing the lock.

Windows first (Node 24.1, npm 11). After `npm install`, provision the pinned browser once with `npm exec --no -- playwright install chromium` (network and several hundred MB of local cache). For offline work provision the matching browser beforehand. Verification never installs anything.

```sh
node --test --test-concurrency=1 "scripts/agent/test/*.test.mjs"
npm test
node scripts/agent/measure.mjs
node scripts/agent/measure.mjs --feature worlds.tags
```

Run each measurement alone. The default benchmark warms up once, then runs 20 screenshot-enabled drawer pairs with logic, alternating launch order. Compare `--policy serial`, `--policy overlap` or `--policy pair` (default). The tag benchmark is 20 independent single cases. Qualification requires all checks to pass with finite samples for every metric: 20 per batch metric and 40 drawer or 20 tag samples per journey metric. Wall times exclude boot and teardown; overlapping durations are not additive. `checkBytes` measures serialized checks in bytes, not tokens. `artifacts/agent/measurements/` is independent of `rerun`; prune old measurement and probe directories manually when no longer needed.
