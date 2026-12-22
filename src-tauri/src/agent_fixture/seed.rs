use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection};
use serde::Deserialize;

use crate::{db, worlds};

const AUTHOR: &str = "usr_00000000-0000-4000-8000-000000000001";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Seed {
    version: u8,
    worlds: Vec<World>,
    pictures: Vec<Picture>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct World {
    id: String,
    name: String,
    added_at: String,
    thumbnail_path: String,
    user_tags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Picture {
    path: String,
    thumb: String,
    world_id: String,
    taken_at: String,
    width: i64,
    height: i64,
    file_size: i64,
}

fn stamp(value: &str) -> bool {
    value.len() <= 32 && value.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

pub(super) fn apply(connection: &mut Connection, seed: Seed) -> Result<(), String> {
    if seed.version != 1 || !(1..=128).contains(&seed.worlds.len()) || seed.pictures.len() > 3 {
        return Err("invalid seed dimensions".into());
    }
    let mut names = HashMap::new();
    for world in &seed.worlds {
        let number = world
            .name
            .strip_prefix('W')
            .and_then(|n| n.parse::<u16>().ok());
        if !number.is_some_and(|n| {
            (1..=128).contains(&n)
                && world.name == format!("W{n:03}")
                && world.id == format!("wrld_00000000-0000-4000-8000-{n:012}")
        }) || world.thumbnail_path != format!("tiles/{}.png", world.name)
            || !stamp(&world.added_at)
            || world.user_tags.len() > 2
            || world
                .user_tags
                .iter()
                .any(|tag| !matches!(tag.as_str(), "Film" | "Quiet"))
            || names
                .insert(world.id.as_str(), world.name.as_str())
                .is_some()
        {
            return Err("invalid world seed".into());
        }
    }
    let mut paths = HashSet::new();
    for picture in &seed.pictures {
        let name = picture.path.strip_prefix("photos/").unwrap_or("");
        if !matches!(name, "P042.png" | "P043.png" | "P099.png")
            || picture.thumb != format!("tiles/{name}")
            || !paths.insert(name)
            || !names.contains_key(picture.world_id.as_str())
            || !stamp(&picture.taken_at)
            || !(1..=4096).contains(&picture.width)
            || !(1..=4096).contains(&picture.height)
            || !(1..=16 * 1024 * 1024).contains(&picture.file_size)
        {
            return Err("invalid picture seed".into());
        }
    }
    let tx = connection
        .transaction()
        .map_err(|_| "seed transaction unavailable")?;
    for world in &seed.worlds {
        let payload = serde_json::json!({"id": world.id, "name": world.name, "authorId": AUTHOR,
            "authorName": "Fixture", "capacity": 16, "recommendedCapacity": 8,
            "releaseStatus": "public", "supportedPlatforms": ["standalonewindows"]});
        let mapped = worlds::parse_api_json(&payload.to_string())?;
        db::save_mapped(&tx, &mapped, Some(&world.thumbnail_path), &world.added_at)?;
        db::write_user_tags(&tx, &world.id, &world.user_tags)?;
    }
    for picture in &seed.pictures {
        let name = picture.path.strip_prefix("photos/").unwrap();
        let world_name = names[picture.world_id.as_str()];
        tx.execute("INSERT INTO pictures (path, file_name, file_size, modified_at, taken_at, width, height,
            world_id, world_name, author_id, author_name, instance_id, search_text, indexed_at)
            VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, 'Fixture', '10001', ?10, ?4)",
            params![picture.path, name, picture.file_size, picture.taken_at, picture.width, picture.height,
                picture.world_id, world_name, AUTHOR, format!("{name} {world_name}").to_lowercase()])
            .map_err(|_| "picture seed write failed")?;
        tx.execute(
            "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, created_at)
            VALUES (?1, ?2, 1, ?3, ?4)",
            params![
                picture.path,
                picture.file_size,
                picture.thumb,
                picture.taken_at
            ],
        )
        .map_err(|_| "tile seed write failed")?;
    }
    tx.commit().map_err(|_| "seed commit failed".into())
}
