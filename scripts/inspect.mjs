#!/usr/bin/env node
/**
 * Drive the *real* VRCCM window (WebView2) over its DevTools port.
 *
 * This deliberately does almost nothing. Cursor's built-in browser tool is
 * better at everything else — richer accessibility snapshots, clicking by ref,
 * typing, screenshots that land in the conversation — and it reaches the same
 * Rust backend through the dev bridge, so commands behave identically.
 *
 * Two things it structurally cannot do, and those are the only reasons this
 * script still exists:
 *
 *  1. Tauri events. In a plain browser the `listen` shim returns 0 and never
 *     fires, so `picture-added`, `world-added`, `world-visited` and the import
 *     progress stream are untestable there. This attaches to the real window,
 *     where those events actually fire.
 *  2. The real renderer. `browser_take_screenshot` captures Chromium; the app
 *     ships WebView2, which differs in font metrics, image decode and CSS
 *     support. `shot` is the only way to see what the user sees.
 *
 *   npm run inspect -- eval "document.title"
 *   npm run inspect -- shot out.png
 *   npm run inspect -- status
 *
 * `eval` prints JSON. `shot` writes a PNG. `status` asks the bridge for
 * capabilities and picture count.
 *
 * The token and port come from `.cursor/hooks/state/devbridge.json`, written by
 * `scripts/dev-bridge.mjs`, so nothing has to be passed by hand.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const stateFile = join(root, ".cursor", "hooks", "state", "devbridge.json");

function state() {
  try {
    return JSON.parse(readFileSync(stateFile, "utf8"));
  } catch {
    console.error(`No ${stateFile}. Start the app with \`npm run dev:up\` first.`);
    process.exit(1);
  }
}

const { token, port } = state();
const [command, ...rest] = process.argv.slice(2);

/** Run a Tauri command through the dev bridge. */
async function invoke(cmd, args = {}) {
  const response = await fetch(`http://127.0.0.1:${port}/invoke`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    body: JSON.stringify({ cmd, args }),
  });
  const body = await response.json();
  if (!response.ok) throw new Error(body.error ?? `bridge ${response.status}`);
  return body;
}

/** Open a debugger session against the real WebView2 window. */
async function connect() {
  const targets = await (await fetch("http://127.0.0.1:9222/json")).json();
  const page = targets.find((target) => target.type === "page" && target.url.includes(":1420"));
  if (!page) {
    console.error(
      "No page on :1420 with a debugger. The app must be running; `npm run dev:up`\n" +
        "sets the debug port when it launches it.",
    );
    process.exit(1);
  }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const pending = new Map();
  ws.onmessage = (event) => {
    const message = JSON.parse(event.data);
    const resolve = pending.get(message.id);
    if (resolve) {
      pending.delete(message.id);
      resolve(message);
    }
  };
  await new Promise((resolve) => (ws.onopen = resolve));
  const send = (method, params = {}) =>
    new Promise((resolve) => {
      const myId = ++id;
      pending.set(myId, resolve);
      ws.send(JSON.stringify({ id: myId, method, params }));
    });
  const evaluate = async (expression) => {
    const result = await send("Runtime.evaluate", {
      expression,
      returnByValue: true,
      awaitPromise: true,
    });
    if (result.result?.exceptionDetails) {
      throw new Error(result.result.exceptionDetails.exception?.description ?? "eval failed");
    }
    return result.result?.result?.value;
  };
  return { send, evaluate, close: () => ws.close() };
}

switch (command) {
  case "eval": {
    const session = await connect();
    console.log(JSON.stringify(await session.evaluate(rest.join(" ")), null, 2));
    session.close();
    break;
  }
  case "shot": {
    const out = rest[0];
    if (!out) {
      console.error("usage: npm run inspect -- shot <file.png>");
      process.exit(1);
    }
    const session = await connect();
    // Let the page settle: fonts and thumbnails arrive after the first paint.
    await new Promise((resolve) => setTimeout(resolve, 800));
    const shot = await session.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(out, Buffer.from(shot.result.data, "base64"));
    console.log(`wrote ${out}`);
    session.close();
    break;
  }
  case "status": {
    const caps = await invoke("capabilities");
    const count = await invoke("pictures_count");
    console.log(JSON.stringify({ bridge: `up on :${port}`, capabilities: caps, pictures: count }, null, 2));
    break;
  }
  default:
    console.error(
      "usage: npm run inspect -- <eval|shot|status> [args]\n" +
        "  eval <js>       evaluate JS in the real window (use for event checks)\n" +
        "  shot <file.png> screenshot the real WebView2 renderer\n" +
        "  status          ask the bridge for capabilities and picture count\n" +
        "\n" +
        "For clicking, typing, snapshots and visual checks use the built-in\n" +
        "browser tool instead: it is better at all of them and reaches the same\n" +
        "backend through the dev bridge.",
    );
    process.exit(1);
}
