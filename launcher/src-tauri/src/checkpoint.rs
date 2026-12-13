//! What the runtime's shader preparation has finished, read from its
//! checkpoint file (`prepare-checkpoint.txt` in the runtime's `pipelines`
//! folder under the cache directory). Parse only: a missing or damaged file
//! reads as "nothing prepared".
//!
//! The runtime stamps a checkpoint with its own version; the launcher cannot
//! learn the version of a selected runtime without running it, so a
//! checkpoint counts as stale when it was written before the runtime binary
//! was (an update replaces the binary).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{effective_cache_dir_for_runtime, GameEntry, GlobalSettings};
use crate::runtime::resolve_runtime_for_game;

pub const FILE_NAME: &str = "prepare-checkpoint.txt";

/// The tier a checkpoint was made at.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    #[default]
    None,
    Playable,
    Full,
}

/// A parsed checkpoint (`tier`: `none` when the file is missing or garbled).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub tier: Tier,
    pub complete: bool,
    pub runtime_version: Option<String>,
    pub done_count: u64,
    /// The header names the quad variant rule (`quad_variants=`). A
    /// checkpoint without it was written before preparation made those
    /// variants and does not cover what a run asks for.
    #[serde(skip)]
    pub has_quad_rule: bool,
    /// The header names the naming rule of the blobs (`names=`, 2 or more).
    /// An older one saved pipelines with static samplers under names a run
    /// never asks for.
    #[serde(skip)]
    pub has_naming_rule: bool,
}

/// What the game page shows about a game's preparation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareStatus {
    /// The selected runtime keeps a checkpoint at all (the bundled `larp`
    /// runtime does; others have none and show no notice).
    pub supported: bool,
    #[serde(flatten)]
    pub checkpoint: Checkpoint,
    /// Written before the selected runtime binary: prepared for an older
    /// version.
    pub stale: bool,
}

/// `<cache dir>/pipelines/prepare-checkpoint.txt`: the runtime keeps its
/// pipelines beside its `shaders` folder (`d3d12x::use_shader_cache`).
pub fn path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("pipelines").join(FILE_NAME)
}

/// Parses a checkpoint's text: `key=value` header lines (with `tier=`,
/// `runtime_version=` and `complete=`), a `--` line, then one 32-digit key
/// per finished pipeline. Anything else is ignored.
pub fn parse(text: impl BufRead) -> Checkpoint {
    let mut out = Checkpoint::default();
    let mut in_keys = false;
    for line in text.lines().map_while(Result::ok) {
        let line = line.trim();
        if in_keys {
            if line.len() == 32 && line.bytes().all(|b| b.is_ascii_hexdigit()) {
                out.done_count += 1;
            }
        } else if line == "--" {
            in_keys = true;
        } else if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "tier" => {
                    out.tier = match value.trim() {
                        "full" => Tier::Full,
                        "playable" => Tier::Playable,
                        _ => Tier::None,
                    }
                }
                "quad_variants" => out.has_quad_rule = true,
                "names" => out.has_naming_rule = value.trim().parse::<u32>().is_ok_and(|n| n >= 2),
                "complete" => out.complete = value.trim() == "true",
                "runtime_version" if !value.trim().is_empty() => {
                    out.runtime_version = Some(value.trim().to_owned())
                }
                _ => {}
            }
        }
    }
    // Without its header a file says nothing.
    if out.tier == Tier::None {
        out = Checkpoint::default();
    }
    out
}

/// Whether a checkpoint written at `checkpoint_at` (unix seconds) is older
/// than the runtime binary written at `runtime_at`.
pub fn is_stale(checkpoint_at: Option<u64>, runtime_at: Option<u64>) -> bool {
    matches!((checkpoint_at, runtime_at), (Some(c), Some(r)) if c < r)
}

fn modified(path: &Path) -> Option<u64> {
    path.metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// The preparation status of `game` under the runtime it would run with.
pub fn status(settings: &GlobalSettings, game: &GameEntry) -> PrepareStatus {
    let Some((runtime, profile)) = resolve_runtime_for_game(settings, Some(game)) else {
        return PrepareStatus::default();
    };
    if !crate::runtime::is_larp_runtime(&runtime) {
        return PrepareStatus::default();
    }
    let cache = effective_cache_dir_for_runtime(settings, profile.as_ref());
    let file = path(&cache);
    let checkpoint = std::fs::File::open(&file)
        .map(|f| parse(BufReader::new(f)))
        .unwrap_or_default();
    let stale = checkpoint.tier != Tier::None
        && (is_stale(modified(&file), modified(&runtime))
            || !checkpoint.has_quad_rule
            || !checkpoint.has_naming_rule);
    PrepareStatus {
        supported: true,
        checkpoint,
        stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn sample(tier: &str, complete: &str) -> String {
        format!(
            "runtime_version=0.2.0\npack_digest=aa\nexecutable_digest=bb\nadapter=gpu\nsettings_hash=cc\ntier={tier}\ncomplete={complete}\nplanned=3\n--\n{KEY}\n{KEY}\n\nnot a key\n"
        )
    }

    #[test]
    fn parses_full_and_playable_checkpoints() {
        let full = parse(sample("full", "true").as_bytes());
        assert_eq!(full.tier, Tier::Full);
        assert!(full.complete);
        assert_eq!(full.runtime_version.as_deref(), Some("0.2.0"));
        assert_eq!(full.done_count, 2);
        let playable = parse(sample("playable", "false").as_bytes());
        assert_eq!(playable.tier, Tier::Playable);
        assert!(!playable.complete);
    }

    #[test]
    fn checkpoint_without_the_quad_rule_is_marked() {
        let old = parse(sample("full", "true").as_bytes());
        assert!(old.complete && !old.has_quad_rule);
        let new = parse(
            sample("full", "true")
                .replace("settings_hash=cc", "settings_hash=cc\nquad_variants=2")
                .as_bytes(),
        );
        assert!(new.complete && new.has_quad_rule);
    }

    #[test]
    fn checkpoint_without_the_naming_rule_is_marked() {
        let head =
            sample("full", "true").replace("settings_hash=cc", "settings_hash=cc\nquad_variants=2");
        let old = parse(head.as_bytes());
        assert!(old.complete && old.has_quad_rule && !old.has_naming_rule);
        let v1 = parse(
            head.replace("quad_variants=2", "quad_variants=2\nnames=1")
                .as_bytes(),
        );
        assert!(!v1.has_naming_rule);
        let new = parse(
            head.replace("quad_variants=2", "quad_variants=2\nnames=2")
                .as_bytes(),
        );
        assert!(new.complete && new.has_quad_rule && new.has_naming_rule);
    }

    #[test]
    fn tolerates_missing_and_garbled_files() {
        assert_eq!(parse("".as_bytes()), Checkpoint::default());
        assert_eq!(
            parse("complete=true\n--\n".as_bytes()),
            Checkpoint::default()
        );
        assert_eq!(parse(&[0xff, 0xfe, b'\n', 0x00][..]), Checkpoint::default());
        let odd = parse("tier=weird\ncomplete=true".as_bytes());
        assert_eq!(odd, Checkpoint::default());
        // A header with no keys: nothing done.
        let cut = parse("tier=full\nruntime_version=0.2.0".as_bytes());
        assert_eq!(
            (cut.tier, cut.complete, cut.done_count),
            (Tier::Full, false, 0)
        );
    }

    #[test]
    fn stale_when_older_than_the_runtime() {
        assert!(is_stale(Some(10), Some(20)));
        assert!(!is_stale(Some(20), Some(20)));
        assert!(!is_stale(Some(30), Some(20)));
        assert!(!is_stale(None, Some(20)));
        assert!(!is_stale(Some(10), None));
    }

    #[test]
    fn checkpoint_lives_under_the_pipelines_folder() {
        let p = path(Path::new("cache"));
        assert!(p.ends_with(Path::new("pipelines").join(FILE_NAME)));
    }

    #[test]
    fn status_serializes_flat_camel_case() {
        let json = serde_json::to_string(&PrepareStatus {
            supported: true,
            checkpoint: Checkpoint {
                tier: Tier::Full,
                complete: true,
                runtime_version: Some("0.2.0".into()),
                done_count: 4,
                has_quad_rule: true,
                has_naming_rule: true,
            },
            stale: false,
        })
        .unwrap();
        assert!(json.contains("\"tier\":\"full\""), "{json}");
        assert!(
            json.contains("\"doneCount\":4") && json.contains("\"runtimeVersion\":\"0.2.0\""),
            "{json}"
        );
    }
}
