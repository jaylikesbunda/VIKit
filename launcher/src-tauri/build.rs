use std::path::PathBuf;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Embeds the runtime that `var` names, if set: sets `cfg` and the
/// `<var>_PATH` / `<var>_HASH` compile-time variables.
fn embed(var: &str, cfg: &str) {
    println!("cargo::rustc-check-cfg=cfg({cfg})");
    println!("cargo:rerun-if-env-changed={var}");
    let Some(raw) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
        return;
    };
    let path = PathBuf::from(&raw);
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|e| {
        panic!(
            "{var} points to '{}' which could not be read: {e}",
            path.display()
        )
    });
    let bytes = std::fs::read(&canonical)
        .unwrap_or_else(|e| panic!("could not read {var} '{}': {e}", canonical.display()));
    assert!(
        !bytes.is_empty(),
        "{var} '{}' is empty",
        canonical.display()
    );
    let hash = format!("{:016x}", fnv1a64(&bytes));
    println!("cargo:rerun-if-changed={}", canonical.display());
    println!("cargo:rustc-cfg={cfg}");
    println!("cargo:rustc-env={var}_PATH={}", canonical.display());
    println!("cargo:rustc-env={var}_HASH={hash}");
}

fn main() {
    embed("VIKIT_EMBED_VICTORY", "vikit_embedded_victory");
    // The diagnostics runtime (`--features diagnostics`): timeline profiles
    // and A/B runs.
    embed("VIKIT_EMBED_VICTORY_DIAG", "vikit_embedded_victory_diag");
    tauri_build::build();
}
