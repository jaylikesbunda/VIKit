//! `larp prepare`: resolve a Title Pack's compact pipeline recipes against
//! the user's own game dump, translate the referenced shaders once, and
//! compile the selected native PSO descriptors. The title executable is not
//! run.
//!
//! The pack is the only place title-specific data lives. This command and
//! `larp-core` read the pack's schemas and drive the same translator, host
//! device, shader cache and blob cache that `larp run` uses.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use larp_hle::modules::d3d12x::prepare as gpu_prepare;
use serde_json::Value;

use crate::shader::MAX_FILE;

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum TierArg {
    Playable,
    Full,
}

impl TierArg {
    fn tier(self) -> gpu_prepare::Tier {
        match self {
            TierArg::Playable => gpu_prepare::Tier::Playable,
            TierArg::Full => gpu_prepare::Tier::Full,
        }
    }
}

pub fn run(
    game_exe: &Path,
    tier: TierArg,
    driver_workers: Option<usize>,
    jobs: Option<usize>,
    checkpoint: Option<PathBuf>,
) -> Result<()> {
    if !game_exe.is_file() {
        bail!("game executable does not exist: {}", game_exe.display());
    }
    let cfg = larp_core::Config::load()?;
    larp_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    gpu_prepare::reset_stop();
    // The launcher's Pause and Cancel are stdin commands, not OS suspension:
    // even the scan phase can stop without leaving a partial artifact.
    let _control = std::thread::Builder::new()
        .name("larp-prepare-control".into())
        .spawn(|| {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                match line.trim().to_ascii_lowercase().as_str() {
                    "pause" => gpu_prepare::request_stop(gpu_prepare::StopReason::Pause),
                    "cancel" | "stop" => gpu_prepare::request_stop(gpu_prepare::StopReason::Cancel),
                    _ => {}
                }
            }
        });
    let game_dir = game_exe.parent().unwrap_or(Path::new("."));
    let pack = title_pack_dir(game_dir)?;
    validate_pack(&pack)?;
    // SAFETY: no pipeline worker exists yet.
    unsafe { std::env::set_var("LARP_TITLE_PACK", &pack) };
    larp_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    let exe_digest = gpu_prepare::executable_digest(game_exe).map_err(anyhow::Error::msg)?;
    // SAFETY: no pipeline worker exists yet.
    unsafe { std::env::set_var("LARP_TITLE_EXE_DIGEST", &exe_digest) };
    let recipes = read_recipes(&pack, &exe_digest)?;
    let pack_digest = gpu_prepare::current_pack_digest()
        .ok_or_else(|| anyhow::anyhow!("LARP_TITLE_PACK is not set"))?;
    let settings_hash = gpu_prepare::current_settings_hash();
    let priority_keys = read_keys(&pack, &["drawn-pipelines.txt", "early-pipelines.txt"])?;
    let required: HashSet<String> = recipes
        .iter()
        .flat_map(|r| r.shaders.iter().map(|(_, hash)| hash.clone()))
        .collect();
    println!(
        "{{\"event\":\"prepare\",\"phase\":\"scan\",\"done\":0,\"total\":{},\"compiled\":0,\"cached\":0,\"aliased\":0,\"failed\":0,\"eta_secs\":0}}",
        required.len()
    );
    let containers = scan_containers(game_dir, &required)?;
    if let Some(reason) = gpu_prepare::requested_stop_reason() {
        println!(
            "{{\"event\":\"prepare_result\",\"tier\":\"{}\",\"complete\":false,\"paused\":{},\"cancelled\":{},\"planned_title_pipelines\":0,\"done\":0,\"elapsed_ms\":0}}",
            tier.tier().as_str(),
            reason == "pause",
            reason == "cancel"
        );
        return Ok(());
    }
    if containers.len() < required.len() {
        let have: HashSet<String> = containers.keys().cloned().collect();
        let mut missing: Vec<_> = required.difference(&have).take(12).cloned().collect();
        missing.sort();
        bail!(
            "{} of {} shaders named by the title pack were not found in the game dump (first: {})",
            required.len() - containers.len(),
            required.len(),
            missing.join(", ")
        );
    }
    println!(
        "prepare: {} recipes, {} shader containers, {} priority keys, tier {}",
        recipes.len(),
        containers.len(),
        priority_keys.len(),
        tier.tier().as_str()
    );
    let translation_workers = jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map_or(4, |n| n.get().saturating_sub(2).max(1))
    });
    let driver_workers = driver_workers.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map_or(4, |n| (n.get() / 4).clamp(2, 8))
    });
    if let Some(reason) = gpu_prepare::requested_stop_reason() {
        println!(
            "{{\"event\":\"prepare_result\",\"tier\":\"{}\",\"complete\":false,\"paused\":{},\"cancelled\":{},\"planned_title_pipelines\":0,\"done\":0,\"elapsed_ms\":0}}",
            tier.tier().as_str(),
            reason == "pause",
            reason == "cancel"
        );
        return Ok(());
    }
    // The run's own environment must be the prepare environment. The
    // launcher sets `LARP_TITLE_PACK`; the CLI may be invoked by hand.
    // SAFETY: no pipeline worker exists yet.
    unsafe {
        std::env::set_var("LARP_TITLE_PACK", &pack);
        std::env::set_var("LARP_TITLE_EXE_DIGEST", &exe_digest);
    }
    let report = gpu_prepare::run(gpu_prepare::PrepareOptions {
        tier: tier.tier(),
        driver_workers,
        translation_workers,
        checkpoint: checkpoint.unwrap_or_default(),
        pack_digest,
        executable_digest: exe_digest,
        settings_hash,
        priority_keys,
        quad_keys: recipes_quad_keys(&pack)?,
        records: recipes,
        containers,
    })
    .map_err(anyhow::Error::msg)?;
    if report.pause_requested {
        println!(
            "prepare: paused at {} of {}; resume will skip every completed blob",
            report.compiled + report.cache_hits,
            report.planned_title_pipelines
        );
    } else if report.cancel_requested {
        println!("prepare: cancelled cleanly; completed blobs and checkpoint rows are durable");
    } else if !report.complete {
        bail!(
            "preparation did not complete: {} planned, {} compiled, {} cached, {} failed",
            report.planned_title_pipelines,
            report.compiled,
            report.cache_hits,
            report.failed
        );
    }
    Ok(())
}

fn title_pack_dir(game_dir: &Path) -> Result<PathBuf> {
    if let Some(raw) = std::env::var_os("LARP_TITLE_PACK").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_dir() {
            return Ok(p);
        }
        if let Some(parent) = p.parent() {
            return Ok(parent.to_path_buf());
        }
    }
    let beside = game_dir.join("title-pack");
    if beside.is_dir() {
        return Ok(beside);
    }
    bail!("no Title Pack found: set LARP_TITLE_PACK to the bundled pack directory")
}

fn validate_pack(pack: &Path) -> Result<()> {
    for name in ["profile.json", "shader-rules.json"] {
        if !pack.join(name).is_file() {
            bail!("Title Pack is incomplete: {} is missing", pack.join(name).display());
        }
    }
    let replace = pack.join("shader-replace");
    let has_dxil = replace.is_dir()
        && std::fs::read_dir(&replace)
            .map(|mut it| {
                it.any(|e| {
                    e.ok()
                        .is_some_and(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("dxil")))
                })
            })
            .unwrap_or(false);
    if !has_dxil {
        bail!(
            "Title Pack is incomplete: {} has no compiled .dxil replacements (build the pack from shader-src with dxc)",
            replace.display()
        );
    }
    for name in ["manifest.json", "states.json", "pipelines.json"] {
        if !pack.join("pipeline-recipes").join(name).is_file() {
            bail!("Title Pack is incomplete: pipeline-recipes/{name} is missing");
        }
    }
    Ok(())
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
}

fn arr<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("{key}: expected an array"))
}

fn index(value: &Value) -> Result<usize> {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| anyhow::anyhow!("expected an index"))
}

fn hex_bytes(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        bail!("odd-length hex state");
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for i in (0..text.len()).step_by(2) {
        out.push(u8::from_str_radix(&text[i..i + 2], 16)?);
    }
    Ok(out)
}

fn read_recipes(pack: &Path, exe_digest: &str) -> Result<Vec<gpu_prepare::RecipeRecord>> {
    let dir = pack.join("pipeline-recipes");
    let manifest = read_json(&dir.join("manifest.json"))?;
    let expected = manifest.get("executable_blake3").and_then(Value::as_str);
    if let Some(expected) = expected {
        if !expected.eq_ignore_ascii_case(exe_digest) {
            bail!(
                "this Title Pack is for another game build (pack {}, executable {exe_digest})",
                &expected[..expected.len().min(16)]
            );
        }
    }
    let shader_sets = arr(&manifest, "shader_sets")?;
    let states_doc = read_json(&dir.join(manifest.get("state_shard").and_then(Value::as_str).unwrap_or("states.json")))?;
    let states = arr(&states_doc, "states")?;
    let pipeline_shards = manifest
        .get("pipeline_shards")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![Value::String("pipelines.json".into())]);
    let mut records = Vec::new();
    for shard in pipeline_shards {
        let name = shard.as_str().ok_or_else(|| anyhow::anyhow!("pipeline shard name"))?;
        let doc = read_json(&dir.join(name))?;
        for row in arr(&doc, "pipelines")? {
            let row = row.as_array().ok_or_else(|| anyhow::anyhow!("pipeline row"))?;
            let set = shader_sets.get(index(row.first().ok_or_else(|| anyhow::anyhow!("pipeline set"))?)?)
                .ok_or_else(|| anyhow::anyhow!("pipeline shader set out of range"))?;
            let shaders = set
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("shader set"))?
                .iter()
                .map(|pair| {
                    let pair = pair.as_array().ok_or_else(|| anyhow::anyhow!("stage/hash pair"))?;
                    let stage = pair.first().and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("stage"))?;
                    let hash = pair.get(1).and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("hash"))?;
                    Ok((stage.to_owned(), hash.to_owned()))
                })
                .collect::<Result<Vec<_>>>()?;
            let state = match row.get(1) {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let parts = states.get(index(value)?).and_then(Value::as_array)
                        .ok_or_else(|| anyhow::anyhow!("state out of range"))?;
                    let mut out = Vec::with_capacity(parts.len());
                    for part in parts {
                        let part = part.as_array().ok_or_else(|| anyhow::anyhow!("state part"))?;
                        let kind = part.first().and_then(Value::as_u64).ok_or_else(|| anyhow::anyhow!("state kind"))? as u32;
                        let data = part.get(1).and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("state data"))?;
                        out.push((kind, hex_bytes(data)?));
                    }
                    Some(out)
                }
            };
            records.push(gpu_prepare::RecipeRecord { shaders, state });
        }
    }
    Ok(records)
}

fn recipes_quad_keys(pack: &Path) -> Result<HashSet<String>> {
    let manifest = read_json(&pack.join("pipeline-recipes").join("manifest.json"))?;
    Ok(manifest
        .get("quads")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

fn read_keys(pack: &Path, files: &[&str]) -> Result<HashSet<String>> {
    let mut keys = HashSet::new();
    for file in files {
        if let Ok(text) = std::fs::read_to_string(pack.join(file)) {
            for line in text.lines() {
                let key = line.trim();
                if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    keys.insert(key.to_ascii_lowercase());
                }
            }
        }
    }
    Ok(keys)
}

fn scan_containers(game_dir: &Path, required: &HashSet<String>) -> Result<HashMap<String, Vec<u8>>> {
    let found = Mutex::new(HashMap::<String, Vec<u8>>::new());
    let scanned = AtomicUsize::new(0);
    let started = std::time::Instant::now();
    for entry in walkdir::WalkDir::new(game_dir).into_iter().filter_map(Result::ok) {
        if gpu_prepare::stop_requested()
            || found.lock().unwrap_or_else(|e| e.into_inner()).len() == required.len()
        {
            break;
        }
        if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else {
            continue;
        };
        if larp_game::sgd5::is_sgd5(&data) {
            let records: Vec<_> = larp_game::sgd5::records(&data).collect();
            let next = AtomicUsize::new(0);
            let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| loop {
                        if gpu_prepare::stop_requested() {
                            break;
                        }
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(record) = records.get(i) else { break };
                        let Some(bytes) = record.unpack() else { continue };
                        let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
                        if required.contains(&hash) {
                            found.lock().unwrap_or_else(|e| e.into_inner()).entry(hash).or_insert(bytes);
                        }
                        let n = scanned.fetch_add(1, Ordering::Relaxed) + 1;
                        if n % 512 == 0 {
                            let elapsed = started.elapsed().as_secs_f64().max(0.001);
                            println!(
                                "{{\"event\":\"prepare\",\"phase\":\"scan\",\"done\":{},\"total\":{},\"compiled\":0,\"cached\":0,\"aliased\":0,\"failed\":0,\"speed_per_sec\":{:.3},\"eta_secs\":0}}",
                                found.lock().unwrap_or_else(|e| e.into_inner()).len(),
                                required.len(),
                                n as f64 / elapsed
                            );
                            let _ = std::io::stdout().flush();
                        }
                    });
                }
            });
        }
        for offset in memchr::memmem::find_iter(&data, b"DXBC") {
            let Ok(container) = larp_shader::Container::parse(&data[offset..]) else { continue };
            let bytes = &data[offset..offset + container.size];
            let hash = blake3::hash(bytes).to_hex()[..16].to_owned();
            if required.contains(&hash) {
                found.lock().unwrap_or_else(|e| e.into_inner()).entry(hash).or_insert_with(|| bytes.to_vec());
            }
        }
    }
    let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    println!(
        "prepare: game dump scan found {} of {} required shader containers in {:.1} s",
        found.len(),
        required.len(),
        started.elapsed().as_secs_f64()
    );
    Ok(found)
}
