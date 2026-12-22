import { invoke } from "@tauri-apps/api/core";
import { startDrag } from "@crabnebula/tauri-plugin-drag";
import { openPath, openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";

import type {
  Account,
  AddOutcome,
  ImportReport,
  SavedFilter,
  SearchArgs,
  Settings,
  TagCount,
  TagMap,
  TestResult,
  World,
  VrchatSearchPage,
  IndexReport,
  LoginResult,
  Picture,
  PictureDetail,
  PictureSort,
  Presence,
  RecentVisit,
  VisitEntry,
  VisitStats,
  VrcxPreview,
  VrcxReport,
  VrcxStatus,
  VrcxWorldFavorites,
  WorldPictures,
  MonthCount,
  ReceiptPreview,
  OverlayStatus,
  Capabilities,
  RefreshReport,
  ThumbHit,
  ThumbStats,
} from "./types";

export function worldsSearch(query: SearchArgs): Promise<World[]> {
  return invoke("worlds_search", { query });
}

export function worldsVrchatSearch(query: string, offset: number): Promise<VrchatSearchPage> {
  return invoke("worlds_vrchat_search", { query, offset });
}

/** The full public world, without writing it into the library. */
export function worldPreview(id: string): Promise<World> {
  return invoke("world_preview", { id });
}

export function worldGet(id: string): Promise<World> {
  return invoke("world_get", { id });
}

export function worldThumbnail(id: string, repair = false): Promise<string | null> {
  return invoke("world_thumbnail", repair ? { id, repair } : { id });
}

export function worldAdd(input: string): Promise<AddOutcome> {
  return invoke("world_add", { input });
}

export function worldsImport(text: string, tags: string[]): Promise<ImportReport> {
  return invoke("worlds_import", { text, tags });
}

export function worldsImportCancel(): Promise<void> {
  return invoke("worlds_import_cancel");
}

export function worldRefresh(id: string): Promise<AddOutcome> {
  return invoke("world_refresh", { id });
}

export function worldSetFavorite(id: string, favorited: boolean): Promise<World> {
  return invoke("world_set_favorite", { id, favorited });
}

export function worldDelete(id: string): Promise<void> {
  return invoke("world_delete", { id });
}

export function worldSetTags(id: string, tags: string[]): Promise<World> {
  return invoke("world_set_tags", { id, tags });
}

export function worldSetNote(id: string, note: string): Promise<World> {
  return invoke("world_set_note", { id, note });
}

export function worldsSetTags(ids: string[], add: string[], remove: string[]): Promise<number> {
  return invoke("worlds_set_tags", { ids, add, remove });
}

export function worldsDelete(ids: string[]): Promise<number> {
  return invoke("worlds_delete", { ids });
}

export function worldsRefresh(ids: string[]): Promise<RefreshReport> {
  return invoke("worlds_refresh", { ids });
}

export function tagsList(): Promise<string[]> {
  return invoke("tags_list");
}

export function tagsSummary(query: SearchArgs): Promise<TagCount[]> {
  return invoke("tags_summary", { query });
}

/** Rename a user tag and its subtree, merging into an existing name. Resolves to worlds changed. */
export function tagsRename(from: string, to: string): Promise<number> {
  return invoke("tags_rename", { from, to });
}

/** Delete a user tag and its subtree. Resolves to worlds changed. */
export function tagsDelete(name: string): Promise<number> {
  return invoke("tags_delete", { name });
}

export function savedFiltersList(): Promise<SavedFilter[]> {
  return invoke("saved_filters_list");
}

export function savedFiltersSave(filter: SavedFilter): Promise<SavedFilter> {
  return invoke("saved_filters_save", { filter });
}

export function savedFiltersDelete(id: number): Promise<void> {
  return invoke("saved_filters_delete", { id });
}

export function settingsGet(): Promise<Settings> {
  return invoke("settings_get");
}

export type CookieUpdate = { authCookie?: string; twoFactorCookie?: string };

export function settingsSet(
  tagMaps: TagMap[],
  pictureFolders: string[],
  autoAddWorlds: boolean,
  cookies?: CookieUpdate,
): Promise<Settings> {
  return invoke("settings_set", {
    update: { tagMaps, pictureFolders, autoAddWorlds, ...cookies },
  });
}

export function settingsTest(worldId: string): Promise<TestResult> {
  return invoke("settings_test", { worldId });
}

export function picturesGet(path: string): Promise<PictureDetail> {
  return invoke("pictures_get", { path });
}

export function picturesForWorld(worldId: string, limit?: number): Promise<WorldPictures> {
  return invoke("world_pictures", { worldId, limit });
}

export function picturesSearch(
  query: string,
  sort: PictureSort,
  worldId: string,
  months: string[],
  includeWithoutMetadata: boolean,
  includeStickers: boolean,
  favoritedOnly: boolean,
): Promise<Picture[]> {
  return invoke("pictures_search", {
    query: { query, sort, worldId, months, includeWithoutMetadata, includeStickers, favoritedOnly },
  });
}

export function picturesMonths(
  query: string,
  worldId: string,
  includeWithoutMetadata: boolean,
  includeStickers: boolean,
  favoritedOnly: boolean,
): Promise<MonthCount[]> {
  return invoke("pictures_months", { query, worldId, includeWithoutMetadata, includeStickers, favoritedOnly });
}

export function pictureSetFavorite(path: string, favorited: boolean): Promise<PictureDetail> {
  return invoke("picture_set_favorite", { path, favorited });
}

export function picturesCount(): Promise<number> {
  return invoke("pictures_count");
}

/** The signed-in user's id, or an empty string when no cookie is set. */
export function ownUserId(): Promise<string> {
  return invoke("own_user_id");
}

/** Who is signed in, or null when there is no usable cookie. */
export function authAccount(): Promise<Account | null> {
  return invoke("auth_account");
}

/** Sign in with a VRChat username and password. Resolves to a 2FA challenge when one is due. */
export function authLogin(username: string, password: string): Promise<LoginResult> {
  return invoke("auth_login", { username, password });
}

/** Answer a 2FA challenge. `kind` is `totp`, `otp` (recovery code) or `emailOtp`. */
export function authTwoFactor(kind: string, code: string): Promise<LoginResult> {
  return invoke("auth_two_factor", { kind, code });
}

/** Invalidate the session and forget the cookie. */
export function authLogout(): Promise<void> {
  return invoke("auth_logout");
}

/** Remove VRChat's metadata from a screenshot's PNG, then re-index it. */
export function pictureStripMetadata(path: string): Promise<boolean> {
  return invoke("picture_strip_metadata", { path });
}

/** Upload a screenshot to the VRChat gallery. Resolves to the new print id. */
export function pictureUpload(path: string): Promise<string> {
  return invoke("picture_upload", { path });
}

/** Show a file in Explorer with the file itself selected. */
export function revealFile(path: string): Promise<void> {
  return revealItemInDir(path);
}

/**
 * Start an operating-system drag for a local file, so it can be dropped into
 * another app.
 *
 * This is a native drag, not an HTML5 one: the webview cannot hand a real file
 * to another process, so the plugin drives the platform's drag loop and the
 * drop target receives a normal file path. The file's own image is used as the
 * drag preview, which is what makes the gesture read as "moving the picture".
 */
export function dragFile(path: string): Promise<void> {
  return startDrag({ item: [path], icon: path });
}

export function picturesReindex(): Promise<IndexReport> {
  return invoke("pictures_reindex");
}

/**
 * Cached tiles for the given pictures; misses are queued for rendering.
 *
 * `replace` marks the caller as the owner of the viewport (the gallery). Its
 * request replaces the pending viewport work, which is how scrolling cancels
 * jobs for rows the user has left behind. Other surfaces (the viewer's hero and
 * neighbours, a world's strip) pass `false` so they add to the queue instead of
 * cancelling a screenful of cards that nothing will ask about again.
 */
export function thumbsRequest(paths: string[], replace = true): Promise<ThumbHit[]> {
  return invoke("thumbs_request", { paths, replace });
}

/**
 * Drop a tile the grid could not load.
 *
 * `settle` writes a permanent error instead of rendering the picture again.
 */
export function thumbsInvalidate(path: string, settle: boolean): Promise<void> {
  return invoke("thumbs_invalidate", { path, settle });
}

/** Pause or resume slow background tile rendering, e.g. while the viewer is open. */
export function thumbsBackfill(enabled: boolean): Promise<void> {
  return invoke("thumbs_backfill", { enabled });
}

export function thumbsStats(): Promise<ThumbStats> {
  return invoke("thumbs_stats");
}

export function picturesReindexIfEmpty(): Promise<IndexReport> {
  return invoke("pictures_reindex_if_empty");
}

export function presenceGet(): Promise<Presence | null> {
  return invoke("presence_get");
}

export function worldVisits(id: string): Promise<VisitStats> {
  return invoke("world_visits", { id });
}

export function worldVisitHistory(id: string, limit?: number): Promise<VisitEntry[]> {
  return invoke("world_visit_history", { id, limit });
}

export function visitsRecent(limit?: number | "all"): Promise<RecentVisit[]> {
  return invoke("visits_recent", limit === "all" ? { all: true } : { limit });
}

/** Whether VRCX's database can be found, and how much was imported before. */
export function vrcxStatus(): Promise<VrcxStatus> {
  return invoke("vrcx_status");
}

export function vrcxWorldFavorites(browse: boolean): Promise<VrcxWorldFavorites | null> {
  return invoke("vrcx_world_favorites", { browse });
}

/** What an import would do, without doing it. */
export function vrcxPreview(path?: string): Promise<VrcxPreview> {
  return invoke("vrcx_preview", { path });
}

export function vrcxImport(path?: string): Promise<VrcxReport> {
  return invoke("vrcx_import", { path });
}

/** Remove imported visits, keeping the ones the log recorded. */
export function vrcxClear(): Promise<number> {
  return invoke("vrcx_clear");
}

/**
 * Render the VR receipt for a picture and return where the PNG landed.
 *
 * Milestone 1 has no headset output yet, so this is how the overlay's real data
 * path is exercised: it reads the picture's library row, maps it to a receipt,
 * and writes the panel to a file. Omit `path` to use the newest picture.
 */
export function vrReceiptPreview(path?: string): Promise<ReceiptPreview> {
  return invoke("vr_receipt_preview", { path });
}

/** How the SteamVR overlay is doing. */
export function vrOverlayStatus(): Promise<OverlayStatus> {
  return invoke("vr_overlay_status");
}

/** What this build can do, so the UI can hide actions that would fail. */
export function capabilities(): Promise<Capabilities> {
  return invoke("capabilities");
}

/** Open the log folder, for attaching a log to a bug report. */
export function logsOpen(): Promise<string> {
  return invoke("logs_open");
}

export function openExternal(url: string): Promise<void> {
  return openUrl(url);
}

/** Open a local file with the OS default application. */
export function openFile(path: string): Promise<void> {
  return openPath(path);
}
