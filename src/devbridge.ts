/**
 * Browser fallback for the Tauri IPC layer, for development.
 *
 * The app talks to Rust only through `invoke`, and images go through
 * `convertFileSrc` — both are lookups on `window.__TAURI_INTERNALS__`, which
 * only exists inside a Tauri webview. Opening the Vite dev server in an
 * ordinary browser therefore renders a UI with no data, and browser tooling
 * cannot crawl it.
 *
 * This module installs a stand-in for that object when the app is running
 * outside Tauri, forwarding commands to the `devbridge` HTTP server. Nothing
 * else in the frontend changes: every existing `invoke` and `convertFileSrc`
 * call keeps working, and in a real webview this module does nothing at all.
 *
 * Requirements: the Rust side must be built with the `devbridge` feature and
 * started with `VRCCM_DEV_BRIDGE_TOKEN` set, and the frontend must be started
 * with the same token. `node scripts/dev-bridge.mjs` does both.
 *
 * Not everything can be bridged: Tauri events (`listen`) are native-only, so
 * they become inert — the UI loads its data through commands, but live updates
 * such as presence and newly added pictures do not arrive until a refresh.
 */

type InvokeArgs = Record<string, unknown> | undefined;

const base = (import.meta.env.VITE_DEV_BRIDGE_URL ?? "http://127.0.0.1:1422").replace(/\/$/, "");
const token = import.meta.env.VITE_DEV_BRIDGE_TOKEN;

/** True when this page is a real Tauri webview rather than a plain browser. */
export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

function invoke(cmd: string, args: InvokeArgs = {}, token: string): Promise<unknown> {
  // Plugin commands live in native code, so they cannot be dispatched by the
  // bridge. The ones the app actually uses are reproduced here.
  if (cmd === "plugin:event|listen" || cmd === "plugin:event|unlisten") {
    return Promise.resolve(0);
  }
  if (cmd === "plugin:opener|open_url") {
    window.open(String(args?.url ?? ""), "_blank", "noopener");
    return Promise.resolve(null);
  }
  if (cmd === "plugin:opener|open_path") {
    console.info("[devbridge] open_path is native-only:", args?.path);
    return Promise.resolve(null);
  }
  if (cmd === "plugin:opener|reveal_item_in_dir") {
    console.info("[devbridge] reveal_item_in_dir is native-only:", args?.path);
    return Promise.resolve(null);
  }
  if (cmd === "plugin:drag|start_drag") {
    console.info("[devbridge] start_drag is native-only:", args?.item);
    return Promise.resolve(null);
  }

  return fetch(`${base}/invoke`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    body: JSON.stringify({ cmd, args }),
  }).then(async (response) => {
    const body = await response.json().catch(() => ({ error: response.statusText }));
    if (!response.ok) {
      throw (body as { error?: string }).error ?? `devbridge ${response.status}`;
    }
    return body;
  });
}

function convertFileSrc(path: string, token: string): string {
  return `${base}/file?token=${encodeURIComponent(token)}&path=${encodeURIComponent(path)}`;
}

if (!inTauri) {
  if (!token && import.meta.env.DEV) {
    // Loud, because the alternative is a silently empty UI that looks like a
    // backend bug.
    console.error(
      "[devbridge] No VITE_DEV_BRIDGE_TOKEN. Run `node scripts/dev-bridge.mjs` so the " +
        "frontend and the Rust bridge share a token, or run the app with `npx tauri dev`.",
    );
  }
  // A production build opened outside Tauri has no token, so it keeps the old
  // behaviour (the real API throws) instead of installing a fallback that would
  // only 401.
  if (token || import.meta.env.DEV) install(token ?? "");
}

function install(token: string) {
  let callbackId = 0;
  (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
    invoke: (cmd: string, args: InvokeArgs = {}) => invoke(cmd, args, token),
    convertFileSrc: (path: string) => convertFileSrc(path, token),
    // `listen` registers a callback by id; nothing ever calls it here, but the
    // API needs a number to hand back.
    transformCallback: () => ++callbackId,
    unregisterCallback: () => {},
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
  };
  (window as unknown as { __TAURI_EVENT_PLUGIN_INTERNALS__: unknown }).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: () => {},
  };
}
