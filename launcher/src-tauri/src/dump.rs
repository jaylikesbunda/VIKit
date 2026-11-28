//! Local game dump metadata and artwork extraction.
//!
//! Reads standard Xbox GDK (`MicrosoftGame.config`) and package
//! (`AppxManifest.xml`) manifests adjacent to (or above) a game executable so
//! titles are auto-named and given cover/hero artwork offline with zero setup.

use std::path::{Path, PathBuf};

use crate::metadata::decode_entities;
use crate::util::image_mime;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DumpMetadata {
    pub title: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub cover_source: Option<PathBuf>,
    pub hero_source: Option<PathBuf>,
    pub manifest_executables: Vec<String>,
}

impl DumpMetadata {
    pub fn lists_executable(&self, exe_path: &Path) -> bool {
        let Some(fname) = exe_path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        self.manifest_executables.iter().any(|entry| {
            let entry_name = entry
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(entry.as_str())
                .trim();
            entry_name.eq_ignore_ascii_case(fname)
        })
    }
}

/// Inspects the executable's directory (and up to three parent directories) for
/// `MicrosoftGame.config` and/or `AppxManifest.xml` and extracts the title,
/// publisher, description, and local cover/hero artwork paths.
pub fn read_dump_metadata(exe_path: &Path) -> DumpMetadata {
    let mut out = DumpMetadata::default();
    let exe_name = exe_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    let mut dir = exe_path.parent();
    for _ in 0..4 {
        let Some(current) = dir else {
            break;
        };
        let mut found_any = false;
        if let Some(mgc) = find_file_ci(current, "MicrosoftGame.config") {
            if let Ok(xml) = std::fs::read_to_string(&mgc) {
                parse_microsoft_game_config(&xml, current, exe_name, &mut out);
                found_any = true;
            }
        }
        if let Some(appx) = find_file_ci(current, "AppxManifest.xml") {
            if let Ok(xml) = std::fs::read_to_string(&appx) {
                parse_appx_manifest(&xml, current, &mut out);
                found_any = true;
            }
        }
        if found_any {
            break;
        }
        dir = current.parent();
    }

    out
}

fn clean_text(raw: &str) -> Option<String> {
    let decoded = decode_entities(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ms-resource:") {
        return None;
    }
    Some(trimmed.to_string())
}

fn find_file_ci(dir: &Path, target: &str) -> Option<PathBuf> {
    let direct = dir.join(target);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(target))
        {
            return Some(path);
        }
    }
    None
}

fn resolve_rel_path_ci(base: &Path, raw: &str) -> Option<PathBuf> {
    let cleaned = raw.trim().trim_start_matches(['\\', '/']);
    if cleaned.is_empty() {
        return None;
    }
    let mut cur = base.to_path_buf();
    for segment in cleaned.split(['\\', '/']).filter(|s| !s.is_empty()) {
        if segment == "." || segment == ".." {
            return None;
        }
        let direct = cur.join(segment);
        if direct.exists() {
            cur = direct;
            continue;
        }
        let entries = std::fs::read_dir(&cur).ok()?;
        let found = entries.flatten().find_map(|e| {
            e.file_name()
                .to_str()
                .filter(|n| n.eq_ignore_ascii_case(segment))
                .map(|_| e.path())
        })?;
        cur = found;
    }
    cur.is_file().then_some(cur)
}

/// Resolves a manifest-referenced image path relative to `base`, also probing
/// standard MRT scale-qualified filenames (`*.scale-400.*` .. `*.scale-100.*`).
fn resolve_manifest_image(base: &Path, raw: &str) -> Option<PathBuf> {
    let cleaned = clean_text(raw)?;
    if let Some(exact) = resolve_rel_path_ci(base, &cleaned) {
        if image_mime(&exact).is_some() {
            return Some(exact);
        }
    }
    let normalized = cleaned.replace('\\', "/");
    let rel = Path::new(&normalized);
    let stem = rel.file_stem()?.to_str()?;
    let ext = rel.extension()?.to_str()?;
    let parent_rel = rel.parent().and_then(|p| p.to_str()).unwrap_or_default();
    for scale in ["400", "200", "150", "125", "100"] {
        let candidate = if parent_rel.is_empty() {
            format!("{stem}.scale-{scale}.{ext}")
        } else {
            format!("{parent_rel}/{stem}.scale-{scale}.{ext}")
        };
        if let Some(path) = resolve_rel_path_ci(base, &candidate) {
            if image_mime(&path).is_some() {
                return Some(path);
            }
        }
    }
    None
}

fn parse_microsoft_game_config(xml: &str, base: &Path, exe_name: &str, out: &mut DumpMetadata) {
    let mut override_title: Option<String> = None;
    for tag in iter_open_tags(xml, "Executable") {
        let name = xml_attr(tag, "Name");
        if let Some(ref exe) = name {
            if !out
                .manifest_executables
                .iter()
                .any(|e| e.eq_ignore_ascii_case(exe))
            {
                out.manifest_executables.push(exe.clone());
            }
            let entry_file = exe
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(exe.as_str())
                .trim();
            if entry_file.eq_ignore_ascii_case(exe_name) {
                if let Some(title) =
                    xml_attr(tag, "OverrideDisplayName").and_then(|v| clean_text(&v))
                {
                    override_title = Some(title);
                }
            }
        }
    }

    if let Some(title) = override_title {
        out.title = Some(title);
    }

    if let Some(tag) = iter_open_tags(xml, "ShellVisuals").into_iter().next() {
        if out.title.is_none() {
            out.title = xml_attr(tag, "DefaultDisplayName").and_then(|v| clean_text(&v));
        }
        if out.publisher.is_none() {
            out.publisher = xml_attr(tag, "PublisherDisplayName").and_then(|v| clean_text(&v));
        }
        if out.description.is_none() {
            out.description = xml_attr(tag, "Description").and_then(|v| clean_text(&v));
        }
        if out.cover_source.is_none() {
            for attr in [
                "Square480x480Logo",
                "Square150x150Logo",
                "StoreLogo",
                "Square44x44Logo",
            ] {
                if let Some(path) =
                    xml_attr(tag, attr).and_then(|v| resolve_manifest_image(base, &v))
                {
                    out.cover_source = Some(path);
                    break;
                }
            }
        }
        if out.hero_source.is_none() {
            if let Some(path) =
                xml_attr(tag, "SplashScreenImage").and_then(|v| resolve_manifest_image(base, &v))
            {
                out.hero_source = Some(path);
            }
        }
    }
}

fn parse_appx_manifest(xml: &str, base: &Path, out: &mut DumpMetadata) {
    for tag in iter_open_tags(xml, "Application") {
        if let Some(exe) = xml_attr(tag, "Executable") {
            if !out
                .manifest_executables
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&exe))
            {
                out.manifest_executables.push(exe);
            }
        }
    }

    if let Some(tag) = iter_open_tags(xml, "VisualElements").into_iter().next() {
        if out.title.is_none() {
            out.title = xml_attr(tag, "DisplayName").and_then(|v| clean_text(&v));
        }
        if out.description.is_none() {
            out.description = xml_attr(tag, "Description").and_then(|v| clean_text(&v));
        }
        if out.cover_source.is_none() {
            for attr in ["Square150x150Logo", "Square44x44Logo"] {
                if let Some(path) =
                    xml_attr(tag, attr).and_then(|v| resolve_manifest_image(base, &v))
                {
                    out.cover_source = Some(path);
                    break;
                }
            }
        }
    }

    if out.title.is_none() {
        out.title = xml_element_text(xml, "DisplayName").and_then(|v| clean_text(&v));
    }
    if out.publisher.is_none() {
        out.publisher = xml_element_text(xml, "PublisherDisplayName").and_then(|v| clean_text(&v));
    }
    if out.description.is_none() {
        out.description = xml_element_text(xml, "Description").and_then(|v| clean_text(&v));
    }
    if out.cover_source.is_none() {
        if let Some(path) =
            xml_element_text(xml, "Logo").and_then(|v| resolve_manifest_image(base, &v))
        {
            out.cover_source = Some(path);
        }
    }
    if out.hero_source.is_none() {
        if let Some(tag) = iter_open_tags(xml, "SplashScreen").into_iter().next() {
            if let Some(path) =
                xml_attr(tag, "Image").and_then(|v| resolve_manifest_image(base, &v))
            {
                out.hero_source = Some(path);
            }
        }
    }
    if out.hero_source.is_none() {
        if let Some(tag) = iter_open_tags(xml, "DefaultTile").into_iter().next() {
            if let Some(path) =
                xml_attr(tag, "Wide310x150Logo").and_then(|v| resolve_manifest_image(base, &v))
            {
                out.hero_source = Some(path);
            }
        }
    }
}

/// Returns every opening/self-closing XML tag whose local name (stripping any
/// namespace prefix like `uap:`) matches `local_name` case-insensitively.
fn iter_open_tags<'a>(xml: &'a str, local_name: &str) -> Vec<&'a str> {
    let bytes = xml.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel_start) = xml[i..].find('<') else {
            break;
        };
        let start = i + rel_start;
        if xml[start..].starts_with("<!--") {
            if let Some(end) = xml[start + 4..].find("-->") {
                i = start + 4 + end + 3;
                continue;
            }
            break;
        }
        let Some(end) = find_tag_end(xml, start + 1) else {
            break;
        };
        let inside = &xml[start + 1..end];
        if !inside.starts_with('/') && !inside.starts_with('?') && !inside.starts_with('!') {
            let name_end = inside
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(inside.len());
            let raw_name = &inside[..name_end];
            let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
            if local.eq_ignore_ascii_case(local_name) {
                out.push(inside);
            }
        }
        i = end + 1;
    }
    out
}

fn find_tag_end(xml: &str, from: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, b) in xml.as_bytes()[from..].iter().copied().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(from + offset);
        }
    }
    None
}

/// Extracts an XML attribute value by name (case-insensitive) from the inside
/// of an opening tag (without `<` and `>`).
fn xml_attr(tag_inside: &str, attr_name: &str) -> Option<String> {
    let name_end = tag_inside
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(tag_inside.len());
    let bytes = tag_inside.as_bytes();
    let mut i = name_end;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = &tag_inside[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = &tag_inside[val_start..i];
        if i < bytes.len() {
            i += 1;
        }
        let local_key = key.rsplit(':').next().unwrap_or(key);
        if local_key.eq_ignore_ascii_case(attr_name) {
            return Some(val.to_string());
        }
    }
    None
}

/// Extracts the inner text of the first simple `<Tag>text</Tag>` element whose
/// local name matches `local_name` case-insensitively.
fn xml_element_text(xml: &str, local_name: &str) -> Option<String> {
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel_start) = xml[i..].find('<') else {
            break;
        };
        let start = i + rel_start;
        if xml[start..].starts_with("<!--") {
            if let Some(end) = xml[start + 4..].find("-->") {
                i = start + 4 + end + 3;
                continue;
            }
            break;
        }
        let Some(end) = find_tag_end(xml, start + 1) else {
            break;
        };
        let inside = &xml[start + 1..end];
        if !inside.starts_with('/')
            && !inside.starts_with('?')
            && !inside.starts_with('!')
            && !inside.trim_end().ends_with('/')
        {
            let name_end = inside
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(inside.len());
            let raw_name = &inside[..name_end];
            let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
            if local.eq_ignore_ascii_case(local_name) {
                let close_needle = format!("</{raw_name}");
                let rest = &xml[end + 1..];
                if let Some(close_pos) = find_ascii_ci(rest, &close_needle) {
                    return Some(rest[..close_pos].to_string());
                }
            }
        }
        i = end + 1;
    }
    None
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vikit-launcher-dump-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_microsoft_game_config_title_publisher_and_artwork() {
        let dir = temp_dir("mgc");
        let exe = dir.join("game_master.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(dir.join("tile_480.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.join("splash.png"), b"\x89PNG").unwrap();
        std::fs::write(
            dir.join("MicrosoftGame.Config"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<Game configVersion="1">
  <ShellVisuals
    DefaultDisplayName="Example Title &amp; Co."
    PublisherDisplayName="Example Studio"
    Description="An example packaged game."
    Square480x480Logo="tile_480.png"
    SplashScreenImage="splash.png" />
  <ExecutableList>
    <Executable Name="game_master.exe" OverrideDisplayName="Example Override" />
  </ExecutableList>
</Game>"#,
        )
        .unwrap();

        let meta = read_dump_metadata(&exe);
        assert_eq!(meta.title.as_deref(), Some("Example Override"));
        assert_eq!(meta.publisher.as_deref(), Some("Example Studio"));
        assert_eq!(
            meta.description.as_deref(),
            Some("An example packaged game.")
        );
        assert_eq!(meta.cover_source, Some(dir.join("tile_480.png")));
        assert_eq!(meta.hero_source, Some(dir.join("splash.png")));
        assert!(meta.lists_executable(&exe));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_appx_manifest_and_scale_qualified_assets() {
        let dir = temp_dir("appx");
        let bin_dir = dir.join("Binaries").join("WinGDK");
        let assets = dir.join("Assets");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&assets).unwrap();
        let exe = bin_dir.join("demo.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(assets.join("Tile.scale-200.png"), b"\x89PNG").unwrap();
        std::fs::write(assets.join("Splash.png"), b"\x89PNG").unwrap();
        std::fs::write(
            dir.join("AppxManifest.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Package xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10">
  <Properties>
    <DisplayName>Sample Adventure</DisplayName>
    <PublisherDisplayName>Sample Publisher</PublisherDisplayName>
    <Description>Offline manifest description.</Description>
  </Properties>
  <Applications>
    <Application Id="App" Executable="Binaries\WinGDK\demo.exe">
      <uap:VisualElements DisplayName="ms-resource:Title" Square150x150Logo="Assets\Tile.png">
        <uap:SplashScreen Image="Assets\Splash.png" />
      </uap:VisualElements>
    </Application>
  </Applications>
</Package>"#,
        )
        .unwrap();

        let meta = read_dump_metadata(&exe);
        assert_eq!(meta.title.as_deref(), Some("Sample Adventure"));
        assert_eq!(meta.publisher.as_deref(), Some("Sample Publisher"));
        assert_eq!(
            meta.description.as_deref(),
            Some("Offline manifest description.")
        );
        assert_eq!(meta.cover_source, Some(assets.join("Tile.scale-200.png")));
        assert_eq!(meta.hero_source, Some(assets.join("Splash.png")));
        assert!(meta.lists_executable(&exe));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
