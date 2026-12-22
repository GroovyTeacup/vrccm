#!/usr/bin/env node
/** Start the app in the background and wait for the owned dev bridge.
 *   node scripts/dev-up.mjs [--fresh] [--vr]
 * The overlay is always built. --vr remains a no-op.
 */
import { closeSync, mkdirSync, openSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { current, inspect, ready, recorded, root, runtime, validPort } from "./dev-lifecycle.mjs";
import { stop } from "./dev-stop.mjs";

export function upOptions(argv) {
  if (argv.some((arg) => arg !== "--fresh" && arg !== "--vr")) return null;
  return { fresh: argv.includes("--fresh") };
}

function start(io) {
  mkdirSync(dirname(io.logFile), { recursive: true });
  const log = openSync(io.logFile, "a", 0o600);
  try {
    // Spawn the actual owner, not npm/cmd: its PID must match the new record.
    return io.spawn(process.execPath, [join(root, "scripts", "dev-bridge.mjs")], {
      cwd: root, env: io.env, detached: true, windowsHide: true, stdio: ["ignore", log, log],
    });
  } finally {
    closeSync(log);
  }
}


async function debuggerStatus(io) {
  try {
    await io.fetch("http://127.0.0.1:9222/json", { redirect: "error", signal: AbortSignal.timeout(1000) });
    return "http://127.0.0.1:9222";
  } catch {
    return "not listening";
  }
}

export async function up(argv, io = runtime()) {
  const options = upOptions(argv);
  const port = io.env.VRCCM_DEV_BRIDGE_PORT ?? "1422";
  if (!options || !validPort(port)) {
    io.log("Usage: node scripts/dev-up.mjs [--fresh] [--vr] (requires a valid bridge port)");
    return 2;
  }
  try {
    if (options.fresh) {
      await stop({ strict: true }, io);
    } else {
      const { state, record } = await inspect(io);
      if (state === "live" && String(record.port) === String(port) && await ready(io, record)) {
        io.log("already running; reusing it");
        io.log("frontend: http://localhost:1420");
        return 0;
      }
      if (state !== "absent" && state !== "stale") throw new Error();
    }
    const child = start(io);
    let exited = false;
    child.once("error", () => { exited = true; });
    child.once("exit", () => { exited = true; });
    child.unref();
    const started = io.now();
    let lastReport = 0;
    while (!exited && io.now() - started < 180_000) {
      await io.sleep(400);
      if (exited) break;
      // An exclusive create can briefly be visible before its JSON is complete.
      let record;
      try { record = recorded(io); } catch { continue; }
      if (record && (record.pid !== child.pid || String(record.port) !== String(port))) throw new Error();
      if (record && await ready(io, record)) {
        const debug = await debuggerStatus(io);
        if (exited || !current(io, record) || io.pidStatus(record.pid) !== "live") break;
        io.log(`ready in ${((io.now() - started) / 1000).toFixed(1)}s`);
        io.log("frontend: http://localhost:1420");
        io.log(`bridge:   http://127.0.0.1:${port}`);
        io.log(`debugger: ${debug}`);
        return 0;
      }
      const waited = Math.round((io.now() - started) / 1000);
      if (waited >= lastReport + 20) {
        lastReport = waited;
        io.log(`still building... ${waited}s`);
      }
    }
    // Old logs can contain bearer tokens. Don't echo them, even on failure.
    io.log(`Development launcher ${exited ? "exited before readiness" : "not ready within 180s"}. See ${io.logFile}.`);
  } catch {
    io.log("Cannot verify the development launcher. Check the previous session before retrying.");
  }
  return 1;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) process.exitCode = await up(process.argv.slice(2));
