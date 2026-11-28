use serde::Deserialize;
use serde_json::Value;

#[cfg(test)]
pub const SAMPLE_WORLD_ID: &str = "wrld_00000000-0000-4000-8000-000000000001";

#[derive(Debug, Clone, PartialEq)]
pub struct MappedWorld {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author_id: String,
    pub author_name: String,
    pub capacity: Option<i64>,
    pub recommended_capacity: Option<i64>,
    pub release_status: String,
    pub image_url: String,
    pub thumbnail_image_url: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub publication_date: Option<String>,
    pub labs_publication_date: Option<String>,
    pub visits: Option<i64>,
    pub api_favorite_count: Option<i64>,
    pub preview_youtube_id: Option<String>,
    pub platforms: Vec<String>,
    pub api_tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ApiWorld {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "authorId", default)]
    author_id: String,
    #[serde(rename = "authorName", default)]
    author_name: String,
    #[serde(default, deserialize_with = "flexible_i64")]
    capacity: Option<i64>,
    #[serde(
        rename = "recommendedCapacity",
        default,
        deserialize_with = "flexible_i64"
    )]
    recommended_capacity: Option<i64>,
    #[serde(rename = "releaseStatus", default)]
    release_status: String,
    #[serde(rename = "imageUrl", default)]
    image_url: String,
    #[serde(rename = "thumbnailImageUrl", default)]
    thumbnail_image_url: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(rename = "publicationDate")]
    publication_date: Option<String>,
    #[serde(rename = "labsPublicationDate")]
    labs_publication_date: Option<String>,
    #[serde(default, deserialize_with = "flexible_i64")]
    visits: Option<i64>,
    #[serde(default, deserialize_with = "flexible_i64")]
    favorites: Option<i64>,
    #[serde(rename = "previewYoutubeId")]
    preview_youtube_id: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(rename = "supportedPlatforms", default)]
    supported_platforms: Vec<String>,
    #[serde(rename = "unityPackages", default)]
    unity_packages: Vec<UnityPackage>,
}

#[derive(Debug, Deserialize)]
struct UnityPackage {
    #[serde(default)]
    platform: String,
}

pub fn parse_world_id(input: &str) -> Result<String, String> {
    let Some(start) = input.find("wrld_") else {
        return Err("Paste a world id or a VRChat world link.".into());
    };
    let rest = &input[start..];
    if rest.len() < 41 {
        return Err("Paste a world id or a VRChat world link.".into());
    }
    let candidate = rest[..41].to_ascii_lowercase();
    if !is_world_id(&candidate) {
        return Err("Paste a world id or a VRChat world link.".into());
    }
    Ok(candidate)
}

fn is_world_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("wrld_") else {
        return false;
    };
    let bytes = rest.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let groups = [8usize, 4, 4, 4, 12];
    let mut index = 0;
    for (group_index, length) in groups.iter().enumerate() {
        if group_index > 0 {
            if bytes.get(index) != Some(&b'-') {
                return false;
            }
            index += 1;
        }
        for _ in 0..*length {
            let Some(byte) = bytes.get(index).copied() else {
                return false;
            };
            if !byte.is_ascii_hexdigit() {
                return false;
            }
            index += 1;
        }
    }
    index == 36
}

pub fn parse_api_json(text: &str) -> Result<MappedWorld, String> {
    let world: ApiWorld = serde_json::from_str(text)
        .map_err(|_| "VRChat returned a response VRCCM could not read.".to_string())?;
    if parse_world_id(&world.id).is_err() {
        return Err("VRChat returned a world id VRCCM could not use.".into());
    }
    let platforms = platforms_of(&world);
    Ok(MappedWorld {
        id: world.id.to_ascii_lowercase(),
        name: world.name,
        description: world.description,
        author_id: world.author_id,
        author_name: world.author_name,
        capacity: world.capacity,
        recommended_capacity: world.recommended_capacity,
        release_status: world.release_status,
        image_url: world.image_url,
        thumbnail_image_url: world.thumbnail_image_url,
        created_at: world.created_at,
        updated_at: world.updated_at,
        publication_date: world.publication_date,
        labs_publication_date: world.labs_publication_date,
        visits: world.visits,
        api_favorite_count: world.favorites,
        preview_youtube_id: world.preview_youtube_id.filter(|id| !id.is_empty()),
        platforms,
        api_tags: world.tags,
    })
}

fn platforms_of(world: &ApiWorld) -> Vec<String> {
    let mut platforms: Vec<String> = world
        .supported_platforms
        .iter()
        .map(|platform| platform.trim().to_string())
        .filter(|platform| !platform.is_empty())
        .collect();
    if platforms.is_empty() {
        for package in &world.unity_packages {
            let platform = package.platform.trim();
            if !platform.is_empty() && !platforms.iter().any(|existing| existing == platform) {
                platforms.push(platform.to_string());
            }
        }
    }
    platforms
}

pub fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn flexible_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64)),
        Some(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_raw_ids_and_vrchat_links() {
        assert_eq!(parse_world_id(SAMPLE_WORLD_ID).unwrap(), SAMPLE_WORLD_ID);
        assert_eq!(
            parse_world_id(&format!("https://vrchat.com/home/world/{SAMPLE_WORLD_ID}")).unwrap(),
            SAMPLE_WORLD_ID
        );
        assert_eq!(
            parse_world_id(&format!(
                "https://vrchat.com/home/launch?worldId={SAMPLE_WORLD_ID}"
            ))
            .unwrap(),
            SAMPLE_WORLD_ID
        );
        assert_eq!(
            parse_world_id(&format!("vrchat://launch?id={SAMPLE_WORLD_ID}&foo=1")).unwrap(),
            SAMPLE_WORLD_ID
        );
        assert!(parse_world_id("hello").is_err());
        assert!(parse_world_id("wrld_not-a-uuid").is_err());
    }

    #[test]
    fn maps_the_sample_world_payload() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sample-data/wrld_00000000-0000-4000-8000-000000000001.json");
        let text = std::fs::read_to_string(path).expect("sample world json");
        let mapped = parse_api_json(&text).unwrap();
        assert_eq!(mapped.id, SAMPLE_WORLD_ID);
        assert!(mapped.name.contains("Sample World"));
        assert!(!mapped.description.is_empty());
        assert_eq!(mapped.author_id, "usr_00000000-0000-4000-8000-0000000000a2");
        assert_eq!(mapped.capacity, Some(48));
        assert_eq!(mapped.recommended_capacity, Some(32));
        assert_eq!(mapped.release_status, "public");
        assert_eq!(mapped.visits, Some(1_031_605));
        assert_eq!(mapped.api_favorite_count, Some(3242));
        assert_eq!(
            mapped.publication_date.as_deref(),
            Some("2026-11-01T02:27:16.479Z")
        );
        assert_eq!(
            mapped.labs_publication_date.as_deref(),
            Some("2026-10-31T11:59:44.952Z")
        );
        assert_eq!(mapped.preview_youtube_id, None);
        assert_eq!(
            mapped.platforms,
            vec![
                "standalonewindows".to_string(),
                "android".to_string(),
                "ios".to_string()
            ]
        );
        assert!(mapped.api_tags.iter().any(|tag| tag == "author_tag_idle"));
        assert!(mapped.api_tags.iter().any(|tag| tag == "system_approved"));
    }

    #[test]
    fn platforms_fall_back_to_unity_packages() {
        let text = r#"{
            "id": "wrld_00000000-0000-4000-8000-000000000001",
            "name": "Package Platforms",
            "unityPackages": [
                {"platform": "android"},
                {"platform": "android"},
                {"platform": "standalonewindows"}
            ]
        }"#;
        let mapped = parse_api_json(text).unwrap();
        assert_eq!(
            mapped.platforms,
            vec!["android".to_string(), "standalonewindows".to_string()]
        );
    }
}
