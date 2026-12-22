use std::{fs, path::Path};

use rusqlite::Connection;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

use crate::{
    db::{self, SearchQuery},
    pictures, vrcx,
};

mod seed;
mod wire;

const W002: &str = "wrld_00000000-0000-4000-8000-000000000002";

struct DomainHost {
    connection: Connection,
    // Keep Windows from renaming or deleting the database while SQLite owns it.
    _database: fs::File,
    writable: bool,
    drawer: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    #[serde(deserialize_with = "fixture_search_query")]
    query: SearchQuery,
}

// The fixture admits only known keys; the real DTO owns field types and defaults.
fn fixture_search_query<'de, D>(deserializer: D) -> Result<SearchQuery, D::Error>
where
    D: serde::Deserializer<'de>,
{
    const FIELDS: &[&str] = &[
        "query",
        "tags",
        "platforms",
        "releaseStatuses",
        "favoritedOnly",
        "neverVisited",
        "untagged",
        "exclude",
        "authorId",
        "authorName",
        "sort",
    ];
    let Value::Object(fields) = Value::deserialize(deserializer)? else {
        return Err(serde::de::Error::custom("expected a query object"));
    };
    if let Some(key) = fields.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(serde::de::Error::unknown_field(key, FIELDS));
    }
    serde_json::from_value(Value::Object(fields)).map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FavoriteArgs {
    id: String,
    favorited: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TileArgs {
    paths: Vec<String>,
    replace: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackfillArgs {
    enabled: bool,
}

const DRAWER_COMMANDS: &[&str] = &[
    "pictures_get",
    "thumbs_request",
    "thumbs_backfill",
    "capabilities",
];
const MEDIA_NAMES: &[&str] = &["P042.png", "P043.png", "P099.png"];

fn picture_path(db: &Connection, path: &str) -> Result<(), String> {
    if !path
        .strip_prefix("photos/")
        .is_some_and(|name| MEDIA_NAMES.contains(&name))
        || pictures::get(db, path)?.is_none()
    {
        return Err("picture is not in the fixture".into());
    }
    Ok(())
}

// Only the wire child uses the relative media paths. Its cwd is the owned sandbox.
fn checked_tile(name: &str) -> Result<(), String> {
    let dir = fs::symlink_metadata("tiles").map_err(|_| "missing tile directory")?;
    if !dir.is_dir() || is_link(&dir) {
        return Err("invalid fixture tile directory".into());
    }
    let file = fs::symlink_metadata(Path::new("tiles").join(name)).map_err(|_| "missing tile")?;
    if !file.is_file() || is_link(&file) {
        return Err("invalid fixture tile".into());
    }
    Ok(())
}

fn prepare_drawer_tiles() -> Result<(), &'static str> {
    fs::create_dir("tiles").map_err(|_| "cannot create fixture tiles")?;
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        4,
        4,
        image::Rgb([0, 128, 128]),
    ));
    for name in MEDIA_NAMES {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(Path::new("tiles").join(name))
            .map_err(|_| "cannot create fixture tile")?;
        image
            .write_to(&mut file, image::ImageFormat::Png)
            .map_err(|_| "cannot encode fixture tile")?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorldPicturesArgs {
    world_id: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PictureSearchArgs {
    query: PictureQuery,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PictureQuery {
    query: String,
    world_id: String,
    include_without_metadata: bool,
    include_stickers: bool,
    favorited_only: bool,
    #[serde(default)]
    months: Vec<String>,
    #[serde(default)]
    sort: String,
}

fn world_id(db: &Connection, id: &str) -> Result<(), String> {
    if id.starts_with("wrld_00000000-0000-4000-8000-000000000")
        && id.len() == 41
        && db::world_exists(db, id)?
    {
        Ok(())
    } else {
        Err("world is not in the fixture".into())
    }
}

// The same declaration drives the allowlist and routes; no frontend routing table.
macro_rules! routes {
    ($this:ident, $args:ident; $( $name:literal $( [$external:literal] )? => $handler:expr ),+ $(,)?) => {
        impl DomainHost {
            const COMMANDS: &[&str] = &[$($name),+];
            const SUBSTITUTIONS: &[&str] = &[$($($external,)?) +];
            fn invoke(&$this, cmd: &str, $args: Value) -> Result<Value, String> {
                if DRAWER_COMMANDS.contains(&cmd) && !$this.drawer { return Err("command not admitted in this case".into()); }
                match cmd {
                    $($name => $handler,)+
                    _ => Err("command not admitted".into()),
                }
            }
        }
    };
}

fn decode<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    if !args.is_object() {
        return Err("invalid arguments".into());
    }
    serde_json::from_value(args).map_err(|_| "invalid arguments".into())
}

fn encode<T: Serialize>(result: T) -> Result<Value, String> {
    serde_json::to_value(result).map_err(|_| "response unavailable".into())
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

impl DomainHost {
    fn open(root: &Path) -> Result<Self, String> {
        let dir = fs::symlink_metadata(root).map_err(|_| "case root unavailable")?;
        if !dir.is_dir() || is_link(&dir) {
            return Err("invalid case root".into());
        }
        for name in ["case.db", "case.db-wal", "case.db-shm", "case.db-journal"] {
            match fs::symlink_metadata(root.join(name)) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err("invalid case database file".into()),
            }
        }
        let path = root.join("case.db");
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0x1 | 0x2); // FILE_SHARE_READ | FILE_SHARE_WRITE
        }
        let database = options
            .open(&path)
            .map_err(|_| "cannot exclusively create case database")?;
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| "case database unavailable")?;
        db::init(&connection).map_err(|_| "case schema unavailable")?;
        Ok(Self {
            connection,
            _database: database,
            writable: true,
            drawer: false,
        })
    }

    fn seed(&mut self, args: Value) -> Result<(), String> {
        seed::apply(&mut self.connection, decode(args)?)
    }

    fn close(self) -> Result<(), String> {
        self.connection
            .close()
            .map_err(|_| "case database close failed".into())
    }
}

routes! { self, args;
    "worlds_search" => encode(db::search(&self.connection, &decode::<QueryArgs>(args)?.query)?),
    "tags_summary" => encode(db::tag_summary(&self.connection, &decode::<QueryArgs>(args)?.query)?),
    "world_set_favorite" => {
        let args: FavoriteArgs = decode(args)?;
        if !self.writable || args.id != W002 || !args.favorited {
            return Err("world is not admitted for writes".into());
        }
        db::set_favorite(&self.connection, &args.id, args.favorited)?;
        encode(db::load_world(&self.connection, &args.id)?.ok_or("world not found")?)
    },
    "world_get" => {
        let IdArgs { id } = decode(args)?;
        world_id(&self.connection, &id)?;
        encode(db::load_world(&self.connection, &id)?.ok_or("world not found")?)
    },
    "world_visits" => {
        let IdArgs { id } = decode(args)?;
        world_id(&self.connection, &id)?;
        encode(db::visit_stats(&self.connection, &id)?)
    },
    "world_pictures" => {
        let WorldPicturesArgs { world_id: id, limit } = decode(args)?;
        world_id(&self.connection, &id)?;
        let limit = limit.unwrap_or(12);
        if limit > 16 { return Err("invalid limit".into()); }
        encode(pictures::for_world(&self.connection, &id, limit)?)
    },
    "pictures_count" => {
        decode::<NoArgs>(args)?;
        encode(self.connection.query_row("SELECT COUNT(*) FROM pictures", [], |row| row.get::<_, i64>(0))
            .map_err(|_| "picture count unavailable")?)
    },
    "pictures_months" => {
        let q: PictureQuery = decode(args)?;
        if !q.world_id.is_empty() { world_id(&self.connection, &q.world_id)?; }
        encode(pictures::months(&self.connection, &q.query, &q.world_id, q.include_without_metadata,
            q.include_stickers, q.favorited_only)?)
    },
    "pictures_search" => {
        let PictureSearchArgs { query: q } = decode(args)?;
        if !q.world_id.is_empty() { world_id(&self.connection, &q.world_id)?; }
        encode(pictures::search(&self.connection, &q.query, &q.sort, &q.world_id, &q.months,
            q.include_without_metadata, q.include_stickers, q.favorited_only)?)
    },
    "pictures_get" => {
        let PathArgs { path } = decode(args)?;
        picture_path(&self.connection, &path)?;
        encode(pictures::get(&self.connection, &path)?.ok_or("picture not found")?)
    },
    "thumbs_request" => {
        let TileArgs { paths, replace: _replace } = decode(args)?;
        if paths.len() > MEDIA_NAMES.len() { return Err("invalid tile request".into()); }
        for path in &paths {
            picture_path(&self.connection, path)?;
            let name = path.strip_prefix("photos/").unwrap();
            // cached_hits stats the stored reference, not the request alias.
            let stored = self.connection.query_row("SELECT thumb_file FROM picture_thumbs WHERE path = ?1", [path],
                |row| row.get::<_, String>(0)).map_err(|_| "fixture tile reference unavailable")?;
            if stored != format!("tiles/{name}") { return Err("invalid fixture tile reference".into()); }
            checked_tile(name)?;
        }
        // Reject pending work: this case does not run the thumbnail queue.
        let hits = crate::thumbs::cached_hits(&self.connection, &paths)?;
        if hits.len() != paths.len() || !crate::thumbs::pending_jobs(&self.connection, &paths)?.is_empty() ||
            hits.iter().zip(&paths).any(|(hit, path)| hit.path != *path || hit.failed || hit.thumb.as_deref() != Some(&format!("tiles/{}", hit.path.strip_prefix("photos/").unwrap_or("")))) {
            return Err("fixture tile unavailable".into());
        }
        encode(hits)
    },
    "thumbs_backfill" ["no thumbnail worker"] => {
        let BackfillArgs { enabled: _enabled } = decode(args)?;
        Ok(Value::Null)
    },
    "capabilities" ["no SteamVR discovery"] => {
        decode::<NoArgs>(args)?;
        encode(crate::commands::Capabilities { vr: true, steamvr: false })
    },
    "saved_filters_list" => { decode::<NoArgs>(args)?; encode(db::list_saved_filters(&self.connection)?) },
    "tags_list" => { decode::<NoArgs>(args)?; encode(db::list_user_tags(&self.connection)?) },
    "settings_get" ["synthetic settings"] => {
        decode::<NoArgs>(args)?;
        encode(crate::commands::SettingsDto { has_auth_cookie: false, has_two_factor_cookie: false, cookie_revision: 0,
            picture_folders: vec![], tag_maps: vec![], auto_add_worlds: false, load_error: None })
    },
    "own_user_id" ["signed out"] => { decode::<NoArgs>(args)?; encode("") },
    "auth_account" ["no account"] => { decode::<NoArgs>(args)?; Ok(Value::Null) },
    "presence_get" ["no log watcher"] => { decode::<NoArgs>(args)?; Ok(Value::Null) },
    "vr_take_pending_open" ["no VR overlay"] => { decode::<NoArgs>(args)?; Ok(Value::Null) },
    "vrcx_world_favorites" ["no VRCX discovery or native file picker"] => Ok(Value::Null),
    "vrcx_status" ["no VRCX discovery"] => {
        decode::<NoArgs>(args)?;
        encode(vrcx::VrcxStatus { imported_visits: vrcx::imported_count(&self.connection)?, ..Default::default() })
    },
}

#[cfg(test)]
mod tests {
    use crate::{db, worlds};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const W001: &str = "wrld_00000000-0000-4000-8000-000000000001";
    const W002: &str = "wrld_00000000-0000-4000-8000-000000000002";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "vrccm-agent-{stamp}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn world(id: &str, name: &str) -> worlds::MappedWorld {
        worlds::parse_api_json(
            &json!({
                "id": id,
                "name": name,
                "authorId": "usr_00000000-0000-4000-8000-000000000001",
                "authorName": "Fixture",
                "capacity": 16,
                "releaseStatus": "public",
                "supportedPlatforms": ["standalonewindows"]
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn admitted_commands_are_registered() {
        let registered = include_str!("../lib.rs")
            .split_once("generate_handler![")
            .unwrap()
            .1
            .split_once(']')
            .unwrap()
            .0;
        let names: std::collections::HashSet<_> = registered
            .split(',')
            .filter_map(|entry| entry.trim().strip_prefix("commands::"))
            .collect();
        for cmd in super::DomainHost::COMMANDS {
            assert!(
                names.contains(cmd),
                "Rust fixture admits unregistered command {cmd}"
            );
        }
        assert!(super::DomainHost::SUBSTITUTIONS.contains(&"no VRCX discovery"));
    }

    #[test]
    fn seed_and_startup_are_private() -> Result<(), String> {
        let root = Scratch::new();
        let mut host = super::DomainHost::open(root.path())?;
        let facts = json!({"version":1,"worlds":[{
            "id":W002,"name":"W002","addedAt":"2026-12-01T12:00:00Z",
            "thumbnailPath":"tiles/W002.png","userTags":["Quiet"]
        }],"pictures":[{
            "path":"photos/P042.png","thumb":"tiles/P042.png","worldId":W002,
            "takenAt":"2026-11-27T12:00:00Z","width":960,"height":540,"fileSize":8192
        }]});
        let mut invalid = facts.clone();
        invalid["pictures"][0]["path"] = json!("../outside.png");
        assert!(host.seed(invalid).is_err());
        assert_eq!(
            host.invoke("worlds_search", json!({"query":{}}))?,
            json!([])
        );
        host.seed(facts)?;
        assert_eq!(host.invoke("pictures_count", json!({}))?, 1);
        assert_eq!(host.invoke("pictures_months", json!({"query":"","worldId":"", "includeWithoutMetadata":false,"includeStickers":false,"favoritedOnly":false}))?, json!([{"month":"2026-11","count":1}]));
        assert_eq!(
            host.invoke("world_pictures", json!({"worldId":W002,"limit":16}))?["pictures"][0]
                ["thumb"],
            "tiles/P042.png"
        );
        assert_eq!(host.invoke("tags_list", json!({}))?, json!(["Quiet"]));
        assert_eq!(
            host.invoke("auth_account", json!({}))?,
            serde_json::Value::Null
        );
        assert_eq!(host.invoke("vrcx_status", json!({}))?["found"], false);
        assert!(host.invoke("world_delete", json!({"id":W002})).is_err());
        assert!(host.invoke("pictures_reindex_if_empty", json!({})).is_err());
        assert!(host.invoke("world_get", json!({"id":"unknown"})).is_err());
        host.close()
    }

    #[test]
    fn search_query_rejects_unknown_fields_only_in_fixture() -> Result<(), String> {
        let query = json!({"favoritedOnly": true, "extraFilter": false});
        let dto: db::SearchQuery = serde_json::from_value(query.clone()).unwrap();
        assert!(dto.favorited_only);
        assert_eq!(dto.sort, "added");

        let root = Scratch::new();
        let host = super::DomainHost::open(root.path())?;
        let valid = json!({
            "query": "", "tags": [], "platforms": [], "releaseStatuses": [],
            "favoritedOnly": true, "neverVisited": false, "untagged": false,
            "exclude": [], "authorId": "", "authorName": "", "sort": "added"
        });
        for cmd in ["worlds_search", "tags_summary"] {
            assert_eq!(
                host.invoke(cmd, json!({"query": query})),
                Err("invalid arguments".into()),
                "{cmd} must reject unknown query fields"
            );
            assert_eq!(host.invoke(cmd, json!({"query": valid}))?, json!([]));
        }
        host.close()
    }

    #[test]
    fn real_domain_round_trip() -> Result<(), String> {
        let root = Scratch::new();
        let db_path = root.path().join("case.db");
        let host = super::DomainHost::open(root.path())?;
        let connection = &host.connection;
        assert!(super::DomainHost::open(root.path()).is_err());
        db::save_mapped(
            connection,
            &world(W001, "W001"),
            None,
            "2026-12-01T12:00:00Z",
        )?;
        db::save_mapped(
            connection,
            &world(W002, "W002"),
            None,
            "2026-12-01T11:59:00Z",
        )?;
        db::set_user_tags(connection, W002, &["Quiet".into()])?;
        let quiet = host.invoke("worlds_search", json!({"query":{"tags":["Quiet"]}}))?;
        assert_eq!(quiet.as_array().unwrap().len(), 1);
        assert_eq!(
            (quiet[0]["id"].as_str(), quiet[0]["name"].as_str()),
            (Some(W002), Some("W002"))
        );
        assert_eq!(
            host.invoke("tags_summary", json!({"query":{}}))?,
            json!([{"name":"Quiet","source":"user","count":1}])
        );
        assert!(host.invoke("worlds_search", json!({})).is_err());
        assert!(host
            .invoke("worlds_search", json!({"query":{"favorited":true}}))
            .is_err());
        assert!(host
            .invoke("world_set_favorite", json!({"id":W002,"favorite":true}))
            .is_err());
        assert!(host
            .invoke("world_set_favorite", json!({"id":W001,"favorited":true}))
            .is_err());
        assert_eq!(
            host.invoke("worlds_search", json!({"query":{"favoritedOnly":true}}))?,
            json!([])
        );
        assert_eq!(
            host.invoke("world_set_favorite", json!({"id":W002,"favorited":true}))?["favorited"],
            true
        );
        let favorites = host.invoke("worlds_search", json!({"query":{"favoritedOnly":true}}))?;
        assert_eq!(favorites.as_array().unwrap().len(), 1);
        assert_eq!(favorites[0]["id"], W002);
        host.close()?;

        let read_only = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| e.to_string())?;
        assert!(db::load_world(&read_only, W002)?.unwrap().favorited);
        assert!(!db::load_world(&read_only, W001)?.unwrap().favorited);
        Ok(())
    }
}
