//! Online metadata and artwork lookup.
//!
//! Metadata and default artwork come from the public Steam storefront API (no key).
//! Alternate artwork can come from SteamGridDB when the user supplies an API key.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const STEAM_STORE: &str = "https://store.steampowered.com/api";
const STEAM_CDN: &str = "https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps";
const SGDB: &str = "https://www.steamgriddb.com/api/v2";
const MAX_IMAGE_BYTES: u64 = 25 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GameMetadata {
    #[serde(default)]
    pub steam_app_id: Option<u64>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub developers: Vec<String>,
    #[serde(default)]
    pub publishers: Vec<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub fetched_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataMatch {
    pub app_id: u64,
    pub name: String,
    pub thumb: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtworkOption {
    pub url: String,
    pub thumb: String,
    pub source: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("vikit-launcher/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn get_json(url: &str, bearer: Option<&str>) -> Result<Value, String> {
    let mut req = agent().get(url);
    if let Some(key) = bearer {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }
    let body = req
        .call()
        .map_err(|e| format!("request failed: {e}"))?
        .into_string()
        .map_err(|e| format!("reading response: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("invalid response: {e}"))
}

pub fn encode_component(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn search_steam(term: &str) -> Result<Vec<MetadataMatch>, String> {
    let url = format!(
        "{STEAM_STORE}/storesearch/?term={}&l=english&cc=US",
        encode_component(term.trim())
    );
    let json = get_json(&url, None)?;
    Ok(json["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(MetadataMatch {
                        app_id: item["id"].as_u64()?,
                        name: item["name"].as_str()?.to_string(),
                        thumb: item["tiny_image"].as_str().map(str::to_string),
                    })
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default())
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn decode_entities(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

pub fn fetch_steam_details(app_id: u64, now: u64) -> Result<GameMetadata, String> {
    let json = get_json(
        &format!("{STEAM_STORE}/appdetails?appids={app_id}&l=english"),
        None,
    )?;
    let entry = &json[app_id.to_string()];
    if !entry["success"].as_bool().unwrap_or(false) {
        return Err("no store details for that title".into());
    }
    let data = &entry["data"];
    Ok(GameMetadata {
        steam_app_id: Some(app_id),
        description: data["short_description"]
            .as_str()
            .map(decode_entities)
            .filter(|s| !s.is_empty()),
        developers: strings(&data["developers"]),
        publishers: strings(&data["publishers"]),
        release_date: data["release_date"]["date"]
            .as_str()
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        genres: data["genres"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| g["description"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        website: data["website"]
            .as_str()
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        fetched_at: Some(now),
    })
}

pub fn steam_art_urls(app_id: u64, kind: &str) -> Vec<String> {
    let base = format!("{STEAM_CDN}/{app_id}");
    match kind {
        "cover" => vec![
            format!("{base}/library_600x900_2x.jpg"),
            format!("{base}/library_600x900.jpg"),
        ],
        "hero" => vec![
            format!("{base}/library_hero.jpg"),
            format!("{base}/page_bg_generated_v6b.jpg"),
        ],
        "logo" => vec![format!("{base}/logo.png")],
        _ => Vec::new(),
    }
}

fn sgdb_game_id(key: &str, title: &str, app_id: Option<u64>) -> Result<Option<u64>, String> {
    if let Some(app_id) = app_id {
        if let Ok(json) = get_json(&format!("{SGDB}/games/steam/{app_id}"), Some(key)) {
            if let Some(id) = json["data"]["id"].as_u64() {
                return Ok(Some(id));
            }
        }
    }
    let json = get_json(
        &format!("{SGDB}/search/autocomplete/{}", encode_component(title)),
        Some(key),
    )?;
    Ok(json["data"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|g| g["id"].as_u64()))
}

pub fn artwork_options(
    kind: &str,
    title: &str,
    app_id: Option<u64>,
    sgdb_key: Option<&str>,
) -> Result<Vec<ArtworkOption>, String> {
    let mut out: Vec<ArtworkOption> = Vec::new();
    if let Some(app_id) = app_id {
        if let Some(url) = steam_art_urls(app_id, kind).into_iter().next() {
            out.push(ArtworkOption {
                thumb: url.clone(),
                url,
                source: "Steam".into(),
            });
        }
    }
    if let Some(key) = sgdb_key.filter(|k| !k.trim().is_empty()) {
        if let Some(game) = sgdb_game_id(key.trim(), title, app_id)? {
            let path = match kind {
                "cover" => format!("grids/game/{game}?dimensions=600x900,342x482,660x930"),
                "hero" => format!("heroes/game/{game}"),
                "logo" => format!("logos/game/{game}"),
                _ => return Err("unknown artwork kind".into()),
            };
            let json = get_json(&format!("{SGDB}/{path}"), Some(key.trim()))?;
            if let Some(items) = json["data"].as_array() {
                out.extend(items.iter().take(30).filter_map(|item| {
                    Some(ArtworkOption {
                        url: item["url"].as_str()?.to_string(),
                        thumb: item["thumb"].as_str().or(item["url"].as_str())?.to_string(),
                        source: "SteamGridDB".into(),
                    })
                }));
            }
        }
    }
    Ok(out)
}

fn extension_for(url: &str, content_type: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if content_type.contains("png") || lower.ends_with(".png") {
        "png"
    } else if content_type.contains("webp") || lower.ends_with(".webp") {
        "webp"
    } else if content_type.contains("gif") || lower.ends_with(".gif") {
        "gif"
    } else {
        "jpg"
    }
}

/// Downloads an image to `<config_dir>/artwork/<id>-<kind>-<ts>.<ext>`.
pub fn download_artwork(
    config_dir: &Path,
    game_id: &str,
    kind: &str,
    url: &str,
    now: u64,
) -> Result<PathBuf, String> {
    if !url.starts_with("https://") {
        return Err("artwork URL must use https".into());
    }
    let response = agent()
        .get(url)
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let content_type = response.content_type().to_string();
    if !content_type.starts_with("image/") {
        return Err(format!("not an image ({content_type})"));
    }
    let ext = extension_for(url, &content_type);
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_IMAGE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("download failed: {e}"))?;
    let safe_id: String = game_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let dir = config_dir.join("artwork");
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let prefix = format!("{safe_id}-{kind}-");
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let dest = dir.join(format!("{safe_id}-{kind}-{now}.{ext}"));
    std::fs::write(&dest, bytes).map_err(|e| format!("writing {}: {e}", dest.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_components() {
        assert_eq!(encode_component("A b&c"), "A%20b%26c");
    }

    #[test]
    fn decodes_basic_entities() {
        assert_eq!(
            decode_entities("Tom &amp; Jerry&#39;s &quot;x&quot;"),
            "Tom & Jerry's \"x\""
        );
    }

    #[test]
    fn steam_art_has_cover_hero_logo() {
        assert!(steam_art_urls(10, "cover")[0].ends_with("/10/library_600x900_2x.jpg"));
        assert!(steam_art_urls(10, "logo")[0].ends_with("logo.png"));
        assert!(steam_art_urls(10, "bogus").is_empty());
    }
}
