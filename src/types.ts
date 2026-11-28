export type World = {
  id: string;
  name: string;
  description: string;
  authorId: string;
  authorName: string;
  capacity: number | null;
  recommendedCapacity: number | null;
  releaseStatus: string;
  imageUrl: string;
  thumbnailImageUrl: string;
  thumbnailPath: string | null;
  createdAt: string | null;
  updatedAt: string | null;
  publicationDate: string | null;
  labsPublicationDate: string | null;
  visits: number | null;
  apiFavoriteCount: number | null;
  previewYoutubeId: string | null;
  platforms: string[];
  addedAt: string;
  lastRefreshedAt: string | null;
  favorited: boolean;
  fetchError: string | null;
  lastVisitedAt: string | null;
  visitCount: number;
  userTags: string[];
  apiTags: string[];
};

export type VisitStats = {
  count: number;
  firstAt: string | null;
  lastAt: string | null;
};

export type RecentVisit = {
  worldId: string;
  worldName: string;
  lastAt: string;
  count: number;
  inLibrary: boolean;
};

export type AddOutcome = {
  world: World;
  ok: boolean;
  code: string;
  message: string;
};

export type SearchArgs = {
  query: string;
  tags: string[];
  platforms: string[];
  releaseStatuses: string[];
  favoritedOnly: boolean;
  authorId: string;
  authorName: string;
  sort: SortKey;
};

export type SortKey =
  | "added"
  | "name"
  | "updated"
  | "visits"
  | "favorites"
  | "created"
  | "visited"
  | "myvisits";

export type Presence = {
  worldId: string;
  worldName: string;
  location: string;
  inLibrary: boolean;
};

export type TagCount = {
  name: string;
  count: number;
  source: "user" | "api";
};

export type SavedFilter = {
  id: number;
  name: string;
  query: string;
  tags: string[];
  platforms: string[];
  releaseStatuses: string[];
  favoritedOnly: boolean;
  authorId: string;
  authorName: string;
  sort: SortKey;
};

export type TagMap = {
  authorTag: string;
  userTag: string;
};

export type Settings = {
  authCookie: string;
  twoFactorCookie: string;
  tagMaps: TagMap[];
  pictureFolders: string[];
  autoAddWorlds: boolean;
  loadError: string | null;
};

export type ImportFailure = {
  input: string;
  message: string;
};

export type ImportReport = {
  added: number;
  updated: number;
  duplicates: number;
  cancelled: boolean;
  failed: ImportFailure[];
};

export type ImportProgress = {
  index: number;
  total: number;
  added: number;
  updated: number;
  id: string;
  name: string;
  code: "working" | "added" | "updated" | "cached" | "failed";
  ok: boolean;
  message: string;
};

export type TestResult = {
  ok: boolean;
  code: string;
  message: string;
  name: string | null;
};

export type Picture = {
  path: string;
  fileName: string;
  takenAt: string | null;
  width: number | null;
  height: number | null;
  worldId: string;
  worldName: string;
  authorId: string;
  authorName: string;
};

export type WorldPictures = {
  total: number;
  pictures: Picture[];
};

export type PicturePlayer = {
  id: string;
  displayName: string;
};

export type PictureDetail = Picture & {
  fileSize: number;
  instanceId: string;
  note: string;
  players: PicturePlayer[];
};

export type PictureSort = "taken" | "world" | "author" | "file";

export type MonthCount = {
  month: string;
  count: number;
};

export type IndexProgress = {
  done: number;
  total: number;
  published: number;
};

export type IndexReport = {
  added: number;
  updated: number;
  unchanged: number;
  removed: number;
  failed: number;
  messages: string[];
};
