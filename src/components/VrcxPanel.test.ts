import { listen } from "@tauri-apps/api/event";
import { act, Children, createElement, isValidElement, type ComponentProps, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { App } from "../App";
import { settingsGet, settingsSet, vrcxClear, vrcxImport, vrcxPreview, vrcxStatus, worldsImport } from "../api";
import { SettingsView } from "../views/SettingsView";
import { WorldsView } from "../views/WorldsView";
import { ImportDialog } from "./ImportDialog";
import { VrcxPanel } from "./VrcxPanel";

vi.mock("@tauri-apps/api/core", () => ({ invoke: async () => null }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("../views/WorldsView", () => ({ WorldsView: () => null }));
vi.mock("../views/PicturesView", () => ({ PicturesView: () => null }));
vi.mock("../api", () => ({
  settingsGet: async () => ({ hasAuthCookie: false, hasTwoFactorCookie: false, cookieRevision: 0, tagMaps: [], pictureFolders: [], autoAddWorlds: false, loadError: null }),
  settingsSet: vi.fn(), worldsImport: vi.fn(),
  vrcxStatus: vi.fn(), vrcxPreview: vi.fn(), vrcxImport: vi.fn(), vrcxClear: vi.fn(),
}));

let root: Root;
let worlds: ComponentProps<typeof WorldsView>;
let settings: ReactNode;
let panel: ReactNode;
let dialog: ReactNode;

function DialogProbe(props: ComponentProps<typeof ImportDialog>) {
  dialog = ImportDialog(props);
  return null;
}

function elements(node: ReactNode): React.ReactElement<Record<string, any>>[] {
  return Children.toArray(node).flatMap((child) =>
    isValidElement<{ children?: ReactNode }>(child) ? [child, ...elements(child.props.children)] : [],
  );
}

// Keep the real hooks and callback chain, stopping at the props sent to Worlds.
function Probe() {
  const app = elements(App());
  worlds = app.find((item) => item.type === WorldsView)!.props as typeof worlds;
  settings = SettingsView(app.find((item) => item.type === SettingsView)!.props as ComponentProps<typeof SettingsView>);
  const children = elements(settings);
  panel = VrcxPanel(children.find((item) => item.type === VrcxPanel)!.props as ComponentProps<typeof VrcxPanel>);
  const importer = children.find((item) => item.type === ImportDialog);
  return importer ? createElement(DialogProbe, importer.props as ComponentProps<typeof ImportDialog>) : null;
}

async function click(label: string) {
  const button = elements(panel).find((item) => item.type === "button" && item.props.children === label)!;
  expect(button.props.disabled).not.toBe(true);
  await act(async () => button.props.onClick());
}

function notices() {
  return elements([settings, panel]).filter((item) => item.type === "p" && item.props.className === "notice")
    .map((item) => Children.toArray(item.props.children).join("")).join(" ");
}

const status = { found: true, path: "fixture.sqlite3", importedVisits: 1 };
const report = { rowsTotal: 2, rowsUsable: 2, inserted: 2, backfilled: 0, skipped: 0, unchanged: 0, totalMs: 120_000 };

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("window", Object.assign(new EventTarget(), {
    HTMLIFrameElement: class {}, requestAnimationFrame: () => 0, cancelAnimationFrame() {},
  }));
  const ownerDocument = { nodeType: 9, defaultView: window, addEventListener() {} };
  root = createRoot({ nodeType: 1, tagName: "DIV", ownerDocument, addEventListener() {} } as unknown as Element);
  vi.mocked(listen).mockResolvedValue(() => {});
  vi.mocked(settingsSet).mockImplementation(settingsGet);
  vi.mocked(vrcxStatus).mockResolvedValue(status);
  vi.mocked(vrcxPreview).mockResolvedValue({
    path: status.path, rowsTotal: 2, rowsUsable: 2, worlds: 1, firstAt: null, lastAt: null,
    totalMs: 120_000, newVisits: 2, backfilled: 0, unchanged: 0,
  });
  await act(async () => root.render(createElement(Probe)));
  await act(async () => worlds.onOpenSettings());
  expect(worlds.active).toBe(false);
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

it("notifies hidden Worlds once per successful import and removal on the same mount", async () => {
  vi.mocked(vrcxImport).mockResolvedValue(report);
  vi.mocked(vrcxStatus).mockResolvedValueOnce({ ...status, importedVisits: 3 }).mockResolvedValue({ ...status, importedVisits: 0 });
  vi.mocked(vrcxClear).mockResolvedValue(3);
  await click("Check what would import");
  expect(worlds.revision).toBe(0);
  await click("Import");
  expect(worlds.revision).toBe(1);
  expect(notices()).toContain("Imported 2 visits");
  await click("Remove imported visits");
  expect(worlds.revision).toBe(2);
  expect(notices()).toContain("Removed 3 imported visits");
  expect(notices()).not.toContain("Imported 2 visits");
});

it("reports the removal count, not import success, and discards the pre-clear preview", async () => {
  await click("Check what would import");
  vi.mocked(vrcxClear).mockResolvedValue(1);
  vi.mocked(vrcxStatus).mockResolvedValue({ ...status, importedVisits: 0 });
  await click("Remove imported visits");
  expect(notices()).toBe("Removed 1 imported visit.");
  expect(elements(panel).some((item) => item.props.children === "Import")).toBe(false);
  expect(worlds.revision).toBe(1);
});

it("notifies Worlds for a duration-only import even if the status refresh fails", async () => {
  await click("Check what would import");
  vi.mocked(vrcxImport).mockResolvedValue({ ...report, inserted: 0, backfilled: 2 });
  vi.mocked(vrcxStatus).mockRejectedValueOnce("status unavailable");
  await click("Import");
  expect(worlds.revision).toBe(1);
  expect(notices()).toContain("2 missing durations");
  expect(elements(panel).some((item) => item.props.children === "status unavailable")).toBe(true);
});

it("does not announce success or refresh Worlds for failed writes", async () => {
  vi.mocked(vrcxImport).mockRejectedValueOnce("import failed");
  vi.mocked(vrcxClear).mockRejectedValueOnce("removal failed");
  await click("Check what would import");
  await click("Import");
  await click("Cancel");
  await click("Remove imported visits");
  expect(worlds.revision).toBe(0);
  expect(notices()).toBe("");
});

async function openWorldImport() {
  const open = elements(settings).find((item) => item.type === "button" && item.props.children === "Import worlds")!;
  await act(async () => open.props.onClick());
  const input = elements(dialog).find((item) => item.type === "textarea")!;
  await act(async () => input.props.onChange({ target: { value: "wrld_fixture_a\nwrld_fixture_b" } }));
}

async function submitWorldImport() {
  const form = elements(dialog).find((item) => item.type === "form")!;
  await act(async () => form.props.onSubmit({ preventDefault() {} }));
}

it.each([
  { added: 2, updated: 0, cancelled: false, revision: 1 },
  { added: 0, updated: 2, cancelled: false, revision: 1 },
  { added: 1, updated: 0, cancelled: true, revision: 1 },
  { added: 0, updated: 1, cancelled: true, revision: 1 },
  { added: 0, updated: 0, cancelled: true, revision: 0 },
  { added: 0, updated: 0, cancelled: false, revision: 0 },
])("world import: $added added, $updated updated, cancelled=$cancelled → revision $revision", async ({ revision, ...counts }) => {
  const failed = revision === 0 && !counts.cancelled ? [{ input: "wrld_fixture_a", message: "unavailable" }] : [];
  vi.mocked(worldsImport).mockResolvedValue({ ...counts, duplicates: 0, failed });
  await openWorldImport();
  await submitWorldImport();
  expect(elements(dialog).some((item) => item.props.children === "Close")).toBe(true);
  expect(worlds.revision).toBe(revision);
});

it("refreshes Worlds when saving succeeded but attaching import tags failed", async () => {
  const failed = [{ input: "wrld_fixture_a", message: "Tag write failed", saved: true }];
  vi.mocked(worldsImport).mockResolvedValue({ added: 0, updated: 0, cancelled: false, duplicates: 0, failed });
  await openWorldImport();
  await submitWorldImport();
  expect(worlds.revision).toBe(1);
  expect(elements(dialog).some((item) => item.props.children === "Close")).toBe(true);
});

it("lets the user retry a failed progress subscription without starting the import twice", async () => {
  await openWorldImport();
  vi.mocked(listen).mockRejectedValueOnce(new Error("progress unavailable"));
  await submitWorldImport();
  expect(elements(dialog).some((item) => item.props.children === "progress unavailable")).toBe(true);
  expect(elements(dialog).find((item) => item.props.type === "submit")!.props.disabled).toBe(false);
  expect(worldsImport).not.toHaveBeenCalled();
  expect(worlds.revision).toBe(0);

  const unlisten = vi.fn();
  vi.mocked(listen).mockResolvedValueOnce(unlisten);
  vi.mocked(worldsImport).mockResolvedValue({ added: 1, updated: 1, cancelled: false, duplicates: 0, failed: [] });
  await submitWorldImport();
  expect(unlisten).toHaveBeenCalledTimes(1);
  expect(worlds.revision).toBe(1);
});
