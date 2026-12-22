import { listen } from "@tauri-apps/api/event";
import { act, Children, createElement, isValidElement, type ComponentProps, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { App } from "../App";
import { settingsGet, settingsSet, vrcxClear, vrcxImport, vrcxPreview, vrcxStatus, vrcxWorldFavorites, worldsImport } from "../api";
import { SettingsView } from "../views/SettingsView";
import { WorldsView } from "../views/WorldsView";
import { ImportDialog } from "./ImportDialog";
import { TagField } from "./TagField";
import { VrcxFavoritesPicker } from "./VrcxFavoritesPicker";
import { VrcxPanel } from "./VrcxPanel";

vi.mock("@tauri-apps/api/core", () => ({ invoke: async () => null }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("../views/WorldsView", () => ({ WorldsView: () => null }));
vi.mock("../views/PicturesView", () => ({ PicturesView: () => null }));
vi.mock("../api", () => ({
  settingsGet: async () => ({ hasAuthCookie: false, hasTwoFactorCookie: false, cookieRevision: 0, tagMaps: [], pictureFolders: [], autoAddWorlds: false, loadError: null }),
  settingsSet: vi.fn(), worldsImport: vi.fn(),
  vrcxStatus: vi.fn(), vrcxPreview: vi.fn(), vrcxImport: vi.fn(), vrcxClear: vi.fn(), vrcxWorldFavorites: vi.fn(),
}));

let root: Root;
let worlds: ComponentProps<typeof WorldsView>;
let settings: ReactNode;
let panel: ReactNode;
let dialog: ReactNode;

let favorites: ReactNode;

function FavoritesProbe(props: ComponentProps<typeof VrcxFavoritesPicker>) {
  favorites = VrcxFavoritesPicker(props);
  return null;
}

function DialogProbe(props: ComponentProps<typeof ImportDialog>) {
  dialog = ImportDialog(props);
  const picker = elements(dialog).find((item) => item.type === VrcxFavoritesPicker)!;
  return createElement(FavoritesProbe, picker.props as ComponentProps<typeof VrcxFavoritesPicker>);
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
  vi.mocked(vrcxWorldFavorites).mockResolvedValue(null);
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

it("adds selected VRCX worlds once without changing pasted CSV or starting an import", async () => {
  const existing = "wrld_00000000-0000-4000-8000-000000000001";
  const added = "wrld_00000000-0000-4000-8000-000000000002";
  const csv = `Name,ID\r\n"Pool, ${added}" ,${existing}`;
  vi.mocked(vrcxWorldFavorites).mockResolvedValueOnce({ path: "fixture.sqlite3", categories: [
    { name: "Games", worldIds: [existing, added] },
    { name: "Scenic", worldIds: [added] },
  ] });
  await openWorldImport();
  const textarea = () => elements(dialog).find((item) => item.type === "textarea")!;
  const button = (label: string) => elements(favorites).find((item) => item.type === "button" && item.props.children === label)!;
  await act(async () => textarea().props.onChange({ target: { value: csv } }));
  await act(async () => button("VRCX Local Favorites ▾").props.onClick());
  const boxes = () => elements(favorites).filter((item) => item.props.type === "checkbox");
  await act(async () => boxes()[1].props.onChange());
  await act(async () => boxes()[2].props.onChange());
  expect(textarea().props.value).toBe(csv);
  await act(async () => button("Add to list").props.onClick());
  expect(textarea().props.value).toBe(`${csv}\r\n${added}`);
  expect(button("VRCX Local Favorites ▾").props["aria-expanded"]).toBe(false);
  expect(boxes().every((box) => !box.props.checked)).toBe(true);
  expect(worldsImport).not.toHaveBeenCalled();
  vi.mocked(worldsImport).mockResolvedValue({ added: 2, updated: 0, cancelled: false, duplicates: 0, failed: [] });
  await submitWorldImport();
  expect(worldsImport).toHaveBeenCalledWith(`${csv}\r\n${added}`, []);
});

it("can browse when no VRCX database was detected and leaves pasted input alone on failure", async () => {
  await openWorldImport();
  const browse = () => elements(favorites).find((item) => item.props.children === "Choose VRCX database…")!;
  vi.mocked(vrcxWorldFavorites).mockRejectedValueOnce("Not a VRCX database");
  await act(async () => browse().props.onClick());
  expect(elements(favorites).find((item) => item.props.role === "alert")?.props.children).toBe("Not a VRCX database");
  expect(elements(dialog).find((item) => item.type === "textarea")?.props.value).toBe("wrld_fixture_a\nwrld_fixture_b");
  vi.mocked(vrcxWorldFavorites).mockResolvedValueOnce({ path: "backup.db", categories: [] });
  await act(async () => browse().props.onClick());
  expect(elements(favorites).some((item) => item.props.children === "No local world favorites found.")).toBe(true);
  expect(vi.mocked(vrcxWorldFavorites).mock.calls).toEqual([[false], [true], [true]]);
});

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

it("starts a fresh import in the same dialog and keeps the loaded VRCX categories", async () => {
  const next = "wrld_00000000-0000-4000-8000-000000000001";
  vi.mocked(vrcxWorldFavorites).mockResolvedValueOnce({ path: "fixture.sqlite3", categories: [{ name: "Games", worldIds: [next] }] });
  vi.mocked(worldsImport).mockResolvedValue({ added: 1, updated: 0, cancelled: false, duplicates: 0, failed: [] });
  const input = () => elements(dialog).find((item) => item.type === "textarea")!;
  const tags = () => elements(dialog).find((item) => item.type === TagField)!;
  const pickerButton = (label: string) => elements(favorites).find((item) => item.type === "button" && item.props.children === label)!;
  await openWorldImport();
  await act(async () => tags().props.onChange(["First batch"]));
  await act(async () => pickerButton("VRCX Local Favorites ▾").props.onClick());
  await act(async () => elements(favorites).find((item) => item.props.type === "checkbox")!.props.onChange());
  await submitWorldImport();
  const newImport = elements(dialog).find((item) => item.type === "button" && item.props.children === "New import");
  expect(newImport).toBeDefined();
  await submitWorldImport();
  expect(worldsImport).toHaveBeenCalledTimes(1);
  await act(async () => newImport!.props.onClick());
  expect(input().props.value).toBe("");
  expect(tags().props.tags).toEqual([]);
  expect(elements(dialog).some((item) => item.props.className === "notice")).toBe(false);
  await act(async () => pickerButton("VRCX Local Favorites ▾").props.onClick());
  await act(async () => elements(favorites).find((item) => item.props.type === "checkbox")!.props.onChange());
  await act(async () => pickerButton("Add to list").props.onClick());
  expect(input().props.value).toBe(next);
  await submitWorldImport();
  expect(worldsImport).toHaveBeenCalledTimes(2);
  expect(worldsImport).toHaveBeenNthCalledWith(1, "wrld_fixture_a\nwrld_fixture_b", ["First batch"]);
  expect(worldsImport).toHaveBeenNthCalledWith(2, next, []);
  expect(vrcxWorldFavorites).toHaveBeenCalledTimes(1);
  expect(worlds.revision).toBe(2);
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
