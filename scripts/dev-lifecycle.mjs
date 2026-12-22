import { spawn } from "node:child_process";
import { createHash, createHmac, randomBytes } from "node:crypto";
import { once } from "node:events";
import { closeSync, lstatSync, mkdirSync, openSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { createConnection, createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

export const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const directory = join(root, ".cursor", "hooks", "state");
const hex = /^[0-9a-f]{64}$/;
const nonce = () => randomBytes(32).toString("hex");

export function runtime() {
  return {
    stateFile: join(directory, "devbridge.json"), logFile: join(directory, "dev.log"),
    env: process.env, pid: process.pid, startedAt: Math.floor(performance.timeOrigin), signals: process,
    windows: process.platform === "win32", now: Date.now, sleep, spawn, fetch, log: console.log,
    connect: createConnection,
    portClosed: (port) => disconnected({ host: "127.0.0.1", port: Number(port) }),
    endpointGone: (path) => disconnected({ path }),
    async listen(path, handle) {
      const server = createServer(handle);
      server.maxConnections = 8;
      server.listen(path);
      await once(server, "listening");
      return () => server.close();
    },
    pidStatus(pid) {
      try {
        process.kill(pid, 0);
        return "live";
      } catch (error) {
        return error.code === "ESRCH" ? "dead" : "unknown";
      }
    },
    signalGroup: (pid) => process.kill(-pid, "SIGTERM"),
  };
}

// An explicit refusal, not an HTTP error, timeout or failed authentication.
function disconnected(address) {
  return new Promise((resolve) => {
    const socket = createConnection(address);
    function finish(closed) { socket.destroy(); resolve(closed); }
    socket.setTimeout(2500, () => finish(false));
    socket.once("connect", () => finish(false));
    socket.once("error", (error) => finish(error.code === "ECONNREFUSED" ||
      Boolean(address.path && error.code === "ENOENT")));
  });
}

export function validPort(port) {
  return (typeof port === "string" || Number.isInteger(port)) && /^[1-9]\d{0,4}$/.test(port) && Number(port) <= 65535;
}

export function validToken(token) {
  return typeof token === "string" && /^[\x21-\x7e]{1,1024}$/.test(token);
}

function validate(record, io) {
  const { pid, startedAt, port, token, version, ownerKey } = record;
  const legacy = version === undefined && ownerKey === undefined;
  if (Object.keys(record).length !== (legacy ? 4 : 6) ||
      !Number.isSafeInteger(pid) || pid <= 1 || pid > 0x7fffffff ||
      !Number.isSafeInteger(startedAt) || startedAt <= 0 || startedAt > io.now() ||
      !validPort(port) || !validToken(token) ||
      !legacy && (version !== 1 || typeof ownerKey !== "string" || !hex.test(ownerKey))) {
    throw new Error("Invalid development launcher descriptor");
  }
  return record;
}

export function recorded(io) {
  try {
    const info = lstatSync(io.stateFile);
    if (!info.isFile() || info.size > 4096 || info.nlink !== 1) throw new Error();
    return validate(JSON.parse(readFileSync(io.stateFile, "utf8")), io);
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw new Error("Cannot verify development launcher descriptor");
  }
}

export function identity(io, token, port) {
  return validate({ pid: io.pid, startedAt: io.startedAt, port, token, version: 1, ownerKey: nonce() }, io);
}

export function claim(io, record) {
  mkdirSync(dirname(io.stateFile), { recursive: true, mode: 0o700 });
  writeFileSync(io.stateFile, JSON.stringify(record, null, 2), { flag: "wx", mode: 0o600 });
  return record;
}

export function current(io, record) {
  return JSON.stringify(recorded(io)) === JSON.stringify(record);
}

export function release(io, record) {
  // Serialize competing stale cleaners. A second cleaner must never unlink a
  // new launch that claimed the name after the first cleaner removed it.
  const lock = `${io.stateFile}.${record.pid}.${record.startedAt}.lock`;
  const fd = openSync(lock, "wx", 0o600);
  try {
    if (!current(io, record)) return false;
    unlinkSync(io.stateFile);
    return true;
  } finally {
    closeSync(fd);
    unlinkSync(lock);
  }
}

export async function inspect(io) {
  const record = recorded(io);
  if (!record) return { state: "absent" };
  const status = io.pidStatus(record.pid);
  if (status === "dead" && (!record.ownerKey || await io.endpointGone(endpoint(io, record)) === true) &&
      await io.portClosed(record.port) === true && io.pidStatus(record.pid) === "dead" && release(io, record)) {
    return { state: "stale" };
  }
  if (status !== "live" || !record.ownerKey || record.pid === io.pid) return { state: "unverified" };
  return { state: "live", record };
}

export async function ready(io, record, credentials = record) {
  if (record && !(await request(io, record, "health"))) return false;
  if (!(await probe(io, credentials))) return false;
  return !record || (current(io, record) && io.pidStatus(record.pid) === "live");
}

async function probe(io, { token, port }) {
  if (!validPort(port) || !validToken(token)) return false;
  try {
    const response = await io.fetch(`http://127.0.0.1:${port}/invoke`, {
      method: "POST", redirect: "error", signal: AbortSignal.timeout(1500),
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ cmd: "capabilities", args: {} }),
    });
    if (response.status !== 200) return false;
    const body = await response.json();
    return body?.vr === true && typeof body.steamvr === "boolean";
  } catch {
    return false;
  }
}

// The per-run key is never passed to Vite, Rust or the socket. Bind both
// directions to this checkout, the launcher's creation epoch and the exact
// recorded bridge. An old PID, or a server knowing the bearer, is not enough.
function endpoint(io, record) {
  const id = createHash("sha256").update(io.stateFile).update(record.ownerKey).digest("hex").slice(0, 32);
  return io.windows ? `\\\\.\\pipe\\vrccm-dev-${id}` : join(tmpdir(), `vrccm-dev-${id}.sock`);
}

function sign(io, record, ...fields) {
  const { version, pid, startedAt, token, port, ownerKey } = record;
  return createHmac("sha256", ownerKey)
    .update(JSON.stringify([io.stateFile, version, pid, startedAt, token, port, ...fields])).digest("hex");
}

function frame(socket, timeout = 2000) {
  return new Promise((resolve, reject) => {
    let data = "";
    const timer = setTimeout(fail, timeout);
    function clear() {
      clearTimeout(timer);
      socket.off("close", fail).off("error", fail).off("end", fail).off("data", receive);
    }
    function fail() { clear(); reject(new Error("Launcher unavailable")); }
    function receive(chunk) {
      data += chunk;
      if (data.length > 256) return fail();
      if (!data.includes("\n")) return;
      clear();
      resolve(data.slice(0, -1).split(":"));
    }
    socket.on("close", fail).on("error", fail).on("end", fail).on("data", receive);
  });
}

export async function request(io, record, action) {
  if (!record.ownerKey || record.pid === io.pid || io.pidStatus(record.pid) !== "live") return false;
  const socket = io.connect(endpoint(io, record));
  socket.on("error", () => {});
  try {
    const [challenge, proof] = await frame(socket);
    if (!hex.test(challenge) || proof !== sign(io, record, "owner", challenge) ||
        !current(io, record) || io.pidStatus(record.pid) !== "live") return false;
    const id = nonce();
    socket.write(`${action}:${id}:${sign(io, record, action, challenge, id)}\n`);
    const [ack] = await frame(socket, 10000);
    return ack === sign(io, record, "done", action, challenge, id);
  } finally {
    socket.destroy();
  }
}

export function serve(io, record, handle) {
  async function respond(socket) {
    const challenge = nonce();
    socket.write(`${challenge}:${sign(io, record, "owner", challenge)}\n`);
    const [action, id, proof] = await frame(socket);
    if (!["health", "stop"].includes(action) || !hex.test(id) ||
        proof !== sign(io, record, action, challenge, id) ||
        io.pid !== record.pid || io.startedAt !== record.startedAt || !current(io, record) ||
        !(await handle(action))) return socket.destroy();
    socket.end(`${sign(io, record, "done", action, challenge, id)}\n`);
  }
  return io.listen(endpoint(io, record), (socket) => {
    socket.on("error", () => {});
    respond(socket).catch(() => socket.destroy());
  });
}
