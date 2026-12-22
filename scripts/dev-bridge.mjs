#!/usr/bin/env node
/**
 * Start Tauri with the dev bridge, or rejoin it with --ui-only / --status.
 * The bearer is shared by Rust and Vite and kept in local devbridge.json.
 * Only this launcher holds the live child handle and serves shutdown requests.
 */
import { randomBytes } from "node:crypto";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import {
  claim, identity, inspect, ready, recorded, release, root, runtime, serve, validPort, validToken,
} from "./dev-lifecycle.mjs";

function launch(io, uiOnly, port, token) {
  const env = {
    ...io.env,
    VRCCM_DEV_BRIDGE_TOKEN: token,
    VRCCM_DEV_BRIDGE_PORT: String(port),
    VITE_DEV_BRIDGE_TOKEN: token,
    VITE_DEV_BRIDGE_URL: `http://127.0.0.1:${port}`,
    // Lets scripts/inspect.mjs attach to the real WebView2 window.
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:
      io.env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS ?? "--remote-debugging-port=9222",
  };
  // Pass --features to Tauri itself, not npm. On Windows the supervisor
  // contains descendants in a kill-on-close job before starting the command.
  const command = uiOnly ? "npm" : "npx";
  const args = uiOnly ? ["run", "dev"] : ["tauri", "dev", "--features", "devbridge"];
  const child = io.spawn(io.windows ? "powershell.exe" : command, io.windows ? [
    "-NoProfile", "-NonInteractive", "-File", join(root, "scripts", "agent", "cargo-job.ps1"),
    `${command}.cmd`, ...args,
  ] : args, {
    cwd: root, env, detached: !io.windows, shell: false, windowsHide: true, stdio: ["inherit", "pipe", "pipe"],
  });
  for (const stream of [child.stdout, child.stderr]) {
    createInterface({ input: stream }).on("line", (line) => io.log(line.replaceAll(token, "[redacted]")));
  }
  return child;
}

async function supervise(io, uiOnly, port, token) {
  let record, close, child, stopping = false, failed = false;
  let finish;
  const done = new Promise((resolve) => { finish = resolve; });
  function shutdown() {
    if (stopping || !child?.pid || child.exitCode !== null || child.signalCode !== null) return false;
    // Never target a PID from disk. Node owns the Windows job supervisor
    // handle; on POSIX the detached child leads its own process group.
    if (io.windows ? !child.kill() : !io.signalGroup(child.pid)) return false;
    stopping = true;
    return true;
  }
  function interrupt() {
    try { shutdown(); } catch { io.log("Could not stop the development child."); }
  }
  try {
    if (!uiOnly) {
      const owner = identity(io, token, port);
      close = await serve(io, owner, async (action) => {
        if (action === "health") return !stopping && child?.exitCode === null && child.signalCode === null;
        return shutdown() && await done;
      });
      record = claim(io, owner);
    }
    child = launch(io, uiOnly, port, token);
    io.signals.on("SIGINT", interrupt);
    io.signals.on("SIGTERM", interrupt);
    const code = await new Promise((resolve) => {
      child.on("error", () => { failed = true; io.log("Development child failed."); });
      child.once("close", (code) => resolve(failed ? 1 : stopping ? 0 : code ?? 1));
    });
    return code;
  } finally {
    io.signals.off("SIGINT", interrupt);
    io.signals.off("SIGTERM", interrupt);
    close?.();
    let removed = false;
    try {
      if (record) removed = release(io, record);
    } finally {
      finish(stopping && removed && !failed);
    }
  }
}

export async function bridge(argv, io = runtime()) {
  const uiOnly = argv.includes("--ui-only");
  const statusOnly = argv.includes("--status");
  const givenToken = argv.find((arg) => arg.startsWith("--token="))?.slice("--token=".length);
  if (uiOnly && statusOnly || argv.some((arg) =>
    !["--vr", "--ui-only", "--status"].includes(arg) && !arg.startsWith("--token="))) {
    io.log("Usage: node scripts/dev-bridge.mjs [--ui-only | --status] [--token=...] [--vr]");
    return 2;
  }
  try {
    const previous = uiOnly || statusOnly ? recorded(io) : null;
    const port = io.env.VRCCM_DEV_BRIDGE_PORT ?? previous?.port ?? "1422";
    // For rejoining, the running app beats a stale token in the shell. Never
    // reuse a dead launcher's bearer or send it to a different port.
    const token = givenToken ?? previous?.token ?? io.env.VRCCM_DEV_BRIDGE_TOKEN ?? randomBytes(24).toString("base64url");
    if (!validPort(port) || !validToken(token) || previous && String(previous.port) !== String(port)) {
      io.log("Invalid bridge configuration or mismatched port.");
      return 2;
    }
    if (uiOnly || statusOnly) {
      if (!(await ready(io, previous, { token, port }))) {
        io.log(`No app answering on 127.0.0.1:${port}. Start it with npm run dev:bridge.`);
        return 1;
      }
      io.log(`bridge: UP on http://127.0.0.1:${port}`);
    } else {
      const { state } = await inspect(io);
      if (!["absent", "stale"].includes(state) || await io.portClosed(port) !== true) {
        io.log("Existing or unverified development session; not starting another copy.");
        return 1;
      }
      io.log(`bridge:          http://127.0.0.1:${port}`);
    }
    io.log("frontend:        http://localhost:1420  (open this in a browser)");
    return statusOnly ? 0 : await supervise(io, uiOnly, port, token);
  } catch {
    io.log("Development launcher failed; check the local session and prerequisites.");
    return 1;
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) process.exitCode = await bridge(process.argv.slice(2));
