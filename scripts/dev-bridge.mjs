#!/usr/bin/env node
/**
 * Run the app with the dev bridge enabled, so the frontend can be opened in an
 * ordinary browser (and crawled by browser tooling) against the real database.
 *
 * A token is generated per run and handed to both sides: Rust via
 * `VRCCM_DEV_BRIDGE_TOKEN` and Vite via `VITE_DEV_BRIDGE_TOKEN`. It is also
 * written to `.cursor/hooks/state/devbridge.json` — gitignored local agent
 * state, never committed — so a later `--ui-only` or `--status` can rejoin the
 * running app without anyone having to copy the token around.
 *
 *   node scripts/dev-bridge.mjs            # start the app + bridge
 *   node scripts/dev-bridge.mjs --vr       # ... with the SteamVR overlay
 *   node scripts/dev-bridge.mjs --ui-only  # frontend only, app already running
 *   node scripts/dev-bridge.mjs --status   # is it up? prints the token
 *
 * Then open http://localhost:1420 in any browser. `npx tauri dev` on its own
 * still works exactly as before — the bridge is simply off.
 *
 * `--ui-only` is the fast path for frontend work. A Rust rebuild costs ~8 s
 * even for a one-line change, but a frontend edit costs nothing: Vite's HMR
 * updates the page in place. So start the app once, leave it running, and use
 * this mode to restart only Vite.
 */
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const stateFile = join(root, ".cursor", "hooks", "state", "devbridge.json");

const argv = process.argv.slice(2);
const uiOnly = argv.includes("--ui-only");
const statusOnly = argv.includes("--status");
const givenToken = argv.find((arg) => arg.startsWith("--token="))?.slice("--token=".length);
const port = process.env.VRCCM_DEV_BRIDGE_PORT ?? "1422";

/** The token the running app was started with, if a previous run recorded it. */
function recordedToken() {
  try {
    return JSON.parse(readFileSync(stateFile, "utf8")).token;
  } catch {
    return undefined;
  }
}

function recordToken(token) {
  mkdirSync(dirname(stateFile), { recursive: true });
  writeFileSync(stateFile, JSON.stringify({ token, port, pid: process.pid, startedAt: Date.now() }, null, 2));
}

/** Ask the bridge whether it is alive and accepting this token. */
async function probe(token) {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/invoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ cmd: "capabilities", args: {} }),
      signal: AbortSignal.timeout(3000),
    });
    return response.ok;
  } catch {
    return false;
  }
}

// Precedence matters: the recorded token describes the app that is actually
// running, so it beats a stale `VRCCM_DEV_BRIDGE_TOKEN` left in a shell.
const token =
  givenToken ?? recordedToken() ?? process.env.VRCCM_DEV_BRIDGE_TOKEN ?? randomBytes(24).toString("base64url");

if (statusOnly) {
  const up = await probe(token);
  if (!up) {
    console.error(`bridge: DOWN on 127.0.0.1:${port}. Start it with \`npm run dev:bridge\`.`);
    process.exit(1);
  }
  console.log(`bridge:  UP on http://127.0.0.1:${port}`);
  console.log(`token:   ${token}`);
  console.log(`frontend: http://localhost:1420`);
  process.exit(0);
}

const features = ["devbridge", ...(argv.includes("--vr") ? ["vr"] : [])].join(",");

const env = {
  ...process.env,
  VRCCM_DEV_BRIDGE_TOKEN: token,
  VRCCM_DEV_BRIDGE_PORT: port,
  VITE_DEV_BRIDGE_TOKEN: token,
  VITE_DEV_BRIDGE_URL: `http://127.0.0.1:${port}`,
  // Lets `scripts/inspect.mjs` attach to the real webview, so the app can be
  // driven without screenshots. WebView2 forwards this to Chromium.
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:
    process.env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS ?? "--remote-debugging-port=9222",
};

const command = uiOnly ? "npm" : "npx";
const args = uiOnly ? ["run", "dev"] : ["tauri", "dev", "--features", features];

if (uiOnly) {
  // Nothing rebuilds here, so the only way this silently does nothing is a
  // missing app. Say so before Vite comes up and the page looks empty.
  if (!(await probe(token))) {
    console.error(
      `No app answering on 127.0.0.1:${port}. --ui-only needs the app already running.\n` +
        `Start it once with \`npm run dev:bridge\` and leave it running.`,
    );
    process.exit(1);
  }
  console.log("app:             already running, frontend only (HMR, no Rust rebuild)");
} else {
  // Recorded before the build so a rebuild that fails still leaves the token
  // discoverable for `--status`.
  recordToken(token);
  console.log(`devbridge token: ${token}`);
  console.log(`bridge:          http://127.0.0.1:${port}`);
}
console.log("frontend:        http://localhost:1420  (open this in a browser)\n");

// `--features` must be passed to tauri itself; npm would swallow it.
const child = spawn(command, args, {
  env,
  shell: process.platform === "win32",
  stdio: ["inherit", "pipe", "inherit"],
});

// Surface the Vite URL as soon as it is ready, since that is the page to open.
createInterface({ input: child.stdout }).on("line", (line) => {
  process.stdout.write(`${line}\n`);
});

const stop = () => {
  child.kill();
  process.exit(0);
};
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
child.on("exit", (code) => process.exit(code ?? 0));
