#!/usr/bin/env node
/**
 * Stop whatever `dev-up` started: the app, Vite, and the debugger.
 *
 * The inline version of this was a chain of `Get-Process` and
 * `Get-NetTCPConnection` piped into `Stop-Process`, which was easy to get subtly
 * wrong and hard to read.
 *
 *   node scripts/dev-stop.mjs
 */
import { execFileSync } from "node:child_process";

/** Kill whatever is listening on a port, if anything. */
function killPort(port) {
  if (process.platform === "win32") {
    // `Get-NetTCPConnection` is the reliable way to map port -> pid on Windows.
    const script = [
      `$owners = (Get-NetTCPConnection -LocalPort ${port} -State Listen -ErrorAction SilentlyContinue).OwningProcess`,
      "$owners | Sort-Object -Unique | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }",
    ].join("; ");
    try {
      execFileSync("powershell", ["-NoProfile", "-Command", script], { stdio: "ignore" });
    } catch {
      // Nothing listening, or already gone: both are fine.
    }
    return;
  }
  try {
    execFileSync("sh", ["-c", `lsof -ti tcp:${port} | xargs -r kill -9`], { stdio: "ignore" });
  } catch {
    // Same.
  }
}

/** Kill the app by name; it owns the bridge and the VR thread. */
function killApp() {
  try {
    execFileSync(
      "powershell",
      ["-NoProfile", "-Command", "Get-Process vrccm -ErrorAction SilentlyContinue | Stop-Process -Force"],
      { stdio: "ignore" },
    );
  } catch {
    // Not running.
  }
}

export async function stop({ quiet = false } = {}) {
  killApp();
  for (const port of [1420, 1421, 1422, 9222]) {
    killPort(port);
  }
  if (!quiet) console.log("stopped app, vite, bridge and debugger");
}

// Only run when invoked directly, so dev-up can import `stop` without acting.
if (process.argv[1] && process.argv[1].endsWith("dev-stop.mjs")) {
  await stop();
}
