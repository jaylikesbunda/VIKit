//! One-shot exporter: writes the build-specific tables compiled into
//! `larp-game` to a title pack (`profile.json` + `early-pipelines.txt`).
//!
//! ```text
//! cargo run --offline --release -p larp-game --example export_title_pack -- <pack-dir>
//! ```
//!
//! The destination defaults to `title-pack` in the working directory when no
//! argument is passed. Nothing is copied by hand: the exporter serializes the
//! constants themselves.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("title-pack"));
    let summary = larp_game::title_pack::write_pack(&dir)?;
    println!("wrote {}", summary.dir.display());
    println!(
        "  profile.json: {} bytes, {} hooks, {} mips, {} settings",
        summary.profile_bytes, summary.hooks, summary.mips, summary.settings
    );
    println!(
        "  early-pipelines.txt: {} bytes from {}",
        summary.early_pipelines_bytes,
        summary.early_pipelines.join(", ")
    );
    Ok(())
}
