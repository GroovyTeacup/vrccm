#!/usr/bin/env node
/**
 * Start the app with the dev bridge and wait until it is actually usable.
 *
 * This exists so the same thing is not retyped as a PowerShell one-liner: the
 * inline version needed a background process, a redirect to a log file, and a
 * polling loop over `Get-NetTCPConnection`, and its quoting broke repeatedly.
 *
 *   node scripts/dev-up.mjs            # start, wait, print the URL
 *   node scripts/dev-up.mjs --vr       # with the SteamVR overlay
 *   node scripts/dev-up.mjs --fresh    # stop anything already running first
 *
 * Exits non-zero if the bridge does not come up within the timeout, and prints
 * the tail of the dev log so the reason is visible without hunting for it.
 */
import { spawn } from "node:child_process";
import { mkdirSync, openSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const stateFile = join(root, ".cursor", "hooks", "state", "devbridge.json");
const logFile = join(root, ".cursor", "hooks", "state", "dev.log");

const argv = process.argv.slice(2);
const port = process.env.VRCCM_DEV_BRIDGE_PORT ?? "1422";
const debugPort = 9222;

function recorded() {
  try {
    return JSON.parse(readFileSync(stateFile, "utf8"));
  } catch {
    return undefined;
  }
}

async function probe(token) {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/invoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ cmd: "capabilities", args: {} }),
      signal: AbortSignal.timeout(1500),
    });
    return response.ok;
  } catch {
    return false;
  }
}

async function portOpen(port) {
  try {
    await fetch(`http://127.0.0.1:${port}/json`, { signal: AbortSignal.timeout(1000) });
    return true;
  } catch {
    return false;
  }
}

if (argv.includes("--fresh")) {
  const { stop } = await import("./dev-stop.mjs");
  await stop({ quiet: false });
}

// Already up? Say so instead of starting a second copy, which would fail on the
// Vite port and look like a crash.
const existing = recorded();
if (existing && (await probe(existing.token))) {
  console.log("already running; reusing it");
  console.log(`frontend: http://localhost:1420`);
  console.log(`token:    ${existing.token}`);
  process.exit(0);
}

mkdirSync(dirname(logFile), { recursive: true });
const log = openSync(logFile, "a");
const args = ["run", "dev:bridge", ...(argv.includes("--vr") ? ["--", "--vr"] : [])];
const child = spawn(
  process.platform === "win32" ? `npm run dev:bridge${argv.includes("--vr") ? " -- --vr" : ""}` : "npm",
  process.platform === "win32" ? [] : args,
  {
    cwd: root,
    detached: true,
    shell: process.platform === "win32",
    stdio: ["ignore", log, log],
  },
);
child.unref();

const started = Date.now();
const deadline = started + 180_000;
let lastReport = 0;
while (Date.now() < deadline) {
  await new Promise((resolve) => setTimeout(resolve, 400));
  const state = recorded();
  if (state && (await probe(state.token))) {
    const seconds = ((Date.now() - started) / 1000).toFixed(1);
    console.log(`ready in ${seconds}s`);
    console.log(`frontend: http://localhost:1420`);
    console.log(`bridge:   http://127.0.0.1:${port}`);
    console.log(`token:    ${state.token}`);
    console.log(`debugger: ${(await portOpen(debugPort)) ? `http://127.0.0.1:${debugPort}` : "not listening"}`);
    process.exit(0);
  }
  const waited = Math.round((Date.now() - started) / 1000);
  if (waited >= lastReport + 20) {
    lastReport = waited;
    console.log(`still building... ${waited}s`);
  }
}

console.error(`bridge did not come up within 180s. Tail of ${logFile}:`);
try {
  console.error(readFileSync(logFile, "utf8").split("\n").slice(-25).join("\n"));
} catch {
  console.error("(no log)");
}
process.exit(1);
