import { act, Children, createElement, isValidElement, type ComponentProps, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { authAccount, authLogin, authLogout, authTwoFactor, ownUserId, settingsGet, settingsSet, settingsTest } from "./api";
import { AccountPanel } from "./components/AccountPanel";
import type { Settings } from "./types";
import { loadOwnUserId, resetOwnUserId, subscribeOwnUserId, useOwnUserId } from "./useOwnUserId";
import { SettingsView } from "./views/SettingsView";

vi.mock("./api", () => ({
  authAccount: vi.fn(), authLogin: vi.fn(), authLogout: vi.fn(), authTwoFactor: vi.fn(),
  ownUserId: vi.fn(), settingsGet: vi.fn(), settingsSet: vi.fn(), settingsTest: vi.fn(),
}));
vi.mock("./components/ImportDialog", () => ({ ImportDialog: () => null }));
vi.mock("./components/VrcxPanel", () => ({ VrcxPanel: () => null }));

// Node has no DOM. Mount real hooks and effects, but stop at the returned JSX
// so that we can drive the form handlers without installing a DOM emulator.
let root: Root;
let settings: ReactNode;
let panel: ReactNode;
let identity: string;
const nav = { registerCapture: () => () => {} } as unknown as ComponentProps<typeof SettingsView>["nav"];

function elements(node: ReactNode): React.ReactElement<Record<string, any>>[] {
  return Children.toArray(node).flatMap((child) =>
    isValidElement<{ children?: ReactNode }>(child) ? [child, ...elements(child.props.children)] : [],
  );
}

function PanelProbe(props: ComponentProps<typeof AccountPanel>) {
  panel = AccountPanel(props);
  return null;
}

function SettingsProbe() {
  settings = SettingsView({ active: false, nav, token: 0, state: null });
  const account = elements(settings).find((child) => child.type === AccountPanel);
  return account ? createElement(PanelProbe, { ...account.props as ComponentProps<typeof AccountPanel>, key: account.key }) : null;
}

function LaunchProbe() {
  identity = useOwnUserId();
  return null;
}

const saved: Settings = {
  hasAuthCookie: true, hasTwoFactorCookie: true, cookieRevision: 0,
  tagMaps: [], pictureFolders: [], autoAddWorlds: false, loadError: null,
};

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("window", { HTMLIFrameElement: class {} });
  const ownerDocument = { nodeType: 9, defaultView: window, addEventListener() {} };
  root = createRoot({ nodeType: 1, tagName: "DIV", ownerDocument, addEventListener() {} } as unknown as Element);
  vi.mocked(settingsGet).mockResolvedValue(saved);
  vi.mocked(settingsSet).mockImplementation(async (_tags, _folders, _autoAdd, cookies) => {
    const current = await settingsGet();
    return cookies ? { ...current, cookieRevision: current.cookieRevision + 1 } : current;
  });
  vi.mocked(authAccount).mockResolvedValue({ userId: "usr_first", displayName: "First" });
  vi.mocked(settingsTest).mockResolvedValue({ ok: true, code: "ok", message: "ok", name: null });
});

afterEach(async () => {
  await act(async () => root.unmount());
  resetOwnUserId();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

async function editCookie(value: string, index = 0) {
  const field = elements(settings).filter((item) => item.type === "textarea")[index];
  await act(async () => field.props.onChange({ target: { value } }));
}

async function click(tree: ReactNode, label: string) {
  const button = elements(tree).find((item) => item.type === "button" && item.props.children === label)!;
  expect(button.props.disabled).not.toBe(true);
  await act(async () => button.props.onClick());
}

it.each([["authCookie", "second", 0], ["twoFactorCookie", "other", 1]] as const)(
  "manual replacement of %s rechecks the account even when both cookies remain set", async (key, value, index) => {
    const listener = vi.fn();
    const unsubscribe = subscribeOwnUserId(listener);
    try {
      await act(async () => root.render(createElement(SettingsProbe)));
      await editCookie(value, index);
      vi.mocked(authAccount).mockResolvedValue({ userId: "usr_second", displayName: "Second" });
      await click(settings, "Save cookies");
      expect(settingsSet).toHaveBeenCalledExactlyOnceWith([], [], false, { [key]: value });
      expect(listener).toHaveBeenCalledTimes(1);
      expect(authAccount).toHaveBeenCalledTimes(2);
      expect(elements(panel).some((item) => item.props.children === "Second")).toBe(true);
      expect(elements(settings).filter((item) => item.type === "textarea").map((item) => item.props.value))
        .toEqual(["", ""]);
    } finally {
      unsubscribe();
    }
  },
);

it("never pre-fills stored credentials in the manual cookie fields", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  expect(elements(settings).filter((item) => item.type === "textarea").map((item) => item.props.value))
    .toEqual(["", ""]);
});

it("does not reset the account for a normalized no-op or failed save", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  await editCookie(" first ");
  vi.mocked(settingsSet).mockResolvedValueOnce(saved);
  await click(settings, "Save cookies");
  await editCookie("other");
  vi.mocked(settingsSet).mockRejectedValueOnce("write failed");
  await click(settings, "Save cookies");
  expect(authAccount).toHaveBeenCalledTimes(1);
});

it("drops an old launch identity while the replacement is pending on the same mount", async () => {
  let resolveStale!: (value: string) => void;
  let resolveNew!: (value: string) => void;
  vi.mocked(ownUserId).mockResolvedValueOnce("usr_first")
    .mockReturnValueOnce(new Promise((resolve) => { resolveStale = resolve; }))
    .mockReturnValueOnce(new Promise((resolve) => { resolveNew = resolve; }));
  await act(async () => root.render(createElement(LaunchProbe)));
  expect(identity).toBe("usr_first");
  await act(async () => resetOwnUserId());
  expect(identity).toBe("");
  await act(async () => {
    resetOwnUserId();
    resolveStale("usr_stale");
  });
  expect(identity).toBe("");
  await act(async () => resolveNew("usr_new"));
  expect(identity).toBe("usr_new");
});

it("rechecks a log fallback while mounted, retaining it through a failed refresh", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  const listener = vi.fn();
  const unsubscribe = subscribeOwnUserId(listener);
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  try {
    vi.mocked(ownUserId).mockResolvedValueOnce("usr_log").mockRejectedValueOnce("offline").mockResolvedValue("usr_new");
    await act(async () => root.render(createElement(LaunchProbe)));
    expect(identity).toBe("usr_log");
    await act(async () => vi.advanceTimersByTimeAsync(60_000).then(() => {}));
    expect(ownUserId).toHaveBeenCalledTimes(2);
    expect(identity).toBe("usr_log");
    await act(async () => vi.advanceTimersByTimeAsync(120_000).then(() => {}));
    expect(identity).toBe("usr_new");
    expect(listener).not.toHaveBeenCalled();
    await act(async () => root.render(null));
    await vi.advanceTimersByTimeAsync(600_000);
    expect(ownUserId).toHaveBeenCalledTimes(3);
  } finally {
    unsubscribe();
    error.mockRestore();
    vi.useRealTimers();
  }
});

it("does not save a rejected cookie again after the initial account check clears it", async () => {
  let complete!: (value: null) => void;
  vi.mocked(authAccount).mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }));
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false, cookieRevision: 1 });
  await act(async () => complete(null));
  await click(settings, "Save");
  expect(settingsSet).toHaveBeenCalledExactlyOnceWith([], [], false, undefined);
});

it("shows account check errors rather than silently treating a failed write as logout", async () => {
  vi.mocked(authAccount).mockRejectedValueOnce("write failed");
  await act(async () => root.render(createElement(SettingsProbe)));
  expect(elements(panel).some((item) => item.props.children === "write failed")).toBe(true);
});

it.each(["success", "local write failure", "remote failure"])(
  "holds launch identity empty from logout dispatch through reconciliation: %s", async (outcome) => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const localFailed = outcome === "local write failure";
    const next = localFailed ? saved : { ...saved, hasAuthCookie: false, cookieRevision: 1 };
    let finish!: () => void;
    let readBack!: () => void;
    const logout = new Promise<void>((resolve) => { finish = resolve; });
    const refresh = new Promise<void>((resolve) => { readBack = resolve; });
    let atDispatch: Promise<string> | undefined;
    vi.mocked(authLogout).mockImplementationOnce(async () => {
      atDispatch = loadOwnUserId();
      await logout;
      if (outcome !== "success") throw new Error(outcome);
    });
    vi.mocked(ownUserId).mockResolvedValue("usr_first");
    const mount = (key: string) => root.render([
      createElement(SettingsProbe, { key: "settings" }), createElement(LaunchProbe, { key }),
    ]);
    try {
      await act(async () => mount("grid"));
      expect(identity).toBe("usr_first");
      vi.mocked(settingsGet).mockReturnValueOnce(refresh.then(() => next));
      await click(panel, "Sign out");
      expect(await atDispatch).toBe("");
      expect(identity).toBe("");
      await act(async () => mount("drawer"));
      await act(async () => { await vi.advanceTimersByTimeAsync(300_000); });
      expect(identity).toBe("");
      expect(ownUserId).toHaveBeenCalledTimes(1);

      await act(async () => finish());
      expect(settingsGet).toHaveBeenCalledTimes(2);
      expect(identity).toBe("");
      expect(ownUserId).toHaveBeenCalledTimes(1);
      if (!localFailed) {
        vi.mocked(ownUserId).mockResolvedValue("usr_log");
        vi.mocked(authAccount).mockResolvedValue(null);
      }
      await act(async () => readBack());
      expect(ownUserId).toHaveBeenCalledTimes(2);
      expect(identity).toBe(localFailed ? "usr_first" : "usr_log");
      expect(elements(panel).some((item) => item.props.children === (localFailed ? "Sign out" : "Sign in"))).toBe(true);
    } finally {
      await act(async () => { finish(); readBack(); });
      vi.useRealTimers();
    }
  },
);

it("ignores a launch lookup that started before logout and resolves during it", async () => {
  let resolveOld!: (value: string) => void;
  let finish!: () => void;
  vi.mocked(ownUserId).mockReturnValueOnce(new Promise((resolve) => { resolveOld = resolve; })).mockResolvedValue("");
  vi.mocked(authLogout).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await act(async () => root.render([createElement(SettingsProbe, { key: "settings" }), createElement(LaunchProbe, { key: "grid" })]));
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false, cookieRevision: 1 });
  await click(panel, "Sign out");
  try {
    await act(async () => resolveOld("usr_first"));
    expect(identity).toBe("");
    expect(ownUserId).toHaveBeenCalledTimes(1);
  } finally {
    await act(async () => finish());
  }
  expect(ownUserId).toHaveBeenCalledTimes(2);
  expect(identity).toBe("");
});

it("keeps logout retryable after a failed write", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(authLogout).mockRejectedValueOnce("write failed");
  await click(panel, "Sign out");
  expect(elements(panel).some((item) => item.props.children === "write failed")).toBe(true);
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false, cookieRevision: 1 });
  await click(panel, "Sign out");
  expect(authLogout).toHaveBeenCalledTimes(2);
  expect(elements(panel).some((item) => item.props.children === "Sign in")).toBe(true);
});

it("never restores the old draft on a save after logout", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(authLogout).mockResolvedValueOnce(undefined);
  vi.mocked(settingsGet).mockRejectedValueOnce("read failed");
  await click(panel, "Sign out");
  const save = elements(settings).find((item) => item.props.children === "Save")!;
  if (!save.props.disabled) await click(settings, "Save");
  expect(vi.mocked(settingsSet).mock.calls.every(([, , , cookies]) => cookies === undefined)).toBe(true);
});

it("reconciles a local logout if the remote session could not be closed", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(authLogout).mockRejectedValueOnce("remote logout failed");
  vi.mocked(authAccount).mockResolvedValue(null);
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false, cookieRevision: 1 });
  const listener = vi.fn();
  const unsubscribe = subscribeOwnUserId(listener);
  try {
    await click(panel, "Sign out");
    expect(listener).toHaveBeenCalledTimes(1);
    expect(elements(panel).some((item) => item.props.children === "Sign in")).toBe(true);
    expect(elements(settings).some((item) => item.props.children === "remote logout failed")).toBe(true);
  } finally {
    unsubscribe();
  }
});

it("reconciles a changed device cookie even if fetching the account afterwards failed", async () => {
  vi.mocked(authAccount).mockResolvedValue(null);
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false });
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(authLogin).mockResolvedValueOnce({ account: null, requiresTwoFactor: ["totp"], remembered: false });
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, cookieRevision: 1 });
  const submit = () => elements(panel).find((item) => item.type === "form")!.props.onSubmit({ preventDefault() {} });
  await act(async () => submit());
  vi.mocked(authTwoFactor).mockRejectedValueOnce("account unavailable");
  vi.mocked(authAccount).mockResolvedValue({ userId: "usr_second", displayName: "Second" });
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, cookieRevision: 2 });
  await act(async () => submit());
  expect(authTwoFactor).toHaveBeenCalledTimes(1);
  expect(elements(settings).filter((item) => item.type === "textarea")[1].props.value).toBe("");
  expect(elements(panel).some((item) => item.props.children === "Second")).toBe(true);
});

it("does not submit cookies when saving preferences during a challenge", async () => {
  vi.mocked(authAccount).mockResolvedValue(null);
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, hasAuthCookie: false });
  await act(async () => root.render(createElement(SettingsProbe)));
  vi.mocked(authLogin).mockResolvedValueOnce({ account: null, requiresTwoFactor: ["totp"], remembered: false });
  vi.mocked(settingsGet).mockResolvedValue({ ...saved, cookieRevision: 1 });
  const form = elements(panel).find((item) => item.type === "form")!;
  await act(async () => form.props.onSubmit({ preventDefault() {} }));
  await click(settings, "Save");
  expect(settingsSet).toHaveBeenCalledExactlyOnceWith([], [], false, undefined);
});

it("keeps a manual draft out of Save and Test, and sends an explicit clear on Save cookies", async () => {
  await act(async () => root.render(createElement(SettingsProbe)));
  await editCookie("unsaved-token");
  await click(settings, "Save");
  const worldField = elements(settings).find((item) => item.type === "input" && item.props.value === "")!;
  await act(async () => worldField.props.onChange({ target: { value: "wrld_fixture" } }));
  await click(settings, "Test");
  expect(settingsTest).toHaveBeenCalledExactlyOnceWith("wrld_fixture");
  expect(vi.mocked(settingsSet).mock.calls.map(([, , , cookies]) => cookies)).toEqual([undefined, undefined]);
  const clear = elements(settings).find((item) => item.type === "input" && item.props.type === "checkbox")!;
  await act(async () => clear.props.onChange({ target: { checked: true } }));
  await click(settings, "Save cookies");
  expect(settingsSet).toHaveBeenLastCalledWith([], [], false, { authCookie: "" });
});
