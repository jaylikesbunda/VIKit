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
    pub sgdb_game_id: Option<u64>,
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
    pub source: String,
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
                        source: "Steam".into(),
                    })
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default())
}

fn parse_sgdb_id(term: &str) -> Option<u64> {
    let trimmed = term.trim().trim_end_matches('/');
    if let Ok(id) = trimmed.parse::<u64>() {
        return Some(id);
    }
    let after = trimmed.split("steamgriddb.com/game/").nth(1)?;
    after.split(['/', '?', '#']).next()?.parse::<u64>().ok()
}

pub fn search_sgdb(key: &str, term: &str) -> Result<Vec<MetadataMatch>, String> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(id) = parse_sgdb_id(term) {
        let json = get_json(&format!("{SGDB}/games/id/{id}"), Some(key))?;
        if let Some(name) = json["data"]["name"].as_str() {
            return Ok(vec![MetadataMatch {
                app_id: id,
                name: name.to_string(),
                thumb: None,
                source: "SteamGridDB".into(),
            }]);
        }
    }
    let url = format!(
        "{SGDB}/search/autocomplete/{}",
        encode_component(term.trim())
    );
    let json = get_json(&url, Some(key))?;
    Ok(json["data"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(MetadataMatch {
                        app_id: item["id"].as_u64()?,
                        name: item["name"].as_str()?.to_string(),
                        thumb: None,
                        source: "SteamGridDB".into(),
                    })
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default())
}

/// Searches SteamGridDB (when an API key is configured) and the Steam storefront,
/// returning SteamGridDB matches first so console-only / non-Steam titles show up cleanly.
pub fn search_all(term: &str, sgdb_key: Option<&str>) -> Result<Vec<MetadataMatch>, String> {
    let mut out = Vec::new();
    let mut first_err: Option<String> = None;
    if let Some(key) = sgdb_key.filter(|k| !k.trim().is_empty()) {
        match search_sgdb(key, term) {
            Ok(matches) => out.extend(matches),
            Err(e) => first_err = Some(e),
        }
    }
    match search_steam(term) {
        Ok(matches) => out.extend(matches),
        Err(e) => {
            if out.is_empty() {
                return Err(first_err.unwrap_or(e));
            }
        }
    }
    Ok(out)
}

/// Picks a Steam match for automatic lookup only when the candidate title
/// genuinely matches `query` (prevents console-only or unreleased sequels from
/// pulling artwork/descriptions from older games in the same series).
pub fn best_auto_match<'a>(
    query: &str,
    candidates: &'a [MetadataMatch],
) -> Option<&'a MetadataMatch> {
    let q_tokens = title_tokens(query);
    if q_tokens.is_empty() {
        return None;
    }
    let q_nums: Vec<&str> = q_tokens
        .iter()
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .map(String::as_str)
        .collect();

    candidates
        .iter()
        .filter(|c| {
            let c_tokens = title_tokens(&c.name);
            if c_tokens.is_empty() {
                return false;
            }
            // Every query token must be present in the candidate title.
            if !q_tokens.iter().all(|qt| c_tokens.iter().any(|ct| ct == qt)) {
                return false;
            }
            // Every numeric/sequel token in the candidate must match the query's
            // numbers (and vice versa), so "Game 6" never matches "Game 5" or "Game City".
            let c_nums: Vec<&str> = c_tokens
                .iter()
                .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
                .map(String::as_str)
                .collect();
            if q_nums != c_nums {
                return false;
            }
            // Reject candidates with too many extra unrelated words (e.g. spin-offs).
            c_tokens.len() <= q_tokens.len() + 2
        })
        .min_by_key(|c| title_tokens(&c.name).len().abs_diff(q_tokens.len()))
}

fn title_tokens(input: &str) -> Vec<String> {
    input
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| normalize_token(&s.to_ascii_lowercase()))
        .filter(|s| {
            !matches!(
                s.as_str(),
                "the" | "edition" | "definitive" | "remastered" | "enhanced" | "legacy"
            )
        })
        .collect()
}

fn normalize_token(tok: &str) -> String {
    match tok {
        "ii" => "2".into(),
        "iii" => "3".into(),
        "iv" => "4".into(),
        "v" => "5".into(),
        "vi" => "6".into(),
        "vii" => "7".into(),
        "viii" => "8".into(),
        "ix" => "9".into(),
        "x" => "10".into(),
        other => other.to_string(),
    }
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
        sgdb_game_id: None,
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

pub fn fetch_sgdb_details(key: &str, sgdb_id: u64, now: u64) -> Result<GameMetadata, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("SteamGridDB API key is required".into());
    }
    let json = get_json(&format!("{SGDB}/games/id/{sgdb_id}"), Some(key))?;
    if !json["success"].as_bool().unwrap_or(false) {
        return Err("no SteamGridDB entry for that game".into());
    }
    let data = &json["data"];
    let release_date = data["release_date"]
        .as_i64()
        .filter(|&ts| ts > 0)
        .map(format_unix_year);
    Ok(GameMetadata {
        steam_app_id: None,
        sgdb_game_id: Some(sgdb_id),
        description: None,
        developers: Vec::new(),
        publishers: Vec::new(),
        release_date,
        genres: Vec::new(),
        website: Some(format!("https://www.steamgriddb.com/game/{sgdb_id}")),
        fetched_at: Some(now),
    })
}

fn format_unix_year(ts: i64) -> String {
    // Civil date year from Unix timestamp (Howard Hinnant's algorithm).
    let z = ts.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    year.to_string()
}

pub fn sgdb_art_urls(key: &str, sgdb_id: u64, kind: &str) -> Vec<String> {
    let key = key.trim();
    if key.is_empty() {
        return Vec::new();
    }
    let path = match kind {
        "cover" => format!("grids/game/{sgdb_id}?dimensions=600x900,342x482,660x930"),
        "hero" => format!("heroes/game/{sgdb_id}"),
        "logo" => format!("logos/game/{sgdb_id}"),
        _ => return Vec::new(),
    };
    let Ok(json) = get_json(&format!("{SGDB}/{path}"), Some(key)) else {
        return Vec::new();
    };
    json["data"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["url"].as_str().map(str::to_string))
                .take(6)
                .collect()
        })
        .unwrap_or_default()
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
    sgdb_id: Option<u64>,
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
        let resolved = match sgdb_id {
            Some(id) => Some(id),
            None => sgdb_game_id(key.trim(), title, app_id)?,
        };
        if let Some(game) = resolved {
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

    #[test]
    fn auto_match_rejects_wrong_sequel_or_spinoff() {
        let candidates = vec![
            MetadataMatch {
                app_id: 10,
                name: "Example Auto: Coastal City".into(),
                thumb: None,
                source: "Steam".into(),
            },
            MetadataMatch {
                app_id: 20,
                name: "Example Auto V".into(),
                thumb: None,
                source: "Steam".into(),
            },
        ];
        assert!(best_auto_match("Example Auto VI", &candidates).is_none());
        let with_match = vec![
            candidates[0].clone(),
            MetadataMatch {
                app_id: 30,
                name: "Example Auto 6".into(),
                thumb: None,
                source: "SteamGridDB".into(),
            },
        ];
        assert_eq!(
            best_auto_match("Example Auto VI", &with_match).map(|m| m.app_id),
            Some(30)
        );
    }

    #[test]
    fn parses_sgdb_url_and_numeric_id() {
        assert_eq!(
            parse_sgdb_id("https://www.steamgriddb.com/game/5309313"),
            Some(5309313)
        );
        assert_eq!(
            parse_sgdb_id("https://www.steamgriddb.com/game/5309313/grids"),
            Some(5309313)
        );
        assert_eq!(parse_sgdb_id("5309313"), Some(5309313));
        assert_eq!(parse_sgdb_id("Grand Theft Auto VI"), None);
    }
}
