//! `larp warm`: host pipelines made ahead of a run, from the list of the
//! pipelines the title created in earlier runs (`pipeline/created.rs`), so
//! the next start's menu hold finds them made. Ported from the `core`
//! runtime's offline warm, without its child-per-batch processes: the
//! workers in `pipeline/make.rs` already run the driver's compiler on their
//! own threads.
//!
//! `--used` warms only the pipelines an earlier run drew and the compute
//! ones (`LARP_WARM=used`); without it every recorded creation is warmed
//! (the full pass), even where a seeded drawn list would otherwise make
//! `used` the default. The drawn and early lists a title pack carries are
//! seeded into the cache before the list is read (`pipeline/make.rs`).

use anyhow::Result;

pub fn run(jobs: Option<usize>, used: bool) -> Result<()> {
    for name in [
        "LARP_INTERP_HIGH_HALF",
        "LARP_MESH_EXACT",
        "LARP_F16_NATIVE",
        "LARP_F16_SM62",
        "LARP_AUTO_ALIKE",
        "LARP_FAST_LEGACY_MUL",
        "LARP_MESH_EDGE_FLAGS",
    ] {
        if std::env::var_os(name).is_none() {
            // SAFETY: this command has not started pipeline workers.
            unsafe { std::env::set_var(name, "1") };
        }
    }
    if used && std::env::var_os("LARP_KEEP_SIBLINGS").is_none() {
        // SAFETY: as above.
        unsafe { std::env::set_var("LARP_KEEP_SIBLINGS", "1") };
    }
    let cfg = larp_core::Config::load()?;
    let shaders = cfg.cache_subdir("shaders")?;
    // The translated shaders and the pipeline blobs the list refers to.
    larp_hle::modules::d3d12x::use_shader_cache(shaders);
    larp_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    // The temperature of this command: `larp warm` is the full pass, so it
    // must not inherit the drawn-list default (`used`) that the switches
    // give a run. `--used` asks for that pass. A value in the environment
    // is left as the user set it.
    if let Some(jobs) = jobs {
        // `pipeline/make.rs` (`worker_count`) reads this when it starts the
        // makers.
        // SAFETY: no pipeline worker (nor any other thread of ours) exists
        // yet; this is the first thread of the command.
        unsafe { std::env::set_var("LARP_PIPELINE_WORKERS", jobs.to_string()) };
    }
    if used {
        // SAFETY: as above; the flag is the user's explicit choice.
        unsafe { std::env::set_var("LARP_WARM", "used") };
    } else if std::env::var_os("LARP_WARM").is_none() {
        // SAFETY: as above. The full pass is this command's job; `0` is the
        // warm's off mode, which queues every listed creation as before.
        unsafe { std::env::set_var("LARP_WARM", "0") };
    }
    let (queued, total, missing) = larp_hle::modules::d3d12x::warm_listed();
    // The writer's queue is flushed here too: a process that ends early
    // keeps what was made (the warm flushes it at its end).
    larp_hle::modules::d3d12x::save_pipeline_cache();
    // Not "warm: N of M": the warm has already said what it made, and this
    // count says how many creations the list held (`--used` leaves the rest
    // for the run, so the two differ).
    println!(
        "warm: done, {queued} of {total} creations queued ({missing} without a stored shader)"
    );
    Ok(())
}
