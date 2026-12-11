//! Offline first-time preparation: a title pack's reconstructed pipeline
//! recipes are resolved against the user's own game files, their shaders are
//! translated into the runtime's normal shader cache, and the selected native
//! PSO descriptors are compiled into the normal blob cache.
//!
//! The pack owns every title-specific selector, descriptor, priority key and
//! recipe. This module only reads that data and drives the title-neutral
//! translator and D3D12 pipeline builder. It never executes the title.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::created::Listed;
use super::host::HostPipeline;
use super::make::Pending;
use super::Shader;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tier {
    Playable,
    Full,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Playable => "playable",
            Tier::Full => "full",
        }
    }

    pub fn parse(text: &str) -> Option<Tier> {
        match text.trim().to_ascii_lowercase().as_str() {
            "playable" => Some(Tier::Playable),
            "full" => Some(Tier::Full),
            _ => None,
        }
    }
}

/// One title pipeline from the pack's compact recipe metadata.
#[derive(Clone, Debug)]
pub struct RecipeRecord {
    /// Stage and the hash of the shader container it names.
    pub shaders: Vec<(String, String)>,
    /// A stream's subobjects, type and data; `None` for a compute creation.
    pub state: Option<Vec<(u32, Vec<u8>)>>,
}

#[derive(Clone, Debug)]
pub struct PrepareOptions {
    pub tier: Tier,
    pub driver_workers: usize,
    pub translation_workers: usize,
    pub checkpoint: PathBuf,
    pub pack_digest: String,
    pub executable_digest: String,
    pub settings_hash: String,
    pub priority_keys: HashSet<String>,
    pub quad_keys: HashSet<String>,
    pub records: Vec<RecipeRecord>,
    pub containers: HashMap<String, Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct PrepareReport {
    pub tier: String,
    pub planned_title_pipelines: u64,
    pub unique_native_descriptors: u64,
    pub aliases_saved: u64,
    pub root_sigs_interned: u64,
    pub d3d12_pso_calls: u64,
    pub cache_hits: u64,
    pub compiled: u64,
    pub failed: u64,
    /// Selected pipelines that also get a quad mask variant.
    pub quad_variants: u64,
    pub translated: u64,
    pub translation_cache_hits: u64,
    pub samplers_primed: u64,
    pub skipped_complete: u64,
    pub pause_requested: bool,
    pub cancel_requested: bool,
    pub complete: bool,
    pub translation_ms: u64,
    pub root_signature_ms: u64,
    pub driver_wait_ms: u64,
    pub driver_compile_ms: u64,
    pub blob_write_ms: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    Pause,
    Cancel,
}

#[derive(Default)]
struct Controller {
    active: bool,
    stop: Option<StopReason>,
    done: BTreeSet<String>,
    failed: BTreeSet<String>,
    checkpoint: Option<Checkpoint>,
    started: Option<Instant>,
    phase_start_done: u64,
    compiled: u64,
    cached: u64,
}

struct Checkpoint {
    path: PathBuf,
    header: String,
    writer: BufWriter<File>,
    dirty: usize,
}

static CONTROLLER: Mutex<Controller> = Mutex::new(Controller {
    active: false,
    stop: None,
    done: BTreeSet::new(),
    failed: BTreeSet::new(),
    checkpoint: None,
    started: None,
    phase_start_done: 0,
    compiled: 0,
    cached: 0,
});

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static STOP_REASON: AtomicUsize = AtomicUsize::new(0);
static FINISHED_AT_START: AtomicU64 = AtomicU64::new(0);

fn stop_reason() -> Option<StopReason> {
    if !STOP_REQUESTED.load(Ordering::Relaxed) {
        return None;
    }
    match STOP_REASON.load(Ordering::Relaxed) {
        2 => Some(StopReason::Cancel),
        _ => Some(StopReason::Pause),
    }
}

/// Clear a previous stop request at the start of a new preparation command.
pub fn reset_stop() {
    STOP_REQUESTED.store(false, Ordering::Relaxed);
    STOP_REASON.store(0, Ordering::Relaxed);
}

/// Ask a running preparation to stop admitting work. In-flight driver
/// compiles finish; completed blobs and checkpoint rows are flushed.
pub fn request_stop(reason: StopReason) {
    STOP_REASON.store(if reason == StopReason::Cancel { 2 } else { 1 }, Ordering::Relaxed);
    STOP_REQUESTED.store(true, Ordering::Relaxed);
    super::make::stop_workers();
    if let Ok(mut c) = CONTROLLER.lock() {
        c.stop = Some(reason);
    }
}

/// Whether this process is an offline preparation that has been asked to stop.
pub(crate) fn stopping() -> bool {
    STOP_REQUESTED.load(Ordering::Relaxed)
}

/// Public check for the front end's scan phase.
pub fn stop_requested() -> bool {
    stopping()
}

/// `pause`, `cancel`, or `None`, for the front end's scan phase.
pub fn requested_stop_reason() -> Option<&'static str> {
    match stop_reason() {
        Some(StopReason::Pause) => Some("pause"),
        Some(StopReason::Cancel) => Some("cancel"),
        None => None,
    }
}

fn runtime_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The current title pack's BLAKE3 over its small metadata and recipe files.
/// It is the identity mixed into preparation checkpoints; raw shader sources
/// are deliberately not needed at runtime.
pub fn current_pack_digest() -> Option<String> {
    let raw = std::env::var_os("LARP_TITLE_PACK")?;
    let dir = PathBuf::from(raw);
    let dir = if dir.is_dir() { dir } else { dir.parent()?.to_path_buf() };
    let mut files = Vec::new();
    collect_pack_files(&dir, &dir, &mut files);
    files.sort();
    let mut h = blake3::Hasher::new();
    for (name, path) in files {
        if let Ok(bytes) = std::fs::read(&path) {
            h.update(name.as_bytes());
            h.update(&(bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        }
    }
    Some(h.finalize().to_hex()[..32].to_owned())
}

fn collect_pack_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else { continue };
        let is_link = metadata.file_type().is_symlink();
        #[cfg(windows)]
        let is_link = {
            use std::os::windows::fs::MetadataExt;
            is_link || metadata.file_attributes() & 0x400 != 0
        };
        if is_link {
            continue;
        }
        if metadata.is_dir() {
            collect_pack_files(base, &path, out);
        } else if metadata.is_file() {
            if let Ok(relative) = path.strip_prefix(base) {
                out.push((relative.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
}

/// Whether an environment variable affects offline shader translation or
/// native pipeline blob compilation. Runtime-only switches (mods, upscalers,
/// frame generation, diagnostics/CSV capture, display, audio, menu) must NOT
/// invalidate a completed preparation checkpoint when clicking Play.
fn affects_pipeline_blobs(key_upper: &str) -> bool {
    larp_shader::SWITCHES.contains(&key_upper)
        || matches!(
            key_upper,
            "LARP_HOST_WAVE"
                | "LARP_F16_NATIVE"
                | "LARP_F16_SM62"
                | "LARP_RT_FAST_TRACE"
                | "LARP_SHADER_REPLACE"
                | "LARP_VIEW_SHAPES"
                | "LARP_VIEW_STRIPES"
                | "LARP_VIEW_PADDING"
                | "LARP_FAST_HEAP_TABLES"
        )
}

/// The switches a preparation and a run must agree on for a checkpoint to
/// describe the blobs a run will ask for.
pub fn current_settings_hash() -> String {
    let mut vars: Vec<(String, String)> = std::env::vars()
        .filter_map(|(key, value)| {
            let upper = key.to_ascii_uppercase();
            affects_pipeline_blobs(&upper).then_some((upper, value))
        })
        .collect();
    vars.sort();
    let mut h = blake3::Hasher::new();
    h.update(runtime_version().as_bytes());
    for (key, value) in vars {
        h.update(key.as_bytes());
        h.update(b"=");
        h.update(value.as_bytes());
        h.update(&[0]);
    }
    h.finalize().to_hex()[..32].to_owned()
}

fn adapter_identity() -> String {
    crate::host::adapter_identity().unwrap_or_else(|| "unknown-adapter".to_owned())
}

/// Which pipelines a preparation makes quad mask variants of. A checkpoint
/// written under another rule (none before the field existed) does not
/// describe the blobs a run asks for, so it counts as not complete. Raise it
/// when the rule ([`quad_variant_keys`]) changes.
const QUAD_VARIANT_RULE: u32 = 2;

/// How a preparation names the blobs it saves. Raised from 1 (names without
/// the static samplers' places, which no run asks for): a checkpoint written
/// before does not describe the blobs a run asks for.
const NAMING_RULE: u32 = 2;

fn stamp(tier: Tier, pack: &str, exe: &str, settings: &str) -> String {
    format!(
        "runtime_version={}\npack_digest={pack}\nexecutable_digest={exe}\nadapter={}\nsettings_hash={settings}\nquad_variants={QUAD_VARIANT_RULE}\nnames={NAMING_RULE}\ntier={}",
        runtime_version(),
        adapter_identity(),
        tier.as_str()
    )
}

fn default_checkpoint() -> PathBuf {
    super::blobs::dir()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("prepare-checkpoint.txt")
}

fn read_checkpoint(path: &Path) -> (String, BTreeSet<String>, bool) {
    let Ok(file) = File::open(path) else {
        return (String::new(), BTreeSet::new(), false);
    };
    let mut lines = BufReader::new(file).lines();
    let mut header = String::new();
    let mut complete = false;
    for line in lines.by_ref().map_while(Result::ok) {
        if line == "--" {
            break;
        }
        if line == "complete=true" {
            complete = true;
        } else if line != "complete=false" {
            if !header.is_empty() {
                header.push('\n');
            }
            header.push_str(&line);
        }
    }
    let mut done = BTreeSet::new();
    for line in lines.map_while(Result::ok) {
        let key = line.trim();
        if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            done.insert(key.to_ascii_lowercase());
        }
    }
    (header, done, complete)
}

fn open_checkpoint(path: &Path, header: &str, done: &BTreeSet<String>) -> Result<Checkpoint, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| format!("opening checkpoint {}: {e}", path.display()))?;
    writeln!(file, "{header}").map_err(|e| format!("writing {}: {e}", path.display()))?;
    writeln!(file, "complete=false\n--").map_err(|e| format!("writing {}: {e}", path.display()))?;
    for key in done {
        writeln!(file, "{key}").map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    file.sync_data().map_err(|e| format!("syncing {}: {e}", path.display()))?;
    let writer = BufWriter::new(file);
    Ok(Checkpoint {
        path: path.to_path_buf(),
        header: header.to_owned(),
        writer,
        dirty: 0,
    })
}

fn checkpoint_note_key(key: &str, cached: bool) {
    let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
    if !c.active || !c.done.insert(key.to_owned()) {
        return;
    }
    if cached {
        c.cached += 1;
    } else {
        c.compiled += 1;
    }
    if let Some(cp) = c.checkpoint.as_mut() {
        let _ = writeln!(cp.writer, "{key}");
        cp.dirty += 1;
        if cp.dirty >= 64 {
            let _ = cp.writer.flush();
            let _ = cp.writer.get_ref().sync_data();
            cp.dirty = 0;
        }
    }
    let done = c.done.len();
    drop(c);
    if done % 512 == 0 {
        super::blobs::flush_index();
    }
}

/// A title pipeline alias whose durable blob was already present.
pub(crate) fn note_key_cached(key: &str) {
    checkpoint_note_key(key, true);
}

/// A title pipeline alias whose native descriptor was just compiled.
pub(crate) fn note_key_completed(key: &str) {
    checkpoint_note_key(key, false);
}

/// A selected title pipeline whose host PSO could not be made.
pub(crate) fn note_pipeline_failed(key: &str) {
    let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
    if c.active {
        c.failed.insert(key.to_owned());
    }
}

fn flush_checkpoint() {
    let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cp) = c.checkpoint.as_mut() {
        let _ = cp.writer.flush();
        let _ = cp.writer.get_ref().sync_data();
        cp.dirty = 0;
    }
}

fn finish_checkpoint(complete: bool, total: u64) -> Result<(), String> {
    let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut cp) = c.checkpoint.take() else {
        return Ok(());
    };
    let _ = cp.writer.flush();
    let _ = cp.writer.get_ref().sync_data();
    let tmp = cp.path.with_extension("tmp");
    let mut file = File::create(&tmp).map_err(|e| format!("creating {}: {e}", tmp.display()))?;
    writeln!(file, "{}", cp.header).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    writeln!(file, "complete={complete}").map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    writeln!(file, "planned={total}").map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    writeln!(file, "--").map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    for key in &c.done {
        writeln!(file, "{key}").map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    }
    file.sync_data().map_err(|e| format!("syncing {}: {e}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, &cp.path).map_err(|e| format!("publishing {}: {e}", cp.path.display()))?;
    Ok(())
}

/// Whether a completed, compatible preparation checkpoint exists. Used by
/// Play's `--warm` path so it can skip the whole pre-launch pass.
pub fn checkpoint_complete(tier: Tier) -> bool {
    checkpoint_mismatch(tier).is_none()
}

/// Why no completed, compatible preparation checkpoint exists for `tier`
/// (`None`: one does). One line naming what differs, for the launcher's
/// job log.
pub fn checkpoint_mismatch(tier: Tier) -> Option<String> {
    if crate::host::adapter_identity().is_none() {
        let _ = crate::host::ensure();
    }
    let path = default_checkpoint();
    let (header, done, complete) = read_checkpoint(&path);
    let pack = current_pack_digest().unwrap_or_default();
    let exe = std::env::var("LARP_TITLE_EXE_DIGEST").unwrap_or_default();
    let settings = current_settings_hash();
    let wanted = stamp(tier, &pack, &exe, &settings);
    let full = stamp(Tier::Full, &pack, &exe, &settings);
    let why = mismatch_reason(&header, complete, done.len(), &wanted, (tier == Tier::Playable).then_some(full.as_str()));
    if let Some(why) = &why {
        tracing::info!(
            expected = %wanted.replace('\n', " "),
            found = %header.replace('\n', " "),
            "prepare checkpoint did not match current run"
        );
        tracing::debug!(%why, path = %path.display(), "prepare checkpoint mismatch");
    }
    why
}

/// The reason `header` (with `complete` and its `done` count) is not the
/// checkpoint of `wanted` (or of `also`, a tier that covers it), or `None`.
fn mismatch_reason(header: &str, complete: bool, done: usize, wanted: &str, also: Option<&str>) -> Option<String> {
    if header.is_empty() {
        return Some("checkpoint: none found".to_owned());
    }
    if !complete {
        return Some(format!("checkpoint: not complete ({done} pipelines done)"));
    }
    if done == 0 {
        return Some("checkpoint: complete but lists no pipelines".to_owned());
    }
    if header == wanted || also == Some(header) {
        return None;
    }
    let fields = |text: &str| -> Vec<(String, String)> {
        text.lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
            .collect()
    };
    let found = fields(header);
    let expected = fields(wanted);
    let mut differing = Vec::new();
    for (key, want) in &expected {
        match found.iter().find(|(k, _)| k == key) {
            Some((_, have)) if have == want => {}
            Some((_, have)) => differing.push(format!("{key} (checkpoint {have}, run {want})")),
            None => differing.push(format!("{key} (missing in checkpoint)")),
        }
    }
    if differing.is_empty() {
        differing.push("header differs".to_owned());
    }
    Some(format!("checkpoint: differs in {}", differing.join(", ")))
}

/// The first 32 hex digits of a file's BLAKE3, the preparation identity of
/// the title executable.
pub fn executable_digest(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("reading {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex()[..32].to_owned())
}

fn emit(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

fn emit_progress(c: &mut Controller, phase: &str, done: u64, total: u64, extra: &str) {
    let elapsed = c.started.map_or(0.0, |s| s.elapsed().as_secs_f64());
    let (speed, eta) = phase_rate(done, c.phase_start_done, total, elapsed);
    emit(&format!(
        "{{\"event\":\"prepare\",\"phase\":\"{phase}\",\"done\":{done},\"total\":{total},\"compiled\":{},\"cached\":{},\"aliased\":0,\"failed\":{},\"speed_per_sec\":{speed:.3},\"eta_secs\":{eta}{extra}}}",
        c.compiled, c.cached, c.failed.len()
    ));
}

fn phase_rate(done: u64, baseline: u64, total: u64, elapsed: f64) -> (f64, u64) {
    let speed = if elapsed > 0.0 { done.saturating_sub(baseline) as f64 / elapsed } else { 0.0 };
    let eta = if speed > 0.0 && total > done {
        ((total - done) as f64 / speed).ceil() as u64
    } else {
        0
    };
    (speed, eta)
}

fn emit_translate_progress(done: u64, total: u64, started: Instant) {
    let (speed, eta) = phase_rate(done, 0, total, started.elapsed().as_secs_f64());
    emit(&format!(
        "{{\"event\":\"prepare\",\"phase\":\"translate\",\"done\":{done},\"total\":{total},\"compiled\":0,\"cached\":0,\"aliased\":0,\"failed\":0,\"speed_per_sec\":{speed:.3},\"eta_secs\":{eta}}}"
    ));
}

fn select_records(options: &PrepareOptions) -> Result<Vec<Listed>, String> {
    let mut selected = Vec::new();
    for record in &options.records {
        let listed = listed_of(record)?;
        if options.tier == Tier::Playable {
            let compute = matches!(listed.shaders.as_slice(), [(stage, _)] if *stage == "compute");
            let key = listed.key();
            let priority = options.priority_keys.contains(&key);
            let quad = options.quad_keys.contains(&key);
            if !(compute || priority || quad) {
                continue;
            }
        }
        selected.push(listed);
    }
    if selected.is_empty() {
        return Err(format!(
            "the title pack planned no pipelines for tier {}; the pack or game dump does not match",
            options.tier.as_str()
        ));
    }
    Ok(selected)
}

/// The recipe as a listed creation, as [`select_records`] builds it.
fn listed_of(record: &RecipeRecord) -> Result<Listed, String> {
    let shaders: Vec<(&'static str, String)> = record
        .shaders
        .iter()
        .map(|(stage, hash)| {
            let stage = match stage.as_str() {
                "vertex" => "vertex",
                "pixel" => "pixel",
                "compute" => "compute",
                "mesh" => "mesh",
                other => return Err(format!("recipe has unsupported stage '{other}'")),
            };
            Ok((stage, hash.clone()))
        })
        .collect::<Result<_, String>>()?;
    Ok(Listed::from_parts(shaders, record.state.clone()))
}

/// The keys of the `selected` recipes that get a quad mask variant: those
/// drawing to a target set some recipe with a key in `quad_keys` draws to
/// (`super::make::quad_target_sets`, the rule the run applies to its listed
/// pipelines). The sets come from every recipe, so a playable selection gets
/// variants only for the recipes it already holds.
fn quad_variant_keys(
    options: &PrepareOptions,
    selected: &[Listed],
    quad_keys: &HashSet<String>,
) -> Result<HashSet<String>, String> {
    let sets_of = |listed: &Listed| (listed.key(), listed.graphics().map(|g| g.target_set()));
    let all = options.records.iter().map(listed_of).collect::<Result<Vec<_>, _>>()?;
    let sets = super::make::quad_target_sets(all.iter().map(sets_of), quad_keys);
    Ok(variant_keys(selected.iter().map(sets_of), &sets))
}

/// The keys among `selected` (key and target set) drawing to one of `sets`.
fn variant_keys(selected: impl IntoIterator<Item = (String, Option<String>)>, sets: &HashSet<String>) -> HashSet<String> {
    selected
        .into_iter()
        .filter(|(_, set)| super::make::draws_to_quad_set(set.as_deref(), sets))
        .map(|(key, _)| key)
        .collect()
}

fn shaders_for(record: &Listed, containers: &HashMap<String, Vec<u8>>) -> Result<Vec<Arc<Shader>>, String> {
    record
        .shaders
        .iter()
        .map(|(stage, hash)| {
            containers
                .get(hash)
                .map(|container| super::shader(stage, container))
                .ok_or_else(|| format!("shader {stage} {hash} was not found in the game dump"))
        })
        .collect()
}

fn translate_containers(
    containers: &HashMap<String, Vec<u8>>,
    workers: usize,
    started: Instant,
    total: u64,
) -> (u64, u64, Vec<[u32; 10]>) {
    let mut entries: Vec<(&String, &Vec<u8>)> = containers.iter().collect();
    entries.sort_by_key(|(hash, _)| hash.as_str());
    let next = AtomicUsize::new(0);
    let done = AtomicU64::new(0);
    let found = Mutex::new(Vec::<([u32; 10], String, usize)>::new());
    let hits_before = super::super::shader_cache::counts();
    emit_translate_progress(0, total, started);
    std::thread::scope(|scope| {
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let done_ref = &done;
        scope.spawn(move || loop {
            match stop_rx.recv_timeout(Duration::from_millis(250)) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    emit_translate_progress(done_ref.load(Ordering::Relaxed), total, started);
                }
                _ => break,
            }
        });
        let mut threads = Vec::new();
        for _ in 0..workers.max(1) {
            threads.push(scope.spawn(|| {
                while !stopping() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((hash, bytes)) = entries.get(i) else { break };
                    if let Ok(shader) = super::super::shader_cache::host_shader(bytes) {
                        let mut local = Vec::with_capacity(shader.static_samplers.len());
                        for (index, sampler) in shader.static_samplers.iter().enumerate() {
                            local.push((super::samplers::words_of(sampler), (*hash).clone(), index));
                        }
                        found.lock().unwrap_or_else(|e| e.into_inner()).extend(local);
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        for thread in threads {
            thread.join().expect("translation worker panicked");
        }
        let _ = stop_tx.send(());
    });
    emit_translate_progress(done.load(Ordering::Relaxed), total, started);
    let hits_after = super::super::shader_cache::counts();
    let translated = hits_after.1.saturating_sub(hits_before.1);
    let hits = hits_after.0.saturating_sub(hits_before.0);
    let mut found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    found.sort_by(|a, b| (&a.1, a.2).cmp(&(&b.1, b.2)));
    let mut table = Vec::new();
    for (words, _, _) in found {
        if !table.contains(&words) {
            table.push(words);
        }
    }
    (translated, hits, table)
}

/// Prepare the selected tier. `options.containers` are the shader containers
/// already found in the user's game dump by the caller; no title process has
/// run.
pub fn run(options: PrepareOptions) -> Result<PrepareReport, String> {
    let began = Instant::now();
    let mut report = PrepareReport {
        tier: options.tier.as_str().to_owned(),
        ..PrepareReport::default()
    };
    if options.records.is_empty() {
        return Err("the title pack has no pipeline recipes".into());
    }
    // The sampler table is derived from this machine's shader translations
    // before the first PSO is made. Defer the pack fallback (if any) until
    // the derived table has been written.
    // SAFETY: no pipeline worker exists yet.
    unsafe { std::env::set_var("LARP_DEFER_SAMPLER_PRIME", "1") };
    if !crate::host::ensure() {
        return Err("no D3D12 device is available for preparation".into());
    }
    let selected = select_records(&options)?;
    report.planned_title_pipelines = selected.len() as u64;
    // The manifest's quad keys and the ones this machine's runs noted.
    let mut quad_keys = options.quad_keys.clone();
    quad_keys.extend(super::created::quads());
    let variant_keys = quad_variant_keys(&options, &selected, &quad_keys)?;
    let checkpoint_path = if options.checkpoint.as_os_str().is_empty() {
        default_checkpoint()
    } else {
        options.checkpoint.clone()
    };
    let header = stamp(
        options.tier,
        &options.pack_digest,
        &options.executable_digest,
        &options.settings_hash,
    );
    let (old_header, mut done, old_complete) = read_checkpoint(&checkpoint_path);
    let full_header = stamp(
        Tier::Full,
        &options.pack_digest,
        &options.executable_digest,
        &options.settings_hash,
    );
    let compatible = old_header == header
        || (options.tier == Tier::Playable && old_header == full_header);
    if !compatible {
        done.clear();
    }
    if old_complete && done.len() as u64 >= report.planned_title_pipelines {
        report.skipped_complete = report.planned_title_pipelines;
        report.complete = true;
        report.elapsed_ms = began.elapsed().as_millis() as u64;
        emit(&format!(
            "{{\"event\":\"prepare_result\",\"tier\":\"{}\",\"complete\":true,\"planned_title_pipelines\":{},\"skipped_complete\":{},\"elapsed_ms\":{}}}",
            report.tier, report.planned_title_pipelines, report.skipped_complete, report.elapsed_ms
        ));
        return Ok(report);
    }
    let checkpoint = open_checkpoint(&checkpoint_path, &header, &done)?;
    {
        let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        *c = Controller {
            active: true,
            stop: None,
            done: std::mem::take(&mut done),
            failed: BTreeSet::new(),
            checkpoint: Some(checkpoint),
            started: Some(began),
            phase_start_done: 0,
            compiled: 0,
            cached: 0,
        };
    }
    FINISHED_AT_START.store(super::make::finished_count(), Ordering::Relaxed);
    // Translate every container the selected tier references once, into the
    // same cache a run uses. The PSO pass below reads those translations
    // straight back: there is no second translation pass.
    let needed: HashSet<&str> = selected
        .iter()
        .flat_map(|record| record.shaders.iter().map(|(_, hash)| hash.as_str()))
        .collect();
    let selected_containers: HashMap<String, Vec<u8>> = options
        .containers
        .iter()
        .filter(|(hash, _)| needed.contains(hash.as_str()))
        .map(|(hash, bytes)| (hash.clone(), bytes.clone()))
        .collect();
    let unique_containers = selected_containers.len() as u64;
    let translation_started = Instant::now();
    {
        let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        c.started = Some(translation_started);
        c.phase_start_done = 0;
    }
    let (translated, translation_hits, sampler_table) = translate_containers(
        &selected_containers,
        options.translation_workers.max(1),
        translation_started,
        unique_containers,
    );
    report.translation_ms = translation_started.elapsed().as_millis() as u64;
    report.translated = translated;
    report.translation_cache_hits = translation_hits;
    report.samplers_primed = sampler_table.len() as u64;
    if !stopping() {
        super::samplers::write_derived_table(&sampler_table)?;
        if let Some(host) = crate::host::host() {
            super::samplers::prime_table(&host.device, crate::host::adapter_vendor(), &sampler_table);
        }
        emit(&format!(
            "{{\"event\":\"prepare\",\"phase\":\"samplers\",\"done\":0,\"total\":0,\"compiled\":0,\"cached\":0,\"aliased\":0,\"failed\":0,\"samplers\":{},\"eta_secs\":0}}",
            sampler_table.len()
        ));
    }
    if stopping() {
        let reason = stop_reason();
        report.pause_requested = reason == Some(StopReason::Pause);
        report.cancel_requested = reason == Some(StopReason::Cancel);
        report.elapsed_ms = began.elapsed().as_millis() as u64;
        flush_checkpoint();
        let _ = finish_checkpoint(false, report.planned_title_pipelines);
        emit(&format!(
            "{{\"event\":\"prepare_result\",\"tier\":\"{}\",\"complete\":false,\"paused\":{},\"cancelled\":{},\"planned_title_pipelines\":{},\"elapsed_ms\":{}}}",
            report.tier,
            report.pause_requested,
            report.cancel_requested,
            report.planned_title_pipelines,
            report.elapsed_ms
        ));
        return Ok(report);
    }
    // Count the native descriptors after translation so alias suppression is
    // exact, and skip title aliases whose blob is already durable.
    let mut native_names = HashSet::new();
    let mut queued = Vec::new();
    let mut already = 0u64;
    let mut with_samplers = 0u64;
    let mut named_with_places = 0u64;
    let mut quad_blobs: HashMap<String, String> = HashMap::new();
    for listed in &selected {
        let key = listed.key();
        let shaders = match shaders_for(listed, &options.containers) {
            Ok(s) => s,
            Err(e) => {
                CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).failed.insert(e);
                continue;
            }
        };
        let graphics = listed.graphics();
        for shader in &shaders {
            let _ = shader.translated();
        }
        let quad = variant_keys.contains(&key);
        let base_name = HostPipeline::blob_name_if_translated(&shaders, graphics.as_deref(), false);
        if let Some(name) = &base_name {
            native_names.insert(name.clone());
        }
        let (has_samplers, has_places) = sampler_places_of(&shaders);
        if has_samplers {
            with_samplers += 1;
            if base_name.is_some() && has_places {
                named_with_places += 1;
            }
        }
        let mut quad_name = None;
        if quad {
            if let Some(pixel) = shaders.iter().find(|s| s.stage == "pixel") {
                let _ = pixel.quad_translated();
            }
            quad_name = HostPipeline::blob_name_if_translated(&shaders, graphics.as_deref(), true);
            if let Some(name) = &quad_name {
                native_names.insert(name.clone());
                report.quad_variants += 1;
                quad_blobs.insert(key.clone(), name.clone());
            }
        }
        // A key is done only when the blob under the name computed now is on
        // disk, and its variant's too. An index entry or a checkpoint row
        // from an earlier naming does not say that.
        let there = base_name.as_ref().is_some_and(|name| super::blobs::has_blob_name(name))
            && quad_name.as_ref().map_or(true, |name| super::blobs::has_blob_name(name));
        if there {
            already += 1;
            note_key_cached(&key);
            continue;
        }
        queued.push((key, shaders, graphics, quad));
    }
    if with_samplers > 0 {
        let line = format!(
            "prepare: {with_samplers} keys have static samplers, {named_with_places} of their names include sampler places"
        );
        if named_with_places == with_samplers || !sampler_places_expected() {
            tracing::info!("{line}");
        } else {
            tracing::warn!("{line}; a run on this adapter names them with places");
        }
    }
    report.unique_native_descriptors = native_names.len() as u64;
    report.aliases_saved = report
        .planned_title_pipelines
        .saturating_sub(report.unique_native_descriptors);
    report.cache_hits = super::blobs::cache_hits();
    let cached_baseline = {
        let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        c.started = Some(Instant::now());
        c.phase_start_done = already;
        let cached = c.cached;
        emit_progress(&mut c, "compile", already, report.planned_title_pipelines, "");
        cached
    };
    // SAFETY: no pipeline worker has started yet in this process. The tier
    // selection above is authoritative: `used`/`used_only` must not defer a
    // full-tier record or a playable record the launcher's environment names.
    unsafe {
        std::env::set_var("LARP_WARM", "0");
        std::env::set_var(
            "LARP_PIPELINE_WORKERS",
            options.driver_workers.clamp(1, 64).to_string(),
        );
        std::env::set_var(
            "LARP_DRIVER_WORKERS",
            options.driver_workers.clamp(1, 64).to_string(),
        );
    }
    let (stop_report, report_stop) = std::sync::mpsc::channel::<()>();
    let total = report.planned_title_pipelines;
    let reporter = std::thread::spawn(move || loop {
        match report_stop.recv_timeout(Duration::from_millis(250)) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
                let done = (already + c.compiled + c.cached.saturating_sub(cached_baseline)).min(total);
                emit_progress(&mut c, "compile", done, total, "");
            }
            _ => break,
        }
    });
    // The blob names by key for the reconciliation sweep after the wait:
    // the admission loop consumes `queued`.
    let sweep: Vec<(String, Option<String>, Option<String>)> = queued
        .iter()
        .map(|(key, shaders, graphics, quad)| {
            let base = HostPipeline::blob_name_if_translated(shaders, graphics.as_deref(), false);
            let quad_name = if *quad {
                HostPipeline::blob_name_if_translated(shaders, graphics.as_deref(), true)
            } else {
                None
            };
            (key.clone(), base, quad_name)
        })
        .collect();
    for (key, shaders, graphics, quad) in queued {
        if stopping() {
            break;
        }
        let p = super::make::shared(Pending::new(shaders, graphics));
        super::make::queue(&p);
        if quad {
            super::make::queue(&super::make::shared(Pending::quad_of(&p)));
        }
        let _ = key;
    }
    // Wait for admitted work. On a cooperative stop, let in-flight driver
    // calls return and the writer flush; do not admit anything else.
    let mut last_made = super::make::finished_count();
    let mut still = Instant::now();
    loop {
        let made = super::make::finished_count();
        if made != last_made {
            last_made = made;
            still = Instant::now();
        }
        let c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = super::make::waiting();
        let busy = super::make::busy();
        let stop = c.stop.is_some();
        drop(c);
        if stop && busy == 0 {
            break;
        }
        if !stop && waiting == 0 && still.elapsed() >= Duration::from_millis(250) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = stop_report.send(());
    let _ = reporter.join();
    {
        let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        let done = (already + c.compiled + c.cached.saturating_sub(cached_baseline)).min(total);
        emit_progress(&mut c, "compile", done, total, "");
    }
    // Reconcile before judging completion: a `Pending` shared by aliased
    // recipes notes one key when it finishes, so the other keys the same
    // blob covers stay invisible to the counters even though their blob is
    // durable. Sweep the admitted keys: a durable blob (the base's, and the
    // quad variant's where the key has one) means the key is done, however
    // its compile was signalled. `note_key_cached` writes a key once.
    for (key, base, quad_blob) in &sweep {
        let durable = base.as_ref().is_some_and(|name| super::blobs::has_blob_name(name))
            && quad_blob.as_ref().map_or(true, |name| super::blobs::has_blob_name(name));
        if durable {
            note_key_cached(key);
        }
    }
    flush_checkpoint();
    super::blobs::say_at_end();
    report.pause_requested = stop_reason() == Some(StopReason::Pause);
    report.cancel_requested = stop_reason() == Some(StopReason::Cancel);
    report.compiled = {
        let c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        c.compiled
    };
    report.cache_hits = super::blobs::cache_hits();
    report.failed = CONTROLLER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .failed
        .len() as u64;
    report.d3d12_pso_calls = super::blobs::pso_calls();
    report.root_sigs_interned = crate::pipeline::host::root_signatures_interned();
    report.root_signature_ms = crate::pipeline::host::root_signature_ms();
    let driver = super::blobs::driver_timings();
    report.driver_wait_ms = driver.0;
    report.driver_compile_ms = driver.1;
    report.blob_write_ms = super::blobs::write_ms();
    // Completion is coverage, not counters: every selected key with a row
    // in the checkpoint (durable blob, however it was noted — compiled,
    // cache-hit, aliased onto a shared pending, or reconciled above).
    let covered = {
        let c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        selected
            .iter()
            .filter(|listed| {
                let key = listed.key();
                c.done.contains(&key)
                    && quad_blobs.get(&key).map_or(true, |name| super::blobs::has_blob_name(name))
            })
            .count() as u64
    };
    report.complete = !report.pause_requested
        && !report.cancel_requested
        && report.failed == 0
        && covered >= report.planned_title_pipelines;
    let done_count = {
        let c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        c.done.len() as u64
    };
    if report.complete {
        finish_checkpoint(true, report.planned_title_pipelines)?;
    } else {
        finish_checkpoint(false, report.planned_title_pipelines)?;
    }
    {
        let mut c = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
        c.active = false;
    }
    report.elapsed_ms = began.elapsed().as_millis() as u64;
    emit(&format!(
        "{{\"event\":\"prepare_result\",\"tier\":\"{}\",\"complete\":{},\"paused\":{},\"cancelled\":{},\"planned_title_pipelines\":{},\"unique_native_descriptors\":{},\"aliases_saved\":{},\"root_sigs_interned\":{},\"d3d12_pso_calls\":{},\"cache_hits\":{},\"compiled\":{},\"failed\":{},\"quad_variants\":{},\"translated\":{},\"translation_cache_hits\":{},\"samplers\":{},\"skipped_complete\":{},\"done\":{},\"elapsed_ms\":{},\"translation_ms\":{},\"root_signature_ms\":{},\"driver_wait_ms\":{},\"driver_compile_ms\":{},\"blob_write_ms\":{}}}",
        report.tier,
        report.complete,
        report.pause_requested,
        report.cancel_requested,
        report.planned_title_pipelines,
        report.unique_native_descriptors,
        report.aliases_saved,
        report.root_sigs_interned,
        report.d3d12_pso_calls,
        report.cache_hits,
        report.compiled,
        report.failed,
        report.quad_variants,
        report.translated,
        report.translation_cache_hits,
        report.samplers_primed,
        report.skipped_complete,
        done_count,
        report.elapsed_ms,
        report.translation_ms,
        report.root_signature_ms,
        report.driver_wait_ms,
        report.driver_compile_ms,
        report.blob_write_ms
    ));
    Ok(report)
}

/// Whether any stage of a pipeline has static samplers, and whether the
/// places of all of them are known and non-empty (what a run on NVIDIA
/// puts in the pipeline's name).
fn sampler_places_of(shaders: &[Arc<Shader>]) -> (bool, bool) {
    let mut has = false;
    let mut places = true;
    for shader in shaders {
        let Some(t) = shader.translated.get().and_then(|t| t.as_ref()) else { continue };
        let samplers = &t.host.static_samplers;
        if samplers.is_empty() {
            continue;
        }
        has = true;
        places &= super::samplers::places(samplers).is_some_and(|p| !p.is_empty());
    }
    (has, places)
}

/// Whether this adapter names static samplers with places (NVIDIA, not Wine).
fn sampler_places_expected() -> bool {
    !crate::host::on_wine() && crate::host::adapter_vendor() == Some(0x10de)
}

/// Read the default checkpoint's header only, for diagnostics.
pub fn checkpoint_summary() -> Option<String> {
    let (header, done, complete) = read_checkpoint(&default_checkpoint());
    if header.is_empty() {
        None
    } else {
        Some(format!("{header}\ncomplete={complete}\ndone={}", done.len()))
    }
}

#[cfg(test)]
mod mismatch_tests {
    use super::mismatch_reason;

    const WANTED: &str = "runtime_version=0.2.0\npack_digest=aa\nexecutable_digest=bb\nadapter=gpu\nsettings_hash=cc\ntier=playable";

    #[test]
    fn matching_header_is_fine() {
        assert_eq!(mismatch_reason(WANTED, true, 3, WANTED, None), None);
        let full = WANTED.replace("tier=playable", "tier=full");
        assert_eq!(mismatch_reason(&full, true, 3, WANTED, Some(&full)), None);
        assert!(mismatch_reason(&full, true, 3, WANTED, None).is_some());
    }

    #[test]
    fn names_the_differing_fields() {
        let old = WANTED.replace("0.2.0", "0.1.0").replace("executable_digest=bb", "executable_digest=zz");
        let why = mismatch_reason(&old, true, 3, WANTED, None).unwrap();
        assert!(why.contains("runtime_version (checkpoint 0.1.0, run 0.2.0)"), "{why}");
        assert!(why.contains("executable_digest (checkpoint zz, run bb)"), "{why}");
        assert!(!why.contains("adapter"), "{why}");
    }

    #[test]
    fn checkpoint_from_before_the_quad_rule_is_not_complete() {
        use super::{stamp, Tier};
        let wanted = stamp(Tier::Full, "aa", "bb", "cc");
        assert!(wanted.contains("quad_variants="), "{wanted}");
        // What an earlier preparation wrote: the same stamp without the field.
        let old: String = wanted.lines().filter(|l| !l.starts_with("quad_variants=")).collect::<Vec<_>>().join("\n");
        assert_eq!(mismatch_reason(&wanted, true, 3, &wanted, None), None);
        let why = mismatch_reason(&old, true, 3, &wanted, None).unwrap();
        assert!(why.contains("quad_variants (missing in checkpoint)"), "{why}");
        // A playable run does not take the old full stamp either.
        let playable = stamp(Tier::Playable, "aa", "bb", "cc");
        assert!(mismatch_reason(&old, true, 3, &playable, Some(&wanted)).is_some());
    }

    #[test]
    fn checkpoint_from_before_the_naming_rule_is_not_complete() {
        use super::{stamp, Tier};
        let wanted = stamp(Tier::Full, "aa", "bb", "cc");
        assert!(wanted.contains("\nnames=2\n"), "{wanted}");
        let old: String = wanted.lines().filter(|l| !l.starts_with("names=")).collect::<Vec<_>>().join("\n");
        let why = mismatch_reason(&old, true, 3, &wanted, None).unwrap();
        assert!(why.contains("names (missing in checkpoint)"), "{why}");
        let v1 = old.replace("tier=full", "names=1\ntier=full");
        let why = mismatch_reason(&v1, true, 3, &wanted, None).unwrap();
        assert!(why.contains("names (checkpoint 1, run 2)"), "{why}");
    }

    #[test]
    fn missing_incomplete_and_empty() {
        assert!(mismatch_reason("", false, 0, WANTED, None).unwrap().contains("none found"));
        assert!(mismatch_reason(WANTED, false, 5, WANTED, None).unwrap().contains("not complete (5"));
        assert!(mismatch_reason(WANTED, true, 0, WANTED, None).unwrap().contains("no pipelines"));
    }
}

#[cfg(test)]
mod quad_variant_tests {
    use super::variant_keys;
    use crate::pipeline::make::quad_target_sets;
    use std::collections::HashSet;

    fn rows(items: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        items.iter().map(|(k, s)| (k.to_string(), s.map(str::to_owned))).collect()
    }

    fn recipes() -> Vec<(String, Option<String>)> {
        rows(&[
            ("a", Some("gbuffer")),
            ("b", Some("gbuffer")),
            ("c", Some("gbuffer")),
            ("d", Some("shadow")),
            ("e", None),
        ])
    }

    #[test]
    fn recipes_drawing_to_a_quad_target_set_get_a_variant() {
        let quads: HashSet<String> = ["a".to_owned()].into();
        let sets = quad_target_sets(recipes(), &quads);
        assert_eq!(sets, ["gbuffer".to_owned()].into());
        let keys = variant_keys(recipes(), &sets);
        let mut keys: Vec<_> = keys.into_iter().collect();
        keys.sort();
        // `d` draws elsewhere and `e` is a compute pipeline.
        assert_eq!(keys, ["a", "b", "c"]);
    }

    #[test]
    fn no_quad_keys_no_variants() {
        let sets = quad_target_sets(recipes(), &HashSet::new());
        assert!(variant_keys(recipes(), &sets).is_empty());
    }

    #[test]
    fn a_smaller_selection_gets_variants_for_what_it_holds() {
        let quads: HashSet<String> = ["a".to_owned()].into();
        let sets = quad_target_sets(recipes(), &quads);
        let playable = rows(&[("a", Some("gbuffer")), ("d", Some("shadow"))]);
        assert_eq!(variant_keys(playable, &sets), ["a".to_owned()].into());
    }
}

#[cfg(test)]
mod progress_tests {
    use super::phase_rate;

    #[test]
    fn rate_excludes_checkpoint_baseline() {
        assert_eq!(phase_rate(90, 80, 100, 2.0), (5.0, 2));
        assert_eq!(phase_rate(80, 80, 100, 2.0), (0.0, 0));
        assert_eq!(phase_rate(70, 80, 100, 2.0), (0.0, 0));
        assert_eq!(phase_rate(100, 80, 100, 0.0), (0.0, 0));
    }
}
