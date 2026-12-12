CREATE TABLE IF NOT EXISTS worlds (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    author_id TEXT NOT NULL DEFAULT '',
    author_name TEXT NOT NULL DEFAULT '',
    capacity INTEGER,
    recommended_capacity INTEGER,
    release_status TEXT NOT NULL DEFAULT '',
    image_url TEXT NOT NULL DEFAULT '',
    thumbnail_image_url TEXT NOT NULL DEFAULT '',
    thumbnail_path TEXT,
    created_at TEXT,
    updated_at TEXT,
    publication_date TEXT,
    labs_publication_date TEXT,
    visits INTEGER,
    api_favorite_count INTEGER,
    preview_youtube_id TEXT,
    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
    added_at TEXT NOT NULL,
    last_refreshed_at TEXT,
    favorited INTEGER NOT NULL DEFAULT 0 CHECK (favorited IN (0, 1)),
    fetch_error TEXT,
    last_visited_at TEXT,
    note TEXT NOT NULL DEFAULT '',
    visit_count INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS tags (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE
);

CREATE TABLE IF NOT EXISTS world_tags (
    world_id TEXT NOT NULL REFERENCES worlds(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK (source IN ('user', 'api')),
    PRIMARY KEY (world_id, tag_id, source)
);

CREATE INDEX IF NOT EXISTS idx_world_tags_tag ON world_tags(tag_id);
CREATE INDEX IF NOT EXISTS idx_worlds_added ON worlds(added_at);
CREATE INDEX IF NOT EXISTS idx_worlds_favorited ON worlds(favorited);
CREATE INDEX IF NOT EXISTS idx_worlds_visited ON worlds(last_visited_at);

CREATE VIRTUAL TABLE IF NOT EXISTS worlds_fts USING fts5(
    name,
    description,
    author_name,
    note,
    content='worlds',
    content_rowid='rowid'
);

CREATE TRIGGER IF NOT EXISTS worlds_ai AFTER INSERT ON worlds BEGIN
    INSERT INTO worlds_fts(rowid, name, description, author_name, note)
    VALUES (new.rowid, new.name, new.description, new.author_name, new.note);
END;

CREATE TRIGGER IF NOT EXISTS worlds_ad AFTER DELETE ON worlds BEGIN
    INSERT INTO worlds_fts(worlds_fts, rowid, name, description, author_name, note)
    VALUES ('delete', old.rowid, old.name, old.description, old.author_name, old.note);
END;

CREATE TRIGGER IF NOT EXISTS worlds_au AFTER UPDATE ON worlds BEGIN
    INSERT INTO worlds_fts(worlds_fts, rowid, name, description, author_name, note)
    VALUES ('delete', old.rowid, old.name, old.description, old.author_name, old.note);
    INSERT INTO worlds_fts(rowid, name, description, author_name, note)
    VALUES (new.rowid, new.name, new.description, new.author_name, new.note);
END;

CREATE TABLE IF NOT EXISTS saved_filters (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    query TEXT NOT NULL DEFAULT '',
    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
    never_visited INTEGER NOT NULL DEFAULT 0 CHECK (never_visited IN (0, 1)),
    untagged INTEGER NOT NULL DEFAULT 0 CHECK (untagged IN (0, 1)),
    exclude TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(exclude)),
    sort TEXT NOT NULL DEFAULT 'added',
    author_id TEXT NOT NULL DEFAULT '',
    author_name TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pictures (
    path TEXT PRIMARY KEY,
    file_name TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    taken_at TEXT,
    width INTEGER,
    height INTEGER,
    world_id TEXT NOT NULL DEFAULT '',
    world_name TEXT NOT NULL DEFAULT '',
    author_id TEXT NOT NULL DEFAULT '',
    author_name TEXT NOT NULL DEFAULT '',
    instance_id TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    players TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(players)),
    search_text TEXT NOT NULL DEFAULT '',
    indexed_at TEXT NOT NULL,
    favorited INTEGER NOT NULL DEFAULT 0 CHECK (favorited IN (0, 1))
);

CREATE INDEX IF NOT EXISTS idx_pictures_world ON pictures(world_id);
CREATE INDEX IF NOT EXISTS idx_pictures_taken ON pictures(taken_at);
CREATE INDEX IF NOT EXISTS idx_pictures_world_name ON pictures(world_name);
CREATE INDEX IF NOT EXISTS idx_pictures_favorited ON pictures(favorited);

-- One row per picture that has been through the thumbnail pipeline. The row is
-- a cache, not a source of truth: a tile is only usable while `file_size` and
-- `modified_at` match the `pictures` row, so a replaced file invalidates its
-- tile without hashing anything. `thumb_file` is NULL when decoding failed and
-- `error` says why; such a row is not retried until the source changes, which
-- keeps a corrupt file from being re-decoded on every request.
CREATE TABLE IF NOT EXISTS picture_thumbs (
    path TEXT PRIMARY KEY,
    file_size INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    thumb_file TEXT,
    error TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS log_offsets (
    path TEXT PRIMARY KEY,
    position INTEGER NOT NULL
);

-- One row per world entry, including worlds that are not in the library. The
-- library holds what the user chose to keep; this holds where they actually
-- went. Deliberately no foreign key to worlds: removing a world from the
-- library must not erase the fact that it was visited.
--
-- (world_id, entered_at) is unique because the log is re-read from the start
-- on launch, so the same entry line is parsed many times. The log stamp is the
-- natural key that makes those repeats collapse instead of accumulating.
--
-- `entered_at` is local wall-clock without an offset, because that is what the
-- VRChat log prints. VRCX stores the same moment in UTC, so an import converts
-- before inserting; otherwise the two would not collide on the unique key.
--
-- `duration_ms` is how long the session lasted. NULL means the length is
-- unknown, and unknown is left unknown: a visit with no leave line and no
-- surviving log is not guessed at from the next visit, because that gap also
-- contains menu time and time away from VRChat. `source` says which side
-- recorded the row so an import can be audited and re-run safely.
CREATE TABLE IF NOT EXISTS world_visits (
    id INTEGER PRIMARY KEY,
    world_id TEXT NOT NULL,
    world_name TEXT NOT NULL DEFAULT '',
    location TEXT NOT NULL DEFAULT '',
    entered_at TEXT NOT NULL,
    duration_ms INTEGER,
    source TEXT NOT NULL DEFAULT 'log' CHECK (source IN ('log', 'vrcx')),
    UNIQUE (world_id, entered_at)
);

CREATE INDEX IF NOT EXISTS idx_world_visits_world ON world_visits(world_id);
CREATE INDEX IF NOT EXISTS idx_world_visits_entered ON world_visits(entered_at);
CREATE INDEX IF NOT EXISTS idx_world_visits_source ON world_visits(source);

-- Small key/value side table for state that has to survive a restart and is
-- not worth a table of its own. Currently just the visit in progress, which
-- used to live only in memory and was therefore lost on every restart.
CREATE TABLE IF NOT EXISTS app_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
