use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Removes ANSI CSI escape sequences while preserving ordinary text.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut last_was_esc = false;
                for next in chars.by_ref() {
                    if next == '\x07' || (last_was_esc && next == '\\') {
                        break;
                    }
                    last_was_esc = next == '\u{1b}';
                }
            }
            _ => {}
        }
    }
    out
}

pub fn quote_arg(value: &Path) -> String {
    let text = value.to_string_lossy();
    if text.chars().any(char::is_whitespace) {
        format!("\"{}\"", text.replace('"', "\\\""))
    } else {
        text.into_owned()
    }
}

pub fn command_line(binary: &Path, args: &[String]) -> String {
    let mut parts = vec![quote_arg(binary)];
    parts.extend(args.iter().map(|arg| {
        if arg.chars().any(char::is_whitespace) {
            format!("\"{}\"", arg.replace('"', "\\\""))
        } else {
            arg.clone()
        }
    }));
    parts.join(" ")
}

pub fn title_from_executable(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Game")
        .trim();
    let cleaned = stem.replace(['_', '-'], " ");
    let mut words = Vec::new();
    for word in cleaned.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "x64" | "win64" | "windows" | "shipping" | "master" | "release"
        ) {
            continue;
        }
        words.push(word);
    }
    let joined = if words.is_empty() {
        stem.to_string()
    } else {
        words.join(" ")
    };
    let title = joined.trim();
    if title.is_empty() {
        "Game".into()
    } else {
        title.to_string()
    }
}

pub fn image_mime(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        Some(ext) if ext == "png" => Some("image/png"),
        Some(ext) if ext == "jpg" || ext == "jpeg" => Some("image/jpeg"),
        Some(ext) if ext == "webp" => Some("image/webp"),
        Some(ext) if ext == "gif" => Some("image/gif"),
        Some(ext) if ext == "bmp" => Some("image/bmp"),
        Some(ext) if ext == "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

pub fn exe_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn is_probably_game_exe(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    let name = exe_name(path);
    ![
        "uninstall",
        "unins",
        "setup",
        "installer",
        "redist",
        "crashhandler",
        "crashreporter",
        "reporter",
        "updater",
        "dotnet",
        "vcredist",
        "dxsetup",
        "victory",
        "vikit",
        "viper",
        "guest-loader",
        "shvi_",
    ]
    .iter()
    .any(|bad| name.contains(bad))
}

pub fn normalize_path_input(path: &str) -> PathBuf {
    PathBuf::from(path.trim().trim_matches('"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_sequences() {
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m plain"), "ok plain");
    }

    #[test]
    fn strips_hyperlink_like_osc_sequences() {
        assert_eq!(strip_ansi("a\u{1b}]8;;x\u{0007}b"), "ab");
    }

    #[test]
    fn makes_neutral_titles() {
        assert_eq!(
            title_from_executable(Path::new("Example_Game_x64.exe")),
            "Example Game"
        );
        assert_eq!(title_from_executable(Path::new("game.exe")), "game");
    }

    #[test]
    fn filters_common_helper_executables() {
        assert!(!is_probably_game_exe(Path::new("uninstall.exe")));
        assert!(!is_probably_game_exe(Path::new("vcredist_x64.exe")));
        assert!(is_probably_game_exe(Path::new("title.exe")));
    }
}
