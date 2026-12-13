//! The proven switch set, on by default for `larp run`, `prepare` and `warm` (7 Dec).
//!
//! [`apply`] is the first thing `main` does: before the logger, the profiler
//! hook and the command line are touched, and before any thread of ours
//! exists. Every switch below is read lazily (a `OnceLock` or a function
//! called once the title is being prepared), never before `main`: there is
//! no pre-`main` initialiser in the program (no `ctor`, no `.CRT$XCU` entry
//! of ours; the C++ shim reads no environment), and clap takes none of them
//! from the environment. So setting a variable here is exactly the same as
//! the user having set it before starting the program.
//!
//! For each name of [`DEFAULTS`] that is NOT set, it is set to the value.
//! A name the user set, to anything (`0`, `off`, empty included), is left as
//! the user set it, with one exception that changes no behaviour: for the
//! names in [`QUIET_OFF`], whose parsers take `0` or `off` as off but say a
//! warning for it, a value of `0` or `off` removes the variable instead
//! (unset is off for each of them, silently). Every other name's parser
//! takes `0` as off as it stands.
//!
//! `LARP_DEFAULTS=off` (or `0`): nothing is set or removed (upstream behaviour unless
//! switches are set by hand). Unset, `report` or anything else: the defaults
//! apply. Either way one line says which names were defaulted and which were
//! left as the user set them. Only for the `run`, `prepare` and `warm`
//! subcommands: the three translate and name pipelines, and must do it with
//! exactly the same switches.

/// The switch set of the best four-lap flight (F17), less its preference
/// (`BORDERLESS`, `NO_VIGNETTE`), tooling (`DRIVE_*`, `MOUSE_CAPTURE`) and
/// report-only switches. Names without the `LARP_` prefix.
const DEFAULTS: &[(&str, &str)] = &[
    ("COPY_SLABS", "1"),
    ("HEAP_AHEAD", "1"),
    ("BUFFER_AHEAD", "1"),
    ("ONE_MAKER", "1"),
    ("VIEW_SHAPES", "1"),
    ("VIEW_FINISH_GUARD", "1"),
    ("RECSET_GUARD", "1"),
    ("KEEP_DRAWN", "1"),
    ("KEEP_SIBLINGS", "1"),
    ("RT_FAST_TRACE", "1"),
    ("RT_BUILD_QUEUE", "compute"),
    ("RT_STRUCT_CACHE", "1"),
    ("F16_NATIVE", "1"),
    ("F16_SM62", "1"),
    ("AUTO_ALIKE", "1"),
    ("FAST_LEGACY_MUL", "1"),
    ("SHADER_TABLE_CBVS", "16"),
    ("SHADER_VIEW_CBVS", "1"),
    ("SHADER_MESH_FOLD", "1"),
    ("SWEEP", "1"),
    ("TEX_SPARES", "1"),
    ("TEX_MAKE", "ahead"),
    ("MESH_EDGE_FLAGS", "1"),
    ("BULK_CORES", "after_warm"),
    ("CARD_WAIT", "1"),
    ("HOOK_CATCH", "1"),
    ("FEED_ON_STALL", "1"),
    ("PRESENT_SIZE", "output"),
    ("SEND_AS_PREPARED", "1"),
    ("FIRST_DRAW", "verify"),
    ("RECORD_SIDE", "1"),
    ("RECORD_SIDE_PARTS", "reserve"),
    ("RECORD_SIDE_POOLS", "wide"),
    ("PATCH_CLZERO", "1"),
    ("PATCH_WAITS", "1"),
    ("INTERP_HIGH_HALF", "1"),
    ("MESH_EXACT", "1"),
    ("AUDIO_PRIORITY", "1"),
    ("AUDIO_BUFFER_MS", "1"),
    ("XMA_HOLD_MS", "1"),
    ("XMA_REFILL", "1"),
    ("READBACK_LOCK", "1"),
    ("FAST_HEAP_TABLES", "1"),
    ("VIEW_STRIPES", "1"),
    ("OPT_VIEW_MIRROR", "1"),
    ("OPT_RELEASE_HELD", "1"),
    ("OPT_LIST_REUSE", "1"),
    // Added 7 Dec after the four-lap flight N5 (and A1, LV1, DP1): fewer
    // frame-to-frame jumps and a lower worst 1 % on warm laps than F17.
    ("ALIAS_SHARE", "1"),
    ("FEED_MERGE", "1"),
    ("VIEW_PADDING", "1"),
    ("RANGE_LOCK", "1"),
    ("RANGE_PATCH", "1"),
    ("ROWS_KEEP", "1"),
    ("JOIN_WAKE", "1"),
    // v0.3.0 flight-verified winners.
    ("RT_SCOPED_UAV", "1"),
    ("GPU_DETILE", "1"),
    ("PIPE_AHEAD", "1"),
    ("RT_KEEP_INDICES", "1"),
    ("FAST_STAGE", "1"),
    ("SPAN_MEMO", "1"),
    ("OPUS", "lib"),
    ("STREAM_FAST", "1"),
    ("WDDM_BATCH", "1"),
    ("ALLOCATOR_TRIM", "1"),
    ("UAV_LIST_SCOPE", "1"),
    ("LAYER_BARRIERS", "1"),
    ("SCOPED_SYNC", "1"),
    // v0.4.0 flight-verified winners.
    ("DIRECT_TABLE_SLOTS", "1"),
    ("PACKED_HEAP_SHIFTS", "1"),
    ("CONST_SHIFT_FOLD", "1"),
    ("LANE_PAIRS_SELECTIVE", "1"),
    ("LANE_PAIRS_LDS", "1"),
    ("LANE_PAIRS_LDS_MAX_GROUP", "1024"),
    ("PSO_SHARE", "1"),
];

/// Names whose parser takes `0` or `off` as off with a warning ("none of
/// report and 1; off"): a user's `0`/`off` is removed so the switch is
/// unset, which each parser takes as off without one. Not
/// `RECORD_SIDE_PARTS`: unset there means both parts, so its `0` is kept
/// (no part: the closest to off it has).
const QUIET_OFF: &[&str] = &[
    "OPT_LIST_REUSE",
    "F16_SM62",
    "VIEW_FINISH_GUARD",
    "KEEP_DRAWN",
    "BULK_CORES",
    "CARD_WAIT",
    "PRESENT_SIZE",
    "SEND_AS_PREPARED",
    "FIRST_DRAW",
    "RECORD_SIDE",
    "RECORD_SIDE_POOLS",
    "READBACK_LOCK",
    "FAST_HEAP_TABLES",
    "RT_FAST_TRACE",
    "RT_BUILD_QUEUE",
    "RT_STRUCT_CACHE",
    "COMPUTE_QUEUE",
    "COMPUTE_LIST_GATE",
    "TEX_SPARES",
    "TEX_MAKE",
    "SWEEP",
];

/// What [`apply`] did, said by [`say`] once the logger is up.
pub struct Applied {
    line: Option<String>,
}

/// Whether the command line asks for `run`, `prepare` or `warm` (the first
/// argument that is not an option; the front end has no global options
/// taking a value). All three paths must translate and compile with exactly
/// the same switches.
fn is_run() -> bool {
    std::env::args_os()
        .skip(1)
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .is_some_and(|a| takes_defaults(&a.to_string_lossy()))
}

fn takes_defaults(command: &str) -> bool {
    matches!(command, "run" | "prepare" | "warm")
}

/// The defaults of `command` that reach the translator (the switches the
/// translation digest covers).
#[cfg(test)]
fn translator_defaults(command: &str) -> Vec<(&'static str, &'static str)> {
    if !takes_defaults(command) {
        return Vec::new();
    }
    DEFAULTS
        .iter()
        .copied()
        .filter(|(name, _)| larp_shader::SWITCHES.iter().any(|s| s.strip_prefix("LARP_") == Some(name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_run_and_prepare_translate_with_the_same_switches() {
        let run = translator_defaults("run");
        assert_eq!(run, translator_defaults("prepare"));
        assert_eq!(run, translator_defaults("warm"));
        for name in [
            "SHADER_TABLE_CBVS", "SHADER_VIEW_CBVS", "SHADER_MESH_FOLD", "MESH_EDGE_FLAGS", "AUTO_ALIKE",
            "DIRECT_TABLE_SLOTS", "PACKED_HEAP_SHIFTS", "CONST_SHIFT_FOLD",
            "LANE_PAIRS_SELECTIVE", "LANE_PAIRS_LDS", "LANE_PAIRS_LDS_MAX_GROUP",
        ] {
            assert!(run.iter().any(|(n, _)| *n == name), "{name} is not a translator default");
        }
        assert!(translator_defaults("translate").is_empty());
    }

    #[test]
    fn flight_defaults_and_opt_in_switches() {
        for pair in [
            ("DIRECT_TABLE_SLOTS", "1"),
            ("PACKED_HEAP_SHIFTS", "1"),
            ("CONST_SHIFT_FOLD", "1"),
            ("LANE_PAIRS_SELECTIVE", "1"),
            ("LANE_PAIRS_LDS", "1"),
            ("LANE_PAIRS_LDS_MAX_GROUP", "1024"),
            ("PSO_SHARE", "1"),
        ] {
            assert!(DEFAULTS.contains(&pair), "{pair:?} is not a default");
        }
        for name in ["FAST_FP", "FEED_LOCK", "FEED_NOALLOC", "VIEW_WRITE_LAZY", "GFX_TABLE_CBVS"] {
            assert!(!DEFAULTS.iter().any(|(n, _)| *n == name), "{name} must remain opt-in");
        }
    }
}

/// Sets the defaults. Call first in `main`, while the process has no thread
/// of ours (see the module's text).
pub fn apply() -> Applied {
    if !is_run() {
        return Applied { line: None };
    }
    let off = std::env::var("LARP_DEFAULTS")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0"));
    let (mut defaulted, mut kept, mut cleared) = (Vec::new(), Vec::new(), Vec::new());
    for &(name, value) in DEFAULTS {
        let var = format!("LARP_{name}");
        match std::env::var_os(&var) {
            None if off => {}
            None => {
                // SAFETY: no other thread of this program exists yet (first
                // call of `main`, before the logger, the profiler hook and any
                // spawn); on Windows the variable lives in the process block,
                // which the system locks for each call.
                unsafe { std::env::set_var(&var, value) };
                defaulted.push(format!("{name}={value}"));
            }
            Some(v) => {
                let text = v.to_string_lossy().into_owned();
                let low = text.trim().to_ascii_lowercase();
                if !off && QUIET_OFF.contains(&name) && (low == "0" || low == "off") {
                    // SAFETY: as above.
                    unsafe { std::env::remove_var(&var) };
                    cleared.push(format!("{name}={text}"));
                } else {
                    kept.push(format!("{name}={text}"));
                }
            }
        }
    }
    let line = if off {
        format!(
            "defaults (LARP_DEFAULTS=off): none applied, nothing changed (upstream behaviour unless set by hand); of \
             the {} default names, set by the user: {}",
            DEFAULTS.len(),
            list(&kept)
        )
    } else {
        format!(
            "defaults (LARP_DEFAULTS={}): defaulted {} of {}: {}; left as the user set them: {}{}",
            std::env::var("LARP_DEFAULTS").map(|v| v.trim().to_owned()).unwrap_or_else(|_| "unset".into()),
            defaulted.len(),
            DEFAULTS.len(),
            list(&defaulted),
            list(&kept),
            if cleared.is_empty() { String::new() } else { format!("; set to 0/off by the user (unset, off): {}", list(&cleared)) }
        )
    };
    Applied { line: Some(line) }
}

fn list(names: &[String]) -> String {
    if names.is_empty() { "none".into() } else { names.join(" ") }
}

/// Says the one line (after `larp_core::logging::init`).
pub fn say(applied: &Applied) {
    if let Some(line) = &applied.line {
        tracing::info!("{line}");
    }
}
