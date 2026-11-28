import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

import type {
  AddOutcome,
  ImportReport,
  SavedFilter,
  SearchArgs,
  Settings,
  TagCount,
  TagMap,
  TestResult,
  World,
  IndexReport,
  Picture,
  PictureDetail,
  PictureSort,
  Presence,
  RecentVisit,
  VisitStats,
  WorldPictures,
  MonthCount,
} from "./types";

export function worldsSearch(query: SearchArgs): Promise<World[]> {
  return invoke("worlds_search", { query });
}

export function worldGet(id: string): Promise<World> {
  return invoke("world_get", { id });
}

export function worldThumbnail(id: string): Promise<string | null> {
  return invoke("world_thumbnail", { id });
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

export function tagsList(): Promise<string[]> {
  return invoke("tags_list");
}

export function tagsSummary(): Promise<TagCount[]> {
  return invoke("tags_summary");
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

export function settingsSet(
  authCookie: string,
  twoFactorCookie: string,
  tagMaps: TagMap[],
  pictureFolders: string[],
  autoAddWorlds: boolean,
): Promise<Settings> {
  return invoke("settings_set", {
    update: { authCookie, twoFactorCookie, tagMaps, pictureFolders, autoAddWorlds },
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
): Promise<Picture[]> {
  return invoke("pictures_search", {
    query: { query, sort, worldId, months, includeWithoutMetadata, includeStickers },
  });
}

export function picturesMonths(
  query: string,
  worldId: string,
  includeWithoutMetadata: boolean,
  includeStickers: boolean,
): Promise<MonthCount[]> {
  return invoke("pictures_months", { query, worldId, includeWithoutMetadata, includeStickers });
}

export function picturesCount(): Promise<number> {
  return invoke("pictures_count");
}

export function picturesReindex(): Promise<IndexReport> {
  return invoke("pictures_reindex");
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

export function visitsRecent(limit?: number): Promise<RecentVisit[]> {
  return invoke("visits_recent", { limit });
}

export function openExternal(url: string): Promise<void> {
  return openUrl(url);
}
