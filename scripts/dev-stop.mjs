#!/usr/bin/env node
/** Only the owning dev-bridge launcher can stop its own child tree. */
import { fileURLToPath } from "node:url";
import { inspect, recorded, request, runtime } from "./dev-lifecycle.mjs";

export async function stop({ quiet = false, strict = false } = {}, io = runtime()) {
  let result = { state: "unverified" };
  try {
    const { state, record } = await inspect(io);
    if (state === "absent" || state === "stale") result = { state };
    if (state === "live" && await request(io, record, "stop") && !recorded(io) &&
        await io.portClosed(record.port) === true) result = { state: "stopped", pid: record.pid };
  } catch {
    // Bad state, denied access and lost acknowledgements are not successful stops.
  }
  const message = {
    absent: "no recorded development bridge; nothing stopped",
    stale: "removed stale development bridge record; no process stopped",
    stopped: "recorded development launcher confirmed shutdown",
    unverified: "cannot verify development launcher or shutdown; check the previous session manually",
  }[result.state];
  if (strict && result.state === "unverified") throw new Error(message);
  if (!quiet) io.log(message);
  return result;
}

export async function stopCli(io = runtime()) {
  return (await stop({}, io)).state === "unverified" ? 2 : 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) process.exitCode = await stopCli();
