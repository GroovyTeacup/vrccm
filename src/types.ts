/** One public world from a VRChat name search, before it is added to the library. */
export type VrchatWorldHit = {
  id: string;
  name: string;
  authorId: string;
  authorName: string;
  favorites: number | null;
  visits: number | null;
  thumbnailUrl: string;
  description: string;
  capacity: number | null;
  publicationDate: string | null;
  platforms: string[];
  authorTags: string[];
  inLibrary: boolean;
};

export type VrchatSearchPage = {
  hits: VrchatWorldHit[];
  offset: number;
  hasMore: boolean;
};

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
  /** Free text the user wrote about this world. Local only. */
  note: string;
  visitCount: number;
  userTags: string[];
  apiTags: string[];
};

export type VisitStats = {
  count: number;
  firstAt: string | null;
  lastAt: string | null;
  /** Time spent, summed over the visits whose length is known. A floor. */
  totalMs: number;
  /** How many of the visits have a known length. */
  timedCount: number;
};

export type VisitEntry = {
  enteredAt: string;
  durationMs: number | null;
  source: "log" | "vrcx";
};

export type VrcxWorldFavorites = {
  path: string;
  categories: { name: string; worldIds: string[] }[];
};

export type VrcxStatus = {
  found: boolean;
  path: string | null;
  importedVisits: number;
};

export type VrcxPreview = {
  path: string;
  rowsTotal: number;
  rowsUsable: number;
  worlds: number;
  firstAt: string | null;
  lastAt: string | null;
  totalMs: number;
  newVisits: number;
  backfilled: number;
  unchanged: number;
};

export type VrcxReport = {
  rowsTotal: number;
  rowsUsable: number;
  inserted: number;
  backfilled: number;
  unchanged: number;
  skipped: number;
  totalMs: number;
};

export type RecentVisit = {
  worldId: string;
  worldName: string;
  lastAt: string;
  count: number;
  inLibrary: boolean;
  thumbnailPath: string | null;
  thumbnailImageUrl: string | null;
  totalMs: number;
  photoCount: number;
};

export type VisitSort = {
  key: "visited" | "myvisits" | "timespent" | "photos" | "name";
  inverted: boolean;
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
  /** Only worlds with no entry in the visit history. */
  neverVisited: boolean;
  /** Only worlds with no user tags; VRChat's own tags do not count. */
  untagged: boolean;
  /** Chip ids to invert, e.g. `["standalonewindows"]` for "not PC". */
  exclude: string[];
  authorId: string;
  authorName: string;
  /** A sort key, optionally prefixed with `-` to invert its natural direction. */
  sort: string;
};

export type SortKey =
  | "added"
  | "name"
  | "updated"
  | "visits"
  | "favorites"
  | "created"
  | "visited"
  | "myvisits"
  | "timespent"
  | "photos";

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
  /** Only worlds with no entry in the visit history. */
  neverVisited: boolean;
  /** Only worlds with no user tags; VRChat's own tags do not count. */
  untagged: boolean;
  /** Chip ids that are inverted in this filter, e.g. "not PC". */
  exclude: string[];
  authorId: string;
  authorName: string;
  /** A sort key, optionally prefixed with `-` to invert its natural direction. */
  sort: string;
};

export type TagMap = {
  authorTag: string;
  userTag: string;
};

export type Settings = {
  hasAuthCookie: boolean;
  hasTwoFactorCookie: boolean;
  cookieRevision: number;
  tagMaps: TagMap[];
  pictureFolders: string[];
  autoAddWorlds: boolean;
  loadError: string | null;
};

/** The signed-in VRChat account. */
export type Account = {
  userId: string;
  displayName: string;
};

/** What a sign-in attempt came back with. */
export type LoginResult = {
  /** Set once signed in. */
  account: Account | null;
  /** Outstanding challenges, e.g. `["emailOtp"]`. Empty once signed in. */
  requiresTwoFactor: string[];
  /** True when a remembered device cookie meant no challenge was needed. */
  remembered: boolean;
};

export type ImportFailure = {
  input: string;
  message: string;
  /** A library write succeeded before the item failed. Absent on older bridges. */
  saved?: boolean;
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
  /** Absolute path to a cached tile, or null while it is still being made. */
  thumb: string | null;
  favorited: boolean;
};

/** One answer from `thumbs_request`, and the payload of a `picture-thumbs` event. */
export type ThumbHit = {
  path: string;
  /** Absolute path to the tile file; null when it could not be decoded. */
  thumb: string | null;
  /** Set when the miss is permanent. Absent means the tile is still outstanding. */
  failed?: boolean;
};

export type ThumbStats = {
  total: number;
  ready: number;
};

export type WorldPictures = {
  total: number;
  pictures: Picture[];
};

export type PicturePlayer = {
  id: string;
  displayName: string;
};

export type PictureDetail = Omit<Picture, "thumb"> & {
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

/**
 * The result of a VR receipt preview: where the panel PNG was written, and the
 * caption text that went into it. Milestone 1 has no headset output, so this is
 * how the overlay's data path is inspected.
 */
export type ReceiptPreview = {
  /** Where the render was written, or empty when a headset took the panel. */
  png: string;
  worldName: string;
  subtitle: string;
  status: string;
  inLibrary: boolean;
  picture: string;
  /** Whether a headset accepted the panel. False is normal with no HMD attached. */
  overlay: boolean;
  /** The overlay thread's state, explaining `overlay`. */
  overlayState: OverlayStatus;
};

export type OverlayStatus =
  | { state: "unavailable"; detail: string }
  /** No SteamVR session to attach to. The app never starts SteamVR itself. */
  | { state: "waitingForSteamVR" }
  | { state: "waitingForHeadset" }
  | { state: "ready" }
  | { state: "failed"; detail: string };

/** What the running build can do. */
export type Capabilities = {
  /** Always true: the SteamVR overlay is part of every build. */
  vr: boolean;
  /** Whether the SteamVR runtime was found. False still allows PNG previews. */
  steamvr: boolean;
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

/** One world that failed during a bulk refresh. */
export type RefreshFailure = {
  id: string;
  name: string;
  message: string;
};

/** The result of a bulk refresh: how many worked, and what did not. */
export type RefreshReport = {
  refreshed: number;
  failed: RefreshFailure[];
};

/** Progress for one world during a bulk refresh. */
export type RefreshProgress = {
  index: number;
  total: number;
  id: string;
  name: string;
  ok: boolean;
  message: string;
};
