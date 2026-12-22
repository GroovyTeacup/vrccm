import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { EventEmitter } from "node:events";
import { tmpdir } from "node:os";
import { Duplex, PassThrough } from "node:stream";
import { join } from "node:path";
import test from "node:test";
import { checkOptions } from "./check.mjs";
import { stop, stopCli } from "./dev-stop.mjs";
import { up, upOptions } from "./dev-up.mjs";
import { bridge } from "./dev-bridge.mjs";

const legacy = { pid: 45601, startedAt: 1700000000000, port: "1422", token: "synthetic-bridge-token" };
const owner = { ...legacy, version: 1, ownerKey: "ab".repeat(32) };
const quiet = { quiet: true };

function fixture(t, record = owner) {
  const dir = mkdtempSync(join(tmpdir(), "vrccm-lifecycle-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const stateFile = join(dir, "devbridge.json");
  if (record) writeFileSync(stateFile, JSON.stringify(record), { mode: 0o600 });
  const calls = [], messages = [];
  return {
    stateFile, logFile: join(dir, "dev.log"), calls, messages, pid: 45602, startedAt: 1700000001000, env: {},
    now: () => 1700000002000, signals: new EventEmitter(), windows: true,
    sleep: async () => { throw new Error("unexpected wait"); },
    spawn: () => { throw new Error("unexpected launch"); },
    log: (message) => messages.push(message),
    pidStatus: (pid) => { calls.push(["pid", pid]); return "live"; },
    portClosed: async (port) => { calls.push(["closed", port]); return false; },
    connect: () => { calls.push(["connect"]); throw new Error("not the owner"); },
    endpointGone: async () => true,
    fetch: async () => {
      calls.push(["fetch"]);
      return { ok: true, status: 200, json: async () => ({ vr: true, steamvr: false }) };
    },
    killTree: (pid) => calls.push(["kill", pid]),
  };
}

test("even a plausible HTTP success cannot authorize a PID or a legacy tree kill", async (t) => {
  for (const record of [owner, legacy]) {
    const io = fixture(t, record);
    const result = await stop(quiet, io);
    assert.equal(result.state, "unverified");
    assert.ok(!io.calls.some(([name]) => name === "kill" || name === "fetch"));
    assert.ok(existsSync(io.stateFile));
    await assert.rejects(stop({ ...quiet, strict: true }, io));
  }
});

test("malformed and unsafe descriptors are not absence and cause no external actions", async (t) => {
  for (const bad of [
    { pid: 1 }, { pid: -5 }, { pid: 2 ** 31 }, { pid: 1.5 }, { startedAt: 0 }, { startedAt: "yesterday" },
    { token: "" }, { token: " \n" }, { port: "0" }, { port: "65536" }, { port: "1422@elsewhere" },
    { port: [1422] }, { version: 2 }, { ownerKey: "" }, { ownerKey: undefined },
  ]) {
    const io = fixture(t, { ...owner, ...bad });
    assert.equal((await stop(quiet, io)).state, "unverified");
    assert.deepEqual(io.calls, []);
  }
  const io = fixture(t);
  writeFileSync(io.stateFile, "{");
  assert.equal((await stop(quiet, io)).state, "unverified");
  assert.deepEqual(io.calls, []);
});

test("a dead PID alone cannot retire a launcher that may still be starting", async (t) => {
  const io = fixture(t);
  io.pidStatus = () => "dead";
  io.portClosed = async () => true;
  io.endpointGone = async () => false;
  assert.equal((await stop(quiet, io)).state, "unverified");
  assert.ok(existsSync(io.stateFile));
});

test("stale cleanup never removes a record replaced during verification", async (t) => {
  const io = fixture(t);
  io.pidStatus = () => "dead";
  io.portClosed = async () => {
    writeFileSync(io.stateFile, JSON.stringify(legacy));
    return true;
  };
  assert.equal((await stop(quiet, io)).state, "unverified");
  assert.deepEqual(JSON.parse(readFileSync(io.stateFile)), legacy);
});

test("only a missing descriptor is an absent no-op", async (t) => {
  const io = fixture(t, null);
  assert.equal((await stop({ ...quiet, strict: true }, io)).state, "absent");
  assert.deepEqual(io.calls, []);
});

test("strict stop retires a dead, disconnected launcher after a failed build, including legacy state", async (t) => {
  for (const record of [owner, legacy]) {
    const io = fixture(t, record);
    io.pidStatus = () => "dead";
    io.portClosed = async () => true;
    assert.equal((await stop({ ...quiet, strict: true }, io)).state, "stale");
    assert.equal(existsSync(io.stateFile), false);
    assert.deepEqual(io.calls, []);
  }
});

test("an unknown PID or an occupied/uncertain port is not stale, and dev:down fails visibly", async (t) => {
  for (const [pid, closed] of [["unknown", true], ["dead", false], ["dead", undefined], ["live", true]]) {
    const io = fixture(t);
    io.pidStatus = () => pid;
    io.portClosed = async () => closed;
    assert.notEqual(await stopCli(io), 0);
    assert.ok(existsSync(io.stateFile));
    assert.ok(!io.calls.some(([name]) => name === "kill" || name === "fetch"));
  }
});

function childProcess(pid) {
  const child = Object.assign(new EventEmitter(), {
    pid, exitCode: null, signalCode: null, stdout: new PassThrough(), stderr: new PassThrough(),
    unref() {},
    finish(code) {
      child.exitCode = code;
      child.stdout.end();
      child.stderr.end();
      child.emit("exit", code);
      child.emit("close", code);
    },
  });
  return child;
}

function launcher(t, io = fixture(t, null)) {
  const child = childProcess(51420);
  let accept;
  io.listen = async (path, handler) => {
    accept = handler;
    return () => { accept = undefined; };
  };
  io.connect = () => {
    const a = new PassThrough(), b = new PassThrough();
    const client = Duplex.from({ readable: a, writable: b });
    const server = Duplex.from({ readable: b, writable: a });
    accept(server);
    return client;
  };
  io.spawn = (file, args, options) => {
    io.calls.push(["spawn", file, args, options]);
    return child;
  };
  io.portClosed = async () => true;
  io.endpointGone = async () => !accept;
  child.kill = () => {
    io.calls.push(["child.kill", child.pid]);
    queueMicrotask(() => child.finish(1));
    return true;
  };
  const running = bridge(["--vr"], io);
  return { io, child, running, client: { ...io, pid: 45603 } };
}

const turn = () => new Promise((resolve) => setImmediate(resolve));

test("launcher removes only its own descriptor on build failure and never logs its token", async (t) => {
  const { io, child, running } = launcher(t);
  await turn();
  const state = JSON.parse(readFileSync(io.stateFile));
  child.finish(7);
  assert.equal(await running, 7);
  assert.equal(existsSync(io.stateFile), false);
  assert.ok(!io.messages.join(" ").includes(state.token));
  const [, , args, { env }] = io.calls.find(([call]) => call === "spawn");
  assert.deepEqual(args.slice(-4), ["tauri", "dev", "--features", "devbridge"]);
  assert.equal(env.VRCCM_DEV_BRIDGE_TOKEN, state.token);
  assert.equal(env.VITE_DEV_BRIDGE_TOKEN, state.token);
  assert.equal(env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS, "--remote-debugging-port=9222");
});

test("replaced ownership survives old launcher cleanup", async (t) => {
  const { io, child, running } = launcher(t);
  await turn();
  writeFileSync(io.stateFile, JSON.stringify(owner));
  child.finish(0);
  await running;
  assert.deepEqual(JSON.parse(readFileSync(io.stateFile)), owner);
});

test("cooperative stop binds PID, creation, token, port, key and current descriptor to the live child", async (t) => {
  const { io, child, running, client } = launcher(t);
  await turn();
  const state = JSON.parse(readFileSync(io.stateFile));
  for (const patch of [{ pid: 7012 }, { startedAt: state.startedAt - 1 }, { port: "18003" },
    { token: "wrong-token" }, { ownerKey: "dc".repeat(32) }]) {
    writeFileSync(io.stateFile, JSON.stringify({ ...state, ...patch }));
    assert.equal((await stop(quiet, client)).state, "unverified");
    assert.equal(child.exitCode, null);
  }
  writeFileSync(io.stateFile, JSON.stringify(state));
  assert.equal((await stop(quiet, client)).state, "stopped");
  assert.equal(await running, 0);
  assert.equal(existsSync(io.stateFile), false);
  assert.deepEqual(io.calls.filter(([call]) => call.includes("kill")), [["child.kill", 51420]]);
  assert.ok(!io.calls.some(([call]) => call === "fetch"));
  assert.equal((await stop({ ...quiet, strict: true }, client)).state, "absent");
});

test("dev-up refuses to reuse an unrelated HTTP responder or disclose the descriptor", async (t) => {
  const io = fixture(t);
  assert.notEqual(await up([], io), 0);
  assert.ok(!io.messages.join(" ").includes(owner.token));
  assert.deepEqual(io.calls.filter(([call]) => call === "fetch"), []);
});

test("status and UI rejoin verify a recorded owner before disclosing its bearer", async (t) => {
  for (const flag of ["--status", "--ui-only"]) {
    const io = fixture(t);
    assert.notEqual(await bridge([flag], io), 0);
    assert.ok(!io.calls.some(([name]) => name === "fetch"));
  }
});

test("status rejects a generic HTTP 200 and follows no redirects", async (t) => {
  const io = fixture(t, null);
  io.env.VRCCM_DEV_BRIDGE_TOKEN = owner.token;
  let options;
  io.fetch = async (_, input) => {
    options = input;
    return { ok: true, status: 200, json: async () => ({ ok: true }) };
  };
  assert.equal(await bridge(["--status"], io), 1);
  assert.equal(options.redirect, "error");
  assert.ok(!io.messages.join(" ").includes(owner.token));
});

test("a launcher lost during the capabilities probe cannot be reported ready", async (t) => {
  const { child, client, running } = launcher(t);
  await turn();
  client.fetch = async () => {
    client.pidStatus = () => "dead";
    return { status: 200, json: async () => ({ vr: true, steamvr: false }) };
  };
  assert.notEqual(await up([], client), 0);
  child.finish(0);
  await running;
});

test("status and re-use honor a verified launcher, with recorded bearer before shell bearer", async (t) => {
  const { io, client, child, running } = launcher(t);
  await turn();
  const state = JSON.parse(readFileSync(io.stateFile));
  client.env = { VRCCM_DEV_BRIDGE_TOKEN: "stale-shell-token" };
  client.fetch = async (url, options) => {
    assert.equal(url, "http://127.0.0.1:1422/invoke");
    assert.equal(options.headers.Authorization, `Bearer ${state.token}`);
    return { status: 200, json: async () => ({ vr: true, steamvr: false }) };
  };
  assert.equal(await bridge(["--status"], client), 0);
  assert.equal(await up([], client), 0);
  assert.ok(!io.messages.join(" ").includes(state.token));
  child.finish(0);
  await running;
});

for (const outcome of ["clean stop", "failed build", "stale"]) {
  test(`--fresh launches and verifies a new owner after ${outcome}`, async (t) => {
    const first = launcher(t);
    await turn();
    const { io, client } = first;
    if (outcome !== "clean stop") {
      first.child.finish(7);
      assert.equal(await first.running, 7);
    }
    if (outcome === "stale") {
      writeFileSync(io.stateFile, JSON.stringify(owner));
      client.pidStatus = (pid) => pid === owner.pid ? "dead" : "live";
    }
    let next, launch;
    client.spawn = (file, args, options) => {
      launch = { file, args, options, claimed: existsSync(io.stateFile) };
      next = launcher(t, { ...io, pid: 45604, startedAt: io.startedAt + 1, signals: new EventEmitter() });
      client.connect = next.client.connect;
      return childProcess(45604);
    };
    let waits = 0;
    client.sleep = async () => { assert.ok(++waits < 4); await turn(); };
    assert.equal(await up(["--fresh", "--vr"], client), 0);
    assert.equal(launch.claimed, false);
    assert.equal(launch.file, process.execPath);
    assert.ok(launch.args[0].endsWith("dev-bridge.mjs"));
    assert.equal(launch.options.detached, true);
    assert.equal(await first.running, outcome === "clean stop" ? 0 : 7);
    next.child.finish(0);
    await next.running;
  });
}

test("--fresh never spawns on unverified state; failed launches exit early, without log tails", async (t) => {
  const io = fixture(t);
  let launches = 0;
  io.spawn = () => {
    launches++;
    const child = childProcess(45611);
    queueMicrotask(() => child.finish(1));
    return child;
  };
  assert.equal(await up(["--fresh"], io), 1);
  assert.equal(launches, 0);
  rmSync(io.stateFile);
  writeFileSync(io.logFile, owner.token);
  io.sleep = turn;
  assert.equal(await up(["--fresh"], io), 1);
  assert.equal(launches, 1);
  assert.ok(!io.messages.join(" ").includes(owner.token));
});

test("stop does not claim success with a surviving listener or an unavailable child", async (t) => {
  for (const refused of [true, false]) {
    const { child, running, client } = launcher(t);
    await turn();
    if (refused) child.kill = () => false;
    else client.portClosed = async () => false;
    assert.notEqual(await stopCli(client), 0);
    if (refused) child.finish(1);
    await running;
  }
});

test("shutdown errors cannot produce a verified stop or leak child error details", async (t) => {
  const { io, child, client, running } = launcher(t);
  await turn();
  const { token } = JSON.parse(readFileSync(io.stateFile));
  child.kill = () => {
    queueMicrotask(() => {
      child.emit("error", new Error(token));
      child.finish(1);
    });
    return true;
  };
  assert.notEqual(await stopCli(client), 0);
  assert.equal(await running, 1);
  assert.ok(!io.messages.join(" ").includes(token));
});

test("the POSIX supervisor signals only its own detached group; UI-only never claims app ownership", async (t) => {
  const io = fixture(t, null);
  io.windows = false;
  const groups = [];
  io.signalGroup = (pid) => {
    groups.push(pid);
    queueMicrotask(() => child.finish(1));
    return true;
  };
  const { child, client, running } = launcher(t, io);
  await turn();
  const [, file, , options] = io.calls.find(([call]) => call === "spawn");
  assert.equal(file, "npx");
  assert.equal(options.detached, true);
  const before = readFileSync(io.stateFile, "utf8");
  const vite = childProcess(59000);
  let uiLaunch;
  client.spawn = (file, args, options) => {
    uiLaunch = { file, args, options };
    queueMicrotask(() => vite.finish(0));
    return vite;
  };
  assert.equal(await bridge(["--ui-only"], client), 0);
  assert.equal(uiLaunch.file, "npm");
  assert.deepEqual(uiLaunch.args, ["run", "dev"]);
  assert.equal(uiLaunch.options.env.VITE_DEV_BRIDGE_TOKEN, JSON.parse(before).token);
  assert.equal(readFileSync(io.stateFile, "utf8"), before);
  assert.equal(await stopCli(client), 0);
  assert.deepEqual(groups, [51420]);
  assert.equal(await running, 0);
});

test("startup cannot expose a pending listener or overwrite a competing launch", async (t) => {
  const io = fixture(t, null);
  let bind, closed = false, spawned = false;
  io.portClosed = async () => true;
  io.listen = () => new Promise((resolve) => { bind = () => resolve(() => { closed = true; }); });
  io.spawn = () => { spawned = true; throw new Error(); };
  const running = bridge([], io);
  await turn();
  assert.equal(existsSync(io.stateFile), false);
  writeFileSync(io.stateFile, JSON.stringify(owner), { flag: "wx" });
  bind();
  assert.notEqual(await running, 0);
  assert.equal(spawned, false);
  assert.equal(closed, true);
  assert.deepEqual(JSON.parse(readFileSync(io.stateFile)), owner);
});

test("spawn failure leaves no descriptor and cannot print the thrown message", async (t) => {
  const io = fixture(t, null);
  io.env.VRCCM_DEV_BRIDGE_TOKEN = owner.token;
  io.listen = async () => () => {};
  io.portClosed = async () => true;
  io.spawn = () => { throw new Error(owner.token); };
  assert.equal(await bridge([], io), 1);
  assert.equal(existsSync(io.stateFile), false);
  assert.ok(!io.messages.join(" ").includes(owner.token));
});

test("check:all remains the direct check entry point alongside Vitest", () => {
  const { scripts } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(scripts["check:all"], "node scripts/check.mjs");
  assert.equal(scripts.test, "vitest run");
});

for (const [name, parse, flag] of [["check", checkOptions, "--test"], ["up", upOptions, "--fresh"]]) {
  test(`${name} ignores --vr without dropping ${flag} or permitting unknown flags`, () => {
    assert.deepEqual(parse(["--vr"]), parse([]));
    assert.deepEqual(parse([flag, "--vr"]), parse([flag]));
    assert.equal(parse(["--unknown"]), null);
    if (flag === "--test") assert.equal(parse([flag, flag]), null);
  });
}
