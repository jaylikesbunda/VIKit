//! Zero-backend mod catalog & GitHub Releases installer.
//!
//! Supports three free, server-less sources:
//! 1. JSON catalog feeds hosted anywhere (e.g. a raw `catalog.json` in a GitHub repo)
//! 2. VIper-format `store-v1.toml` feeds (e.g. from GitHub Releases)
//! 3. Direct GitHub repository lookup (`owner/repo` or `https://github.com/owner/repo`)

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{GameEntry, GlobalSettings, ModFeed};
use crate::mods::{self, GameModsSnapshot};
use crate::sha256::sha256_file;
use crate::util::now_ts;

const MAX_FEED_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MOD_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogMod {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub feed_name: String,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub asset_match: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub sha256: Option<String>,
}

fn default_category() -> String {
    "gameplay".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogFetchResult {
    pub mods: Vec<CatalogMod>,
    pub errors: Vec<String>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(25))
        .user_agent(concat!("vikit-launcher/", env!("CARGO_PKG_VERSION")))
        .build()
}

pub fn fetch_catalog(feeds: &[ModFeed]) -> CatalogFetchResult {
    let mut mods = Vec::new();
    let mut errors = Vec::new();
    let client = agent();

    for feed in feeds
        .iter()
        .filter(|f| f.enabled && !f.url.trim().is_empty())
    {
        match fetch_single_feed(&client, feed) {
            Ok(mut items) => mods.append(&mut items),
            Err(err) => errors.push(format!("{}: {err}", feed.name)),
        }
    }

    CatalogFetchResult { mods, errors }
}

fn fetch_single_feed(client: &ureq::Agent, feed: &ModFeed) -> Result<Vec<CatalogMod>, String> {
    let url = feed.url.trim();
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("feed URL must start with https://".into());
    }
    let resp = client
        .get(url)
        .call()
        .map_err(|e| format!("request failed: {e}"))?;
    let mut body = String::new();
    resp.into_reader()
        .take(MAX_FEED_BYTES)
        .read_to_string(&mut body)
        .map_err(|e| format!("reading response: {e}"))?;

    let trimmed = body.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        parse_json_feed(trimmed, &feed.name)
    } else {
        parse_toml_store_feed(trimmed, &feed.name)
    }
}

#[derive(Deserialize)]
struct JsonCatalogWrapper {
    #[serde(default)]
    mods: Vec<CatalogMod>,
}

pub fn parse_json_feed(text: &str, feed_name: &str) -> Result<Vec<CatalogMod>, String> {
    let mut items: Vec<CatalogMod> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).map_err(|e| format!("invalid JSON catalog: {e}"))?
    } else {
        serde_json::from_str::<JsonCatalogWrapper>(text)
            .map_err(|e| format!("invalid JSON catalog: {e}"))?
            .mods
    };
    for item in &mut items {
        if item.feed_name.is_empty() {
            item.feed_name = feed_name.to_string();
        }
        if item.category.is_empty() {
            item.category = "gameplay".into();
        }
    }
    Ok(items)
}

/// Parses a VIper `store-v1.toml` feed (`[[mod]]` blocks) without extra crate dependencies.
pub fn parse_toml_store_feed(text: &str, feed_name: &str) -> Result<Vec<CatalogMod>, String> {
    let mut out = Vec::new();
    let mut current: Option<CatalogMod> = None;

    let flush = |cur: &mut Option<CatalogMod>, out: &mut Vec<CatalogMod>| {
        if let Some(item) = cur.take() {
            if !item.name.is_empty() && (item.download_url.is_some() || item.github_repo.is_some())
            {
                out.push(item);
            }
        }
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[mod]]" {
            flush(&mut current, &mut out);
            current = Some(CatalogMod {
                id: String::new(),
                name: String::new(),
                author: String::new(),
                description: String::new(),
                version: String::new(),
                category: "gameplay".into(),
                feed_name: feed_name.to_string(),
                homepage: None,
                github_repo: None,
                asset_match: None,
                download_url: None,
                file_name: None,
                size_bytes: None,
                sha256: None,
            });
            continue;
        }
        let Some(item) = current.as_mut() else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = unquote_toml_value(v.trim());
        match key {
            "id" => item.id = val,
            "name" => item.name = val,
            "author" => item.author = val,
            "description" => item.description = val,
            "version" => item.version = val,
            "file" => item.file_name = Some(val),
            "url" => item.download_url = Some(val),
            "source" => item.homepage = Some(val),
            "sha256" => item.sha256 = Some(val),
            "size" => item.size_bytes = val.parse::<u64>().ok(),
            _ => {}
        }
    }
    flush(&mut current, &mut out);
    for item in &mut out {
        if item.id.is_empty() {
            item.id = item.name.to_ascii_lowercase().replace(' ', "-");
        }
    }
    Ok(out)
}

fn unquote_toml_value(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

/// Parses `owner/repo` or `https://github.com/owner/repo/...` into `(owner, repo)`.
pub fn parse_github_repo(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
        .unwrap_or(trimmed);
    let mut parts = rest.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?.trim_end_matches(".git");
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if valid(owner) && valid(repo) {
        Some((owner.to_string(), repo.to_string()))
    } else {
        None
    }
}

pub fn inspect_github_repo(input: &str, asset_match: Option<&str>) -> Result<CatalogMod, String> {
    let (owner, repo) = parse_github_repo(input).ok_or_else(|| {
        "enter a GitHub repository like owner/repo or https://github.com/owner/repo".to_string()
    })?;
    let client = agent();

    let repo_body = client
        .get(&format!("https://api.github.com/repos/{owner}/{repo}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub lookup failed: {e}"))?
        .into_string()
        .map_err(|e| format!("reading GitHub response: {e}"))?;
    let repo_json: Value =
        serde_json::from_str(&repo_body).map_err(|e| format!("invalid GitHub response: {e}"))?;

    let description = repo_json
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let default_branch = repo_json
        .get("default_branch")
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_string();

    // Try latest release first; fall back to default branch zip archive.
    let mut version = default_branch.clone();
    let mut download_url =
        format!("https://github.com/{owner}/{repo}/archive/refs/heads/{default_branch}.zip");
    let mut file_name = format!("{repo}-{default_branch}.zip");
    let mut size_bytes = None;

    if let Ok(resp) = client
        .get(&format!(
            "https://api.github.com/repos/{owner}/{repo}/releases/latest"
        ))
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        if let Ok(text) = resp.into_string() {
            if let Ok(rel) = serde_json::from_str::<Value>(&text) {
                if let Some(tag) = rel.get("tag_name").and_then(Value::as_str) {
                    version = tag.to_string();
                }
                if let Some(assets) = rel.get("assets").and_then(Value::as_array) {
                    if let Some((name, url, size)) = pick_best_release_asset(assets, asset_match) {
                        file_name = name;
                        download_url = url;
                        size_bytes = size;
                    }
                }
            }
        }
    }

    let category = infer_category(&repo, &file_name, &description);
    Ok(CatalogMod {
        id: format!("github:{owner}/{repo}"),
        name: repo.replace(['-', '_'], " "),
        author: owner.clone(),
        description,
        version,
        category,
        feed_name: "GitHub".into(),
        homepage: Some(format!("https://github.com/{owner}/{repo}")),
        github_repo: Some(format!("{owner}/{repo}")),
        asset_match: asset_match.map(String::from),
        download_url: Some(download_url),
        file_name: Some(file_name),
        size_bytes,
        sha256: None,
    })
}

fn pick_best_release_asset(
    assets: &[Value],
    asset_match: Option<&str>,
) -> Option<(String, String, Option<u64>)> {
    let mut candidates: Vec<(i32, String, String, Option<u64>)> = Vec::new();
    let needle = asset_match.map(|s| s.to_ascii_lowercase());
    for asset in assets {
        let Some(name) = asset.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = asset.get("browser_download_url").and_then(Value::as_str) else {
            continue;
        };
        let size = asset.get("size").and_then(Value::as_u64);
        let lower = name.to_ascii_lowercase();
        if let Some(ref n) = needle {
            if !lower.contains(n) {
                continue;
            }
        }
        let score = if lower == "dxgi.dll" {
            100
        } else if lower.ends_with(".zip")
            && !lower.contains("source")
            && !lower.contains("linux")
            && !lower.contains("macos")
        {
            90
        } else if lower.ends_with(".dll") || lower.ends_with(".asi") {
            80
        } else if lower.ends_with(".zip") {
            70
        } else {
            continue;
        };
        candidates.push((score, name.to_string(), url.to_string(), size));
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates
        .into_iter()
        .next()
        .map(|(_, name, url, size)| (name, url, size))
}

fn infer_category(repo: &str, file_name: &str, description: &str) -> String {
    let blob = format!("{repo} {file_name} {description}").to_ascii_lowercase();
    if blob.contains("dxgi") || blob.contains("ultrawide") || blob.contains("fov") {
        "display".into()
    } else if blob.contains("scripthook") || blob.contains(".asi") {
        "script".into()
    } else if blob.contains("character") || blob.contains("texture") || blob.contains("model") {
        "appearance".into()
    } else {
        "gameplay".into()
    }
}

pub fn install_catalog_mod(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    item: &CatalogMod,
) -> Result<GameModsSnapshot, String> {
    let resolved = if item
        .download_url
        .as_deref()
        .is_none_or(|u| u.trim().is_empty())
    {
        let repo = item
            .github_repo
            .as_deref()
            .ok_or_else(|| "mod entry has neither downloadUrl nor githubRepo".to_string())?;
        inspect_github_repo(repo, item.asset_match.as_deref())?
    } else {
        item.clone()
    };

    let url = resolved
        .download_url
        .as_deref()
        .ok_or_else(|| "no download URL resolved for mod".to_string())?;
    if !url.starts_with("https://") {
        return Err("refusing non-HTTPS mod download URL".into());
    }

    let raw_name = resolved
        .file_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            url.rsplit('/')
                .next()
                .map(|s| s.split('?').next().unwrap_or(s))
        })
        .unwrap_or("mod-download.zip");
    let safe_name: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_name = if safe_name.is_empty() || safe_name.starts_with('.') {
        "mod-download.zip".to_string()
    } else {
        safe_name
    };

    let tmp_dir =
        std::env::temp_dir().join(format!("vikit-dl-{}-{}", std::process::id(), now_ts()));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("creating temp folder: {e}"))?;
    let dest = tmp_dir.join(&safe_name);

    let result = (|| -> Result<GameModsSnapshot, String> {
        let resp = agent()
            .get(url)
            .call()
            .map_err(|e| format!("downloading mod: {e}"))?;
        let mut reader = resp.into_reader().take(MAX_MOD_DOWNLOAD_BYTES + 1);
        let mut out =
            std::fs::File::create(&dest).map_err(|e| format!("creating download file: {e}"))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("reading download: {e}"))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_MOD_DOWNLOAD_BYTES {
                return Err("download exceeded 512 MiB safety limit".into());
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("writing download: {e}"))?;
        }
        out.flush().map_err(|e| format!("flushing download: {e}"))?;
        drop(out);

        if let Some(expected) = resolved.sha256.as_deref().filter(|s| !s.trim().is_empty()) {
            let actual = sha256_file(&dest)?;
            if actual != expected.trim().to_ascii_lowercase() {
                return Err(format!(
                    "SHA-256 checksum mismatch (expected {expected}, got {actual})"
                ));
            }
        }

        mods::import_mod_any(config_dir, settings, game, &dest)
    })();

    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_urls_and_shorthand() {
        assert_eq!(
            parse_github_repo("owner/repo"),
            Some(("owner".into(), "repo".into()))
        );
        assert_eq!(
            parse_github_repo("https://github.com/owner/repo.git/"),
            Some(("owner".into(), "repo".into()))
        );
        assert_eq!(
            parse_github_repo("https://github.com/owner/repo/releases/latest"),
            Some(("owner".into(), "repo".into()))
        );
        assert_eq!(parse_github_repo("not a repo"), None);
    }

    #[test]
    fn parses_toml_store_feed() {
        let toml = r#"
[[mod]]
id = "waypoint"
name = "Waypoint"
version = "0.1.0"
author = "Community"
description = "Save and warp back."
file = "waypoint.dll"
url = "https://example.com/waypoint.dll"
"#;
        let items = parse_toml_store_feed(toml, "Test Feed").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "Waypoint");
        assert_eq!(items[0].file_name.as_deref(), Some("waypoint.dll"));
    }

    #[test]
    fn parses_json_catalog_feed() {
        let json = r#"{
            "mods": [{
                "id": "uw",
                "name": "Ultrawide",
                "author": "Community",
                "description": "Custom aspect ratio",
                "version": "1.0",
                "category": "display",
                "githubRepo": "example/ultrawide"
            }]
        }"#;
        let items = parse_json_feed(json, "Community").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].github_repo.as_deref(), Some("example/ultrawide"));
    }
}
