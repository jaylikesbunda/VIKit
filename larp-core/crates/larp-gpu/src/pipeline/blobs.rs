//! Compiled host pipelines kept on disk, one cached blob each.
//!
//! Each host pipeline's own cache, `GetCachedBlob`, is kept in a file of
//! its own, named by a hash of all that its host description holds
//! ([`name`]: kind, root signature, the translated shaders' code, which
//! changes when a translation does, and the graphics state), and handed
//! back at creation as `D3D12_CACHED_PIPELINE_STATE`. A pipeline is
//! written once, when it is made, and nothing written is written again.
//!
//! The host's pipeline library, which this replaced, is written whole at
//! every save: 5.35 GB with the pipelines of earlier translations in it,
//! over 79 s under Proton, and a run that ended before a save did lost all
//! it had compiled (two runs compiled the same 2,500 one after
//! the other).
//!
//! - An entry is `blobs/<first two hex digits>/<the rest>` beside the
//!   library's file: a header of ours (a tag, the blob's length and a hash
//!   of it), then the host's blob. A file that is short, of another tag or
//!   whose hash does not match is counted as damaged and taken as absent.
//! - Entries are written once, by one writer thread below normal priority
//!   fed by a channel, to a temporary name and renamed when complete: a
//!   file under an entry's name is always whole. The one lock shared with
//!   creation is the map of blobs still queued, held for a lookup, an
//!   insert or a removal and never over a disk call. What the queue holds
//!   when the process is killed is lost and compiled again by the next run.
//! - The host refuses a blob of another adapter, driver or vkd3d-proton
//!   build (`D3D12_ERROR_ADAPTER_NOT_FOUND`, `D3D12_ERROR_DRIVER_VERSION_MISMATCH`,
//!   also for a blob it finds damaged) or of another description
//!   (`E_INVALIDARG`): vkd3d-proton's `d3d12_cached_pipeline_state_validate`.
//!   The pipeline is then created without it, the code counted, and the
//!   entry replaced.
//!   Under vkd3d-proton each such host has a folder of its own
//!   ([`vkd3d_host`]), so only a blob it finds damaged is refused there.
//! - Under vkd3d-proton a pipeline made without a library has a
//!   `VkPipelineCache` of its own, and its blob holds that cache's data and
//!   the pipeline's SPIR-V, while vkd3d-proton keeps no cache of its own
//!   ([`prepare_host`]); with its own cache a blob holds no driver data.
//! - A blob made from a driver cache hit can be a stub: 46,652 of the 66,101
//!   a full `larp prepare` saved were under 8 KB (median 6.5 KB, a compiled
//!   pipeline's 50-280 KB), and creating from one succeeds while the driver
//!   compiles in full (a pipeline at 142 ms of driver time in the prepare,
//!   against 608 ms for a fresh compile; a menu warm-up at 2-3 pipelines a
//!   second). So a creation from a blob that takes as long as a compile
//!   ([`SLOW_LOAD_US`]) asks the new pipeline for its blob, and the entry is
//!   replaced if that differs ([`judge`]).
//! - The list of the title's creations (`created`) is appended to by the
//!   writer (at most every 20 s, from the sweep), and at the end.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

/// The cache's folder for pipelines: the entries in `blobs/` under it, the
/// lists of the title's creations (`super::created`) beside them.
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps compiled pipelines and the lists of the title's creations in
/// `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    let _ = DIR.set(dir);
    super::make::play::register();
}

/// The folder they are kept in, if any.
pub(crate) fn dir() -> Option<&'static PathBuf> {
    DIR.get()
}

/// The entries' folder: one of its own with the GPU capture library in
/// the process, which the host takes no other run's pipelines with
/// (`crate::pix`), and under vkd3d-proton one for each host the blobs are
/// made for ([`vkd3d_host`]).
fn entries() -> Option<PathBuf> {
    static ENTRIES: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get()?;
    Some(
        ENTRIES
            .get_or_init(|| {
                if crate::pix::capturing() {
                    dir.join("blobs-pix")
                } else if let Some(host) = vkd3d_host() {
                    dir.join(format!("blobs-{host}"))
                } else {
                    dir.join("blobs")
                }
            })
            .clone(),
    )
}

/// Under vkd3d-proton, what it takes a cached blob by, as 16 hex digits:
/// a hash of the blob header's version, vendor and device, its build, its
/// shader interface key and the driver's cache UUID
/// (`struct vkd3d_pipeline_blob`, `d3d12_cached_pipeline_state_validate`:
/// a blob that differs in one of them is refused), read from the blob of
/// a pipeline of our own (`crate::indirect::own_pipeline`). `None` on
/// Windows, where a blob's layout is the driver's own, and if that
/// pipeline or its blob is not to be had.
///
/// The entries of each such host are in a folder of their own, so a run
/// of one neither is refused the other's nor writes its own over them:
/// the interface key differs by `VKD3D_CONFIG` (`fault`,
/// `descriptor_qa_checks`) and by the extensions left to vkd3d-proton
/// (`VKD3D_DISABLE_EXTENSIONS`), the UUID by driver version. In one folder,
/// 818 compute pipelines of one run were refused the blobs an earlier run
/// of another interface key had written under their names, and compiled
/// for 5 s each at the load.
fn vkd3d_host() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        if !crate::host::on_wine() {
            return None;
        }
        let Some(pso) = crate::indirect::own_pipeline() else {
            tracing::warn!("pipeline blobs: no pipeline of ours to read the host from, the entries are in `blobs`");
            return None;
        };
        // SAFETY: a live pipeline; the header is copied out before the blob is let go.
        let header = unsafe { pso.GetCachedBlob() }.ok().and_then(|blob| {
            // SAFETY: the blob's own bytes, alive until it is released.
            let bytes =
                unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
            // Version, vendor, device (12 bytes), a checksum of the
            // contents (4), then build, interface key and UUID (32).
            (bytes.len() >= 48).then(|| [&bytes[..12], &bytes[16..48]].concat())
        });
        let Some(header) = header else {
            tracing::warn!("pipeline blobs: no cached blob of our own pipeline to read the host from, the entries are in `blobs`");
            return None;
        };
        // FNV-1a, 64 bits.
        let hash = header.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let word = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap_or_default());
        let host = format!("{hash:016x}");
        tracing::info!(
            folder = %format!("blobs-{host}"),
            build = %format!("{:x}", word(12)),
            interface_key = %format!("{:x}", word(20)),
            cache_uuid = %header[28..44].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "pipeline blobs: this host's entries (vkd3d-proton's build, its shader interface key and the driver's cache UUID)"
        );
        Some(host)
    })
    .as_deref()
}

/// Appends the title's creations the list on disk lacks
/// (`super::created::save`), and says so.
pub(crate) fn save_created() {
    match super::created::save() {
        Some(Ok((new, listed))) if new > 0 => {
            tracing::debug!(new, listed, "pipeline creations: listed for the next start")
        }
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline creations: the list for the next start is not saved"),
        _ => {}
    }
}

/// The option of vkd3d-proton's `VKD3D_CONFIG` that has it keep compiled
/// pipelines in the application's library.
const APP_CACHE: &str = "pipeline_library_app_cache";

/// Called before the host device is made: under Wine (vkd3d-proton), with
/// pipelines kept on disk, asks vkd3d-proton to keep no cache of its own,
/// so that a pipeline's cached blob holds what it is made from.
///
/// vkd3d-proton keeps a shader cache of its own (`vkd3d-proton.cache` in
/// the working folder) and then gives the application a library of names
/// only: it enforces `global_pipeline_cache` (`device_workarounds.c`,
/// "shader_cache is used, global_pipeline_cache is enforced"), with which
/// `CreatePipelineLibrary` stores neither the SPIR-V nor the driver's
/// compiled pipeline (`d3d12_device_CreatePipelineLibrary`). Its own cache
/// on an NVIDIA card holds shader module identifiers only (2,407 entries of
/// 200 bytes in one), which answer only while the driver's cache
/// still has the pipeline; else the DXIL is converted and compiled again.
/// Measured offline under Proton on the RTX 5090 with the driver's cache
/// off, 11 compute pipelines, made by one process and loaded by the next:
/// as before, a library of 1,816 bytes and every load as slow as a compile
/// (1.7-2.6 s for the 300 KB programs); with this option, 4.2 MB and each
/// load 1-23 ms. A pipeline made without a library then has a
/// `VkPipelineCache` of its own, and its cached blob holds that cache's
/// data and the pipeline's SPIR-V (`vkd3d_serialize_pipeline_state`).
/// vkd3d-proton reads `VKD3D_CONFIG` once, when the first
/// device is made, from this process's environment.
pub(crate) fn prepare_host() {
    if DIR.get().is_none() || !crate::host::on_wine() {
        return;
    }
    let config = std::env::var("VKD3D_CONFIG").unwrap_or_default();
    if config.split([',', ';']).any(|o| o.trim() == APP_CACHE) {
        return;
    }
    let config = if config.trim().is_empty() { APP_CACHE.to_owned() } else { format!("{config},{APP_CACHE}") };
    // SAFETY: on Windows the standard library sets the variable under its
    // own lock with SetEnvironmentVariableW, which is safe to call while
    // other threads run; nothing holds a pointer into the environment.
    unsafe { std::env::set_var("VKD3D_CONFIG", &config) };
    tracing::info!(
        config,
        "vkd3d-proton: keeps compiled pipelines in their cached blobs, not in a cache of its own"
    );
}

/// Host pipelines made, and created from their blobs, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);

/// The pipeline creations running now: thread, what (load, make), the
/// pipeline, and since when (`crate::host::now_us`).
static CALLS: Mutex<Vec<(u32, &'static str, String, u64)>> = Mutex::new(Vec::new());

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`].
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the pipeline this thread makes next: its shaders.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// The pipeline this thread is making ([`label`]).
fn label_now() -> String {
    LABEL.with(|l| l.borrow().clone())
}

/// A creation of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64, #[allow(dead_code)] larp_tracy::Zone);

fn call(what: &'static str, name: &str) -> Call {
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    let zone = larp_tracy::Zone::at(match what {
        "load" => larp_tracy::location!("pipeline: load"),
        _ => larp_tracy::location!("pipeline: create"),
    });
    zone.text(format_args!("{label}"));
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since));
    Call(thread, since, zone)
}

impl Drop for Call {
    fn drop(&mut self) {
        CALLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| (c.0, c.3) != (self.0, self.1));
    }
}

/// For the report when the host device is removed: the pipeline creations
/// running at that moment.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipelines: ");
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if calls.is_empty() {
        text.push_str("no creation running");
    }
    for (i, (thread, what, name, since)) in calls.iter().enumerate() {
        let _ = write!(
            text,
            "{}{what} of {name} running for {:.1} ms on thread {thread}",
            if i == 0 { "" } else { ", " },
            now.saturating_sub(*since) as f64 / 1000.0
        );
    }
    text
}

/// A pipeline's name on disk: the hash of what its host
/// description holds.
pub(crate) fn name(kind: &str, root: &[u8], code: &[&[u8]], state: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [kind.as_bytes(), root].into_iter().chain(code.iter().copied()).chain([state.as_bytes()]) {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize().to_hex()[..32].to_owned()
}

/// The entry's file for the pipeline named `name` ([`name`], 32 hex
/// digits).
fn path_of(dir: &Path, name: &str) -> PathBuf {
    let split = name.len().min(2);
    dir.join(&name[..split]).join(&name[split..])
}

/// An entry's header: [`TAG`], the blob's length (u64, little-endian) and
/// the first 16 bytes of its blake3 hash; the blob follows.
const TAG: &[u8; 8] = b"VICBLOB1";
const HEADER: usize = 8 + 8 + 16;

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn queued_blob_is_available_by_name() {
        let name = "queued-index-test";
        QUEUED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new)
            .insert(name.to_owned(), Arc::from(&b"blob"[..]));
        assert!(has_blob_name(name));
        QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_mut().unwrap().remove(name);
    }

    #[test]
    fn scans_and_persists_key_index() {
        let dir = std::env::temp_dir().join(format!("larp-blob-index-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("ab")).unwrap();
        let name = format!("ab{}", "c".repeat(30));
        let short = format!("ab{}", "d".repeat(30));
        std::fs::write(path_of(&dir, &name), vec![1; HEADER + 1]).unwrap();
        std::fs::write(path_of(&dir, &short), vec![1; HEADER]).unwrap();
        std::fs::write(dir.join("ab").join("not-hex"), vec![1; HEADER + 1]).unwrap();
        let mut index = BlobIndex::scan_dir(&dir, "tag-a");
        assert!(index.has_blob_name(&name));
        assert!(!index.has_blob_name(&short));
        index.record_key("pending", &name);
        assert!(index.has_blob_for_key("pending"));
        index.save_key_index(&dir, "tag-a");
        assert!(BlobIndex::scan_dir(&dir, "tag-a").has_blob_for_key("pending"));
        assert!(!BlobIndex::scan_dir(&dir, "tag-b").has_blob_for_key("pending"));
        let new_name = format!("ab{}", "e".repeat(30));
        index.record_key("new", &new_name);
        assert!(!index.has_blob_for_key("new"));
        index.insert_disk(&new_name);
        assert!(index.has_blob_for_key("new"));
        std::fs::remove_file(path_of(&dir, &name)).unwrap();
        assert!(!BlobIndex::scan_dir(&dir, "tag-a").has_blob_for_key("pending"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[derive(Default)]
struct BlobIndex {
    disk: HashSet<String>,
    by_key: HashMap<String, String>,
    dirty: bool,
}

impl BlobIndex {
    fn scan_dir(dir: &Path, env_tag: &str) -> BlobIndex {
        let mut index = BlobIndex::default();
        if let Ok(dirs) = std::fs::read_dir(dir) {
            for subdir in dirs.flatten() {
                let prefix = subdir.file_name().to_string_lossy().into_owned();
                if prefix.len() != 2 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) || !subdir.path().is_dir() {
                    continue;
                }
                if let Ok(files) = std::fs::read_dir(subdir.path()) {
                    for file in files.flatten() {
                        let suffix = file.file_name().to_string_lossy().into_owned();
                        if suffix.len() == 30 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                            && file.metadata().is_ok_and(|m| m.is_file() && m.len() > HEADER as u64)
                        {
                            index.disk.insert(format!("{prefix}{suffix}"));
                        }
                    }
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("key-index.txt")) {
            for line in text.lines() {
                let mut words = line.split_whitespace();
                if let (Some(tag), Some(key), Some(name), None) =
                    (words.next(), words.next(), words.next(), words.next())
                {
                    if tag == env_tag && index.disk.contains(name) {
                        index.by_key.insert(key.to_owned(), name.to_owned());
                    }
                }
            }
        }
        index
    }

    fn insert_disk(&mut self, name: &str) {
        if self.disk.insert(name.to_owned()) && self.by_key.values().any(|blob| blob == name) {
            self.dirty = true;
        }
    }

    fn record_key(&mut self, pending_key: &str, blob_name: &str) {
        if self.by_key.get(pending_key).is_none_or(|name| name != blob_name) {
            self.by_key.insert(pending_key.to_owned(), blob_name.to_owned());
            self.dirty = true;
        }
    }

    fn has_blob_name(&self, name: &str) -> bool {
        self.disk.contains(name)
    }

    fn has_blob_for_key(&self, key: &str) -> bool {
        self.by_key.get(key).is_some_and(|name| self.has_blob_name(name))
    }

    fn save_key_index(&mut self, dir: &Path, env_tag: &str) {
        if !self.dirty {
            return;
        }
        let mut entries: Vec<_> = self.by_key.iter().filter(|(_, name)| self.disk.contains(*name)).collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        let mut text = String::new();
        for (key, name) in entries {
            text.push_str(&format!("{env_tag} {key} {name}\n"));
        }
        let tmp = dir.join("key-index.tmp");
        let path = dir.join("key-index.txt");
        match std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&tmp, text))
            .and_then(|()| std::fs::rename(&tmp, path))
        {
            Ok(()) => self.dirty = false,
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                tracing::warn!(error = %e, "pipeline blobs: key index was not saved");
            }
        }
    }
}

fn env_tag() -> &'static str {
    static TAG: OnceLock<String> = OnceLock::new();
    TAG.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(b"samplers_v1\0");
        h.update(crate::shader_cache::translation_digest());
        h.update(&crate::shader_replace::digest());
        h.finalize().to_hex()[..16].to_owned()
    })
}

fn index() -> Option<&'static RwLock<BlobIndex>> {
    static INDEX: OnceLock<RwLock<BlobIndex>> = OnceLock::new();
    let dir = entries()?;
    Some(INDEX.get_or_init(|| RwLock::new(BlobIndex::scan_dir(&dir, env_tag()))))
}

pub(crate) fn has_blob_name(name: &str) -> bool {
    queued(name) || index().is_some_and(|i| i.read().unwrap_or_else(|e| e.into_inner()).has_blob_name(name))
}

pub(crate) fn has_blob_for_key(key: &str) -> bool {
    let Some(i) = index() else { return false };
    let (on_disk, name) = {
        let index = i.read().unwrap_or_else(|e| e.into_inner());
        (index.has_blob_for_key(key), index.by_key.get(key).cloned())
    };
    on_disk || name.is_some_and(|name| queued(&name))
}

fn queued(name: &str) -> bool {
    QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|q| q.contains_key(name))
}

pub(crate) fn record_key(key: &str, blob_name: &str) {
    if let Some(i) = index() {
        i.write().unwrap_or_else(|e| e.into_inner()).record_key(key, blob_name);
    }
}

fn record_current(name: &str) {
    CURRENT_KEY.with(|key| {
        if let Some(key) = key.borrow().as_deref() {
            record_key(key, name);
        }
    });
}

fn note_current(cached: bool) {
    CURRENT_KEY.with(|key| {
        if let Some(key) = key.borrow().as_deref() {
            if cached {
                super::prepare::note_key_cached(key);
            } else {
                super::prepare::note_key_completed(key);
            }
        }
    });
}

fn save_index() {
    if let (Some(dir), Some(i)) = (entries(), index()) {
        i.write().unwrap_or_else(|e| e.into_inner()).save_key_index(&dir, env_tag());
    }
}

fn header(blob: &[u8]) -> [u8; HEADER] {
    let mut header = [0u8; HEADER];
    header[..8].copy_from_slice(TAG);
    header[8..16].copy_from_slice(&(blob.len() as u64).to_le_bytes());
    header[16..].copy_from_slice(&blake3::hash(blob).as_bytes()[..16]);
    header
}

thread_local! {
    /// This thread makes a pipeline only for its blob ([`unless_on_disk`]),
    /// and whether [`pipeline`] passed one over because it had one.
    static WARMING: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    static CURRENT_KEY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_pending_key<R>(key: &str, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT_KEY.with(|key| *key.borrow_mut() = self.0.take());
        }
    }
    let previous = CURRENT_KEY.with(|current| current.replace(Some(key.to_owned())));
    let _restore = Restore(previous);
    f()
}

/// `make`'s result and whether it was passed over: with `warming`, a
/// graphics or mesh pipeline [`pipeline`] is asked for on this thread
/// meanwhile is not created if its entry is on disk or queued for the
/// writer ([`on_disk`]); `make` then sees the creation fail, and says
/// nothing of it ([`passed_over`]). For a pipeline made at the menu for
/// its blob alone (`super::make`): at a start after the first, every one.
pub(crate) fn unless_on_disk<T>(warming: bool, make: impl FnOnce() -> T) -> (T, bool) {
    WARMING.set((warming, false));
    let made = make();
    let (_, passed) = WARMING.replace((false, false));
    (made, passed)
}

thread_local! {
    /// The bytes of the blob of the last pipeline [`pipeline`] created on
    /// this thread (loaded with, or got after making), for
    /// `LARP_KEEP_DRAWN`'s counts (`super::make::keep`).
    static BLOB_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// [`BLOB_BYTES`], set to 0.
pub(crate) fn take_blob_bytes() -> u64 {
    BLOB_BYTES.replace(0)
}

/// What [`pipeline`] did on this thread since the last [`take_parts`]
/// (`LARP_FIRST_DRAW`, `super::make::first`): what it found on disk for the
/// last creation, and the times summed over its creations, in µs.
#[derive(Clone, Copy, Default)]
pub(crate) struct Parts {
    /// "blob", "no blob", "damaged", "refused" ("" if not called).
    pub(crate) found: &'static str,
    /// The host's code for a refused blob.
    pub(crate) refused: i32,
    /// The host gave no blob after a compile.
    pub(crate) empty_blob: bool,
    pub(crate) read_us: u64,
    pub(crate) load_us: u64,
    pub(crate) compile_us: u64,
    pub(crate) get_blob_us: u64,
    /// The blob's bytes (loaded with, or got after the compile).
    pub(crate) bytes: u64,
    /// Calls of [`pipeline`].
    pub(crate) calls: u32,
}

thread_local! {
    static PARTS: std::cell::Cell<Parts> = const { std::cell::Cell::new(Parts {
        found: "",
        refused: 0,
        empty_blob: false,
        read_us: 0,
        load_us: 0,
        compile_us: 0,
        get_blob_us: 0,
        bytes: 0,
        calls: 0,
    }) };
}

/// [`PARTS`], set back to nothing.
pub(crate) fn take_parts() -> Parts {
    PARTS.take()
}

/// [`PARTS`] as it is, left in place.
pub(crate) fn peek_parts() -> Parts {
    PARTS.get()
}

fn part(f: impl FnOnce(&mut Parts)) {
    let mut parts = PARTS.get();
    f(&mut parts);
    PARTS.set(parts);
}

/// Pipeline creations running now, on all threads ([`CALLS`]).
pub(crate) fn calls_running() -> usize {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Whether [`pipeline`] passed over the creation it was last asked for on
/// this thread ([`unless_on_disk`]): not a failure, and not to be tried
/// another way.
pub(crate) fn passed_over() -> bool {
    WARMING.get().1
}

/// Whether the entry named `name` is queued for the writer or on disk at
/// its full header's length (a damaged one is found when it is read).
fn on_disk(name: &str) -> bool {
    if queued(name) {
        record_current(name);
        note_current(true);
        return true;
    }
    if !has_blob_name(name) {
        return false;
    }
    if super::make::first::on() {
        if let Some(size) = entries().and_then(|dir| std::fs::metadata(path_of(&dir, name)).ok()).map(|m| m.len()) {
            BLOB_BYTES.set(size.saturating_sub(HEADER as u64));
        }
    }
    record_current(name);
    note_current(true);
    true
}

/// What [`read`] found for a pipeline.
enum Found {
    /// The host's blob.
    Blob(Arc<[u8]>),
    /// No entry.
    Absent,
    /// An entry that is short, of another tag or whose hash does not match.
    Damaged,
}

/// The entry named `name`: still in the writer's queue, or on disk.
fn read(name: &str) -> Found {
    if let Some(blob) = QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|q| q.get(name)) {
        return Found::Blob(blob.clone());
    }
    let Some(dir) = entries() else { return Found::Absent };
    let _zone = larp_tracy::zone!("pipeline blob: read");
    let began = Instant::now();
    let bytes = std::fs::read(path_of(&dir, name));
    let found = match bytes {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Absent,
        Err(_) => Found::Damaged,
        Ok(bytes) => {
            let whole = bytes.len() >= HEADER
                && &bytes[..8] == TAG
                && u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()) == (bytes.len() - HEADER) as u64
                && bytes[16..HEADER] == blake3::hash(&bytes[HEADER..]).as_bytes()[..16];
            if whole { Found::Blob(Arc::from(&bytes[HEADER..])) } else { Found::Damaged }
        }
    };
    COUNTS.read.add(began.elapsed());
    found
}

/// A time measured many times: how many, the total and the longest, in
/// microseconds.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([const { AtomicU64::new(0) }; 3])
    }

    fn add(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.0[0].fetch_add(1, Relaxed);
        self.0[1].fetch_add(us, Relaxed);
        self.0[2].fetch_max(us, Relaxed);
    }

    fn n(&self) -> u64 {
        self.0[0].load(Relaxed)
    }

    /// "<n> in <total> ms, longest <longest> ms".
    fn text(&self) -> String {
        let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
        format!("{} in {:.1} ms, longest {:.1} ms", self.n(), ms(1), ms(2))
    }
}

/// The kinds of pipeline [`pipeline`] is given.
const KINDS: [&str; 3] = ["compute", "graphics", "mesh"];

struct Counts {
    /// Pipelines whose entry was not on disk, was damaged, or was refused
    /// by the host (and created without it).
    absent: AtomicU64,
    damaged: AtomicU64,
    /// Entries written, and their bytes (header included); writes that
    /// failed; `GetCachedBlob` calls that failed.
    written: AtomicU64,
    written_bytes: AtomicU64,
    write_failed: AtomicU64,
    blob_failed: AtomicU64,
    /// Creations from a blob that took as long as a compile ([`SLOW_LOAD_US`]);
    /// of them, entries replaced by the blob the new pipeline gave, and
    /// ones whose blob came back the same.
    slow_loads: AtomicU64,
    repaired: AtomicU64,
    slow_same: AtomicU64,
    /// Blobs of pipelines made that look like stubs ([`looks_like_stub`]),
    /// and in a prepare ([`verify_stubs`]) the ones a second creation from
    /// the blob did not make whole.
    stub_like: AtomicU64,
    stub_kept: AtomicU64,
    /// Entries in the writer's queue now, and the most at once.
    queue: AtomicU64,
    queue_peak: AtomicU64,
    write: Timed,
    get_blob: Timed,
    read: Timed,
    /// Creation by kind ([`KINDS`]): with a blob (accepted), and without.
    with_blob: [Timed; 3],
    without: [Timed; 3],
    /// The bytes of the blobs pipelines were created with, by kind: what a
    /// pipeline kept alive holds on the host's side is about its blob.
    blob_bytes: [AtomicU64; 3],
}

static COUNTS: Counts = Counts {
    absent: AtomicU64::new(0),
    damaged: AtomicU64::new(0),
    written: AtomicU64::new(0),
    written_bytes: AtomicU64::new(0),
    write_failed: AtomicU64::new(0),
    blob_failed: AtomicU64::new(0),
    slow_loads: AtomicU64::new(0),
    repaired: AtomicU64::new(0),
    slow_same: AtomicU64::new(0),
    stub_like: AtomicU64::new(0),
    stub_kept: AtomicU64::new(0),
    queue: AtomicU64::new(0),
    queue_peak: AtomicU64::new(0),
    write: Timed::new(),
    get_blob: Timed::new(),
    read: Timed::new(),
    with_blob: [const { Timed::new() }; 3],
    without: [const { Timed::new() }; 3],
    blob_bytes: [const { AtomicU64::new(0) }; 3],
};

/// Blobs the host refused at creation, by result code.
static REFUSED: Mutex<BTreeMap<i32, u64>> = Mutex::new(BTreeMap::new());

/// Pipelines not created because their entry was there ([`unless_on_disk`]).
pub(crate) static PASSED_OVER: AtomicU64 = AtomicU64::new(0);

/// Actual `Create*PipelineState` calls, including cache loads.
static PSO_CALLS: AtomicU64 = AtomicU64::new(0);
/// Time waiting for a driver-compile slot, and time inside the driver call.
static DRIVER_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static DRIVER_CALL_NS: AtomicU64 = AtomicU64::new(0);

/// Blobs handed to the writer and not on disk yet, by name: a second
/// pipeline of the same name meanwhile is given this one.
static QUEUED: Mutex<Option<HashMap<String, Arc<[u8]>>>> = Mutex::new(None);

/// Single-flight locks by native descriptor name. A title pipeline's alias
/// key is not this name: many aliases may reach one native descriptor.
static BUILDS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn build_lock(name: &str) -> Arc<Mutex<()>> {
    let mut builds = BUILDS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    builds.entry(name.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

/// A bounded driver-compile admission slot. Translation runs on the CPU
/// workers; only the vendor call is admitted here.
struct DriverSlots {
    limit: usize,
    in_use: usize,
}

static DRIVER: OnceLock<(Mutex<DriverSlots>, Condvar)> = OnceLock::new();

fn driver() -> &'static (Mutex<DriverSlots>, Condvar) {
    DRIVER.get_or_init(|| {
        let limit = std::env::var("LARP_DRIVER_WORKERS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .map_or_else(
                || {
                    std::thread::available_parallelism()
                        .map_or(4, |n| (n.get().saturating_mul(3) / 4).clamp(4, 16))
                },
                |n| n.clamp(1, 64),
            );
        tracing::info!(driver_workers = limit, "pipeline driver slots");
        (Mutex::new(DriverSlots { limit, in_use: 0 }), Condvar::new())
    })
}

struct DriverPermit;

impl DriverPermit {
    fn acquire() -> DriverPermit {
        let (lock, ready) = driver();
        let began = Instant::now();
        let mut slots = lock.lock().unwrap_or_else(|e| e.into_inner());
        while slots.in_use >= slots.limit {
            slots = ready.wait(slots).unwrap_or_else(|e| e.into_inner());
        }
        slots.in_use += 1;
        DRIVER_WAIT_NS.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
        DriverPermit
    }
}

impl Drop for DriverPermit {
    fn drop(&mut self) {
        let (lock, ready) = driver();
        let mut slots = lock.lock().unwrap_or_else(|e| e.into_inner());
        slots.in_use = slots.in_use.saturating_sub(1);
        ready.notify_one();
    }
}

/// Driver compile slots and actual PSO calls in this process.
pub(crate) fn pso_calls() -> u64 {
    PSO_CALLS.load(Relaxed)
}

/// Milliseconds waited for a driver slot and spent inside driver calls.
pub(crate) fn driver_timings() -> (u64, u64) {
    (
        DRIVER_WAIT_NS.load(Relaxed) / 1_000_000,
        DRIVER_CALL_NS.load(Relaxed) / 1_000_000,
    )
}

/// Successful cached-blob loads (one native descriptor per file).
pub(crate) fn cache_hits() -> u64 {
    LOADED.load(Relaxed)
}

/// Milliseconds spent writing blobs.
pub(crate) fn write_ms() -> u64 {
    COUNTS.write.0[1].load(Relaxed) / 1_000
}

/// Persist the alias key index now (an offline preparation does this at
/// checkpoint boundaries, not only at process exit).
pub(crate) fn flush_index() {
    save_index();
}

/// A creation from a blob that takes this long (µs) was a compile. Healthy
/// loads take 1-10 ms (up to 23 ms seen under vkd3d-proton) and compiles
/// 100s of ms (608 ms on average fresh, 142 ms when the driver's own cache
/// served them); 50 ms is clear of the first and under nearly all of the
/// second. A load wrongly taken for slow costs one `GetCachedBlob` and a
/// comparison, and writes nothing when the blob is the same.
const SLOW_LOAD_US: u64 = 50_000;

/// What [`judge`] decided.
#[derive(Debug, PartialEq)]
enum Judged {
    /// The load was fast: nothing asked of the pipeline.
    Fast,
    /// Slow, and the blob the pipeline gave is the one on disk (or none).
    Same,
    /// Slow, and the pipeline's blob differs: the entry is replaced by it.
    Replace(Arc<[u8]>),
}

/// Whether the entry whose blob `on_disk` created a pipeline in `load_us` is
/// to be replaced: asks `now` for the new pipeline's blob only if the load
/// was slow.
fn judge(load_us: u64, on_disk: &[u8], now: impl FnOnce() -> Option<Arc<[u8]>>) -> Judged {
    if load_us < SLOW_LOAD_US {
        return Judged::Fast;
    }
    match now() {
        Some(blob) if !blob.is_empty() && *blob != *on_disk => Judged::Replace(blob),
        _ => Judged::Same,
    }
}

/// The host's blob of `pso`, copied.
fn host_blob(pso: &ID3D12PipelineState) -> windows::core::Result<Arc<[u8]>> {
    // SAFETY: a live pipeline; the blob is copied out before it is let go.
    unsafe { pso.GetCachedBlob() }.map(|blob| {
        // SAFETY: the blob's own bytes, alive until it is released.
        let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
        Arc::<[u8]>::from(bytes)
    })
}

/// Blobs under this are stub-sized: a stub was 1.9-8.2 KB.
const STUB_MAX: usize = 8192;

/// Whether a blob has the shape of the stubs the NVIDIA driver (635.05)
/// gave for compiles its own cache served: under [`STUB_MAX`], and ending
/// in the driver's table of section ids with the id 0x35 in it (the ids are
/// `0x37b89d30 + n`, one u32 each, last in the blob). Of 46,652 stubs
/// 97.5% have it; so do 1.6% of 2,538 blobs of real compiles and about 5%
/// of the small blobs runs wrote, so it is no proof: only a reason for a
/// second look ([`verify_stubs`]), never to drop a blob.
fn looks_like_stub(blob: &[u8]) -> bool {
    if blob.len() >= STUB_MAX {
        return false;
    }
    let mut at = blob.len();
    while at >= 4 {
        let word = u32::from_le_bytes(blob[at - 4..at].try_into().unwrap_or_default());
        if word >> 8 != 0x37b8_9d {
            break;
        }
        if word & 0xff == 0x35 {
            return true;
        }
        at -= 4;
    }
    false
}

/// A prepare asks for a second look at the pipelines it makes with a
/// stub-like blob ([`verify_stubs`]).
static VERIFY_STUBS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// In a prepare: a pipeline made with a blob that [`looks_like_stub`] is
/// created once more from that blob. If that takes as long as a compile the
/// blob lacked the code, and the blob the second pipeline gives replaces it,
/// as a later run's load would; if it comes back the same, the entry stays
/// and the next run's load looks again ([`SLOW_LOAD_US`]). The pipeline's
/// key counts as done either way: a stub the driver gives again cannot be
/// made whole here, and a prepare that did not finish for it would never
/// finish. Costs a second creation only for stub-like blobs; a common
/// fresh compile is not one.
pub(crate) fn verify_stubs(on: bool) {
    VERIFY_STUBS.store(on, Relaxed);
}

/// The pipeline named `name`, of `kind`: by `create` with its cached blob
/// if there is one, else (or if the host refuses it) by `create(None)`,
/// its blob then queued for the writer. Returned at once in every case.
pub(crate) fn pipeline(
    name: &str,
    kind: &str,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    if name.is_empty() {
        BLOB_BYTES.set(0);
        PSO_CALLS.fetch_add(1, Relaxed);
        return create(None);
    }
    let flight = build_lock(name);
    let _single = flight.lock().unwrap_or_else(|e| e.into_inner());
    if WARMING.get().0 && kind != "compute" && on_disk(name) {
        WARMING.set((true, true));
        PASSED_OVER.fetch_add(1, Relaxed);
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT));
    }
    let kind = KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len() - 1);
    let began = Instant::now();
    let read_found = read(name);
    let read_us = began.elapsed().as_micros() as u64;
    part(|p| {
        p.calls += 1;
        p.read_us += read_us;
    });
    let (found, replace) = match read_found {
        Found::Blob(blob) => {
            let created = Instant::now();
            PSO_CALLS.fetch_add(1, Relaxed);
            let made = {
                let _call = call("load", name);
                create(Some(&blob))
            };
            let load_us = created.elapsed().as_micros() as u64;
            part(|p| {
                p.load_us += load_us;
                p.found = if made.is_ok() { "blob" } else { "refused" };
                p.refused = made.as_ref().err().map_or(0, |e| e.code().0);
                p.bytes = blob.len() as u64;
            });
            match made {
                Ok(pso) => {
                    record_current(name);
                    note_current(true);
                    COUNTS.with_blob[kind].add(created.elapsed());
                    COUNTS.blob_bytes[kind].fetch_add(blob.len() as u64, Relaxed);
                    BLOB_BYTES.set(blob.len() as u64);
                    LOADED.fetch_add(1, Relaxed);
                    if load_us >= SLOW_LOAD_US {
                        COUNTS.slow_loads.fetch_add(1, Relaxed);
                    }
                    match judge(load_us, &blob, || host_blob(&pso).ok()) {
                        Judged::Fast => {}
                        Judged::Same => {
                            COUNTS.slow_same.fetch_add(1, Relaxed);
                        }
                        Judged::Replace(new) => {
                            COUNTS.repaired.fetch_add(1, Relaxed);
                            crate::host::trail(|| {
                                format!(
                                    "pipeline blobs: {} compiled from its blob in {:.1} ms, its entry replaced ({} bytes for {})",
                                    label_now(),
                                    load_us as f64 / 1e3,
                                    new.len(),
                                    blob.len()
                                )
                            });
                            BLOB_BYTES.set(new.len() as u64);
                            queue(name, new, true);
                        }
                    }
                    crate::host::trail(|| {
                        format!(
                            "pipeline blobs: created {} from its blob in {:.1} ms",
                            label_now(),
                            began.elapsed().as_secs_f64() * 1e3
                        )
                    });
                    return Ok(pso);
                }
                Err(e) => {
                    let first = {
                        let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
                        let first = refused.is_empty();
                        *refused.entry(e.code().0).or_default() += 1;
                        first
                    };
                    if first {
                        tracing::debug!(
                            error = %e,
                            "pipeline blobs: the host refused a cached blob (another driver, adapter or vkd3d-proton \
                             build, or a damaged blob), the pipeline is made without it and its entry replaced; the \
                             counts line has them by code"
                        );
                    }
                    (format!("its blob refused: {e}"), true)
                }
            }
        }
        Found::Absent => {
            COUNTS.absent.fetch_add(1, Relaxed);
            part(|p| (p.found, p.bytes) = ("no blob", 0));
            ("no blob".to_owned(), false)
        }
        Found::Damaged => {
            COUNTS.damaged.fetch_add(1, Relaxed);
            part(|p| (p.found, p.bytes) = ("damaged", 0));
            ("its blob damaged".to_owned(), true)
        }
    };
    let created = Instant::now();
    let pso = {
        let _permit = DriverPermit::acquire();
        let driver_began = Instant::now();
        PSO_CALLS.fetch_add(1, Relaxed);
        let made = {
            let _call = call("make", name);
            create(None)
        };
        DRIVER_CALL_NS.fetch_add(driver_began.elapsed().as_nanos() as u64, Relaxed);
        let compile_us = created.elapsed().as_micros() as u64;
        part(|p| p.compile_us += compile_us);
        made?
    };
    COUNTS.without[kind].add(created.elapsed());
    MADE.fetch_add(1, Relaxed);
    crate::host::trail(|| {
        format!(
            "pipeline blobs: made {} in {:.1} ms ({found})",
            label_now(),
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    if DIR.get().is_none() {
        return Ok(pso);
    }
    let asked = Instant::now();
    let getting = larp_tracy::zone!("pipeline blob: get from the host");
    // SAFETY: a live pipeline; the blob is copied out before it is let go.
    let mut blob = host_blob(&pso);
    drop(getting);
    COUNTS.get_blob.add(asked.elapsed());
    let get_blob_us = asked.elapsed().as_micros() as u64;
    part(|p| {
        p.get_blob_us += get_blob_us;
        p.bytes = blob.as_ref().map_or(0, |b| b.len() as u64);
        p.empty_blob = p.bytes == 0;
    });
    if let Ok(first) = &blob {
        if looks_like_stub(first) {
            COUNTS.stub_like.fetch_add(1, Relaxed);
            if VERIFY_STUBS.load(Relaxed) {
                let created = Instant::now();
                let again = {
                    let _permit = DriverPermit::acquire();
                    PSO_CALLS.fetch_add(1, Relaxed);
                    let _call = call("load", name);
                    create(Some(first))
                };
                let load_us = created.elapsed().as_micros() as u64;
                match again {
                    Ok(second) => match judge(load_us, first, || host_blob(&second).ok()) {
                        Judged::Replace(new) => {
                            COUNTS.repaired.fetch_add(1, Relaxed);
                            blob = Ok(new);
                        }
                        Judged::Same => {
                            COUNTS.stub_kept.fetch_add(1, Relaxed);
                        }
                        Judged::Fast => {}
                    },
                    Err(_) => {
                        COUNTS.stub_kept.fetch_add(1, Relaxed);
                    }
                }
            }
        }
    }
    match blob {
        Ok(blob) if !blob.is_empty() => {
            BLOB_BYTES.set(blob.len() as u64);
            queue(name, blob, replace);
            record_current(name);
            note_current(false);
        }
        Ok(_) => {
            COUNTS.blob_failed.fetch_add(1, Relaxed);
        }
        Err(e) => {
            if COUNTS.blob_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, "pipeline blobs: the host gave none for a pipeline, it is compiled again by the next run");
            }
        }
    }
    Ok(pso)
}

/// What the writer is given.
enum Job {
    /// An entry: written unless one is there already, or over it
    /// (`replace`: the one there was refused or damaged).
    Entry { name: String, blob: Arc<[u8]>, replace: bool },
    /// The list of the title's creations, and the counts' line after it.
    Created,
}

/// Hands `blob` to the writer.
fn queue(name: &str, blob: Arc<[u8]>, replace: bool) {
    QUEUED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(name.to_owned(), blob.clone());
    COUNTS.queue_peak.fetch_max(COUNTS.queue.fetch_add(1, Relaxed) + 1, Relaxed);
    if !send(Job::Entry { name: name.to_owned(), blob, replace }) {
        forget(name);
    }
}

/// The entry named `name` is no longer in the queue.
fn forget(name: &str) {
    if let Some(queued) = QUEUED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        queued.remove(name);
    }
    COUNTS.queue.fetch_sub(1, Relaxed);
}

/// Sends `job` to the writer, started on first use; whether it went.
fn send(job: Job) -> bool {
    static WRITER: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let spawned = std::thread::Builder::new().name("larp-pipeline-blobs".into()).spawn(move || {
            // Below the title's threads and ours that it waits for.
            // SAFETY: a plain call on our own thread.
            unsafe {
                use windows::Win32::System::Threading::*;
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            // Off the fast cores where `LARP_BULK_CORES` asks
            // (`super::make::bulk`); with `after_warm` at its first job after.
            super::make::bulk::pool("pipeline blob writer", 1);
            super::make::bulk::thread("pipeline blob writer");
            for job in jobs {
                super::make::bulk::thread("pipeline blob writer");
                match job {
                    Job::Entry { name, blob, replace } => {
                        write(&name, &blob, replace);
                        forget(&name);
                    }
                    Job::Created => {
                        save_created();
                        super::make::keep::save();
                        save_index();
                        say("a save of the list");
                    }
                }
            }
        });
        match spawned {
            Ok(_) => Some(Mutex::new(sender)),
            Err(e) => {
                tracing::warn!(error = %e, "pipeline blobs: no thread to write them, pipelines are not kept");
                None
            }
        }
    });
    writer
        .as_ref()
        .is_some_and(|sender| sender.lock().unwrap_or_else(|e| e.into_inner()).send(job).is_ok())
}

/// Writes the entry named `name` (the writer's thread): to a temporary
/// name beside it, renamed over it when whole.
fn write(name: &str, blob: &[u8], replace: bool) {
    let Some(dir) = entries() else { return };
    let _zone = larp_tracy::zone!("pipeline blob: write");
    let path = path_of(&dir, name);
    let began = Instant::now();
    let written = write_entry(&path, blob, replace);
    if matches!(written, Ok(false)) {
        if let Some(i) = index() {
            i.write().unwrap_or_else(|e| e.into_inner()).insert_disk(name);
        }
        return;
    }
    COUNTS.write.add(began.elapsed());
    match written {
        Ok(_) => {
            if let Some(i) = index() {
                i.write().unwrap_or_else(|e| e.into_inner()).insert_disk(name);
            }
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add((HEADER + blob.len()) as u64, Relaxed);
        }
        Err(e) => {
            if COUNTS.write_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, path = %path.display(), "pipeline blobs: an entry was not written");
            }
        }
    }
}

/// Writes the entry at `path`: not if one is there and `replace` is not
/// set (`Ok(false)`), else to a temporary name beside it, renamed over it
/// (over the one there, if any) when whole.
fn write_entry(path: &Path, blob: &[u8], replace: bool) -> std::io::Result<bool> {
    if !replace && path.is_file() {
        return Ok(false);
    }
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), crate::host::thread_id()));
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&header(blob))?;
            file.write_all(blob)
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| true)
}

/// Called once a second by the host's sweep: at most
/// every 20 s, when the title created pipelines the list lacks or
/// entries were written since the last time, the writer appends to the
/// list and says the counts.
pub(crate) fn save_soon() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    // `LARP_FIRST_DRAW`'s frame time sample and 20 s line.
    super::make::first::tick();
    let now = crate::host::now_ms();
    if now < LAST.load(Relaxed) + 20_000 {
        return;
    }
    let written = COUNTS.written.load(Relaxed);
    if !super::created::waiting() && WRITTEN.load(Relaxed) == written && !super::make::keep::unsaved() {
        return;
    }
    LAST.store(now, Relaxed);
    WRITTEN.store(written, Relaxed);
    send(Job::Created);
}

/// At the end (`end_title`): waits up to 2 s for the
/// writer's queue to be written, then says the counts.
pub(crate) fn end() {
    let began = Instant::now();
    while COUNTS.queue.load(Relaxed) > 0 && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    super::make::keep::save();
    save_index();
    say("the end");
    super::make::first::say("the end");
}

/// The counts' line, said `at` a save of the list, the end, or the
/// diagnostics report.
fn say(at: &str) {
    let refused = {
        let refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
        let n: u64 = refused.values().sum();
        let codes: Vec<String> = refused.iter().map(|(code, n)| format!("{n} with {:#x}", *code as u32)).collect();
        if codes.is_empty() { "0".to_owned() } else { format!("{n} ({})", codes.join(", ")) }
    };
    let by_kind = |timed: &[Timed; 3]| {
        KINDS.iter().zip(timed).map(|(kind, t)| format!("{kind} {}", t.text())).collect::<Vec<_>>().join("; ")
    };
    let blob_mb = KINDS
        .iter()
        .zip(&COUNTS.blob_bytes)
        .map(|(kind, b)| format!("{kind} {:.0}", b.load(Relaxed) as f64 / 1e6))
        .collect::<Vec<_>>()
        .join("; ");
    let loaded: u64 = COUNTS.with_blob.iter().map(Timed::n).sum();
    let made: u64 = COUNTS.without.iter().map(Timed::n).sum();
    macro_rules! counts_line {
        ($level:expr) => {
            tracing::event!(
                $level,
            at,
            loaded_with_blob = loaded,
            made_without = made,
            no_entry = COUNTS.absent.load(Relaxed),
            damaged = COUNTS.damaged.load(Relaxed),
            refused = %refused,
            written = COUNTS.written.load(Relaxed),
            written_mb = format_args!("{:.1}", COUNTS.written_bytes.load(Relaxed) as f64 / 1e6),
            write_failed = COUNTS.write_failed.load(Relaxed),
            no_blob_from_host = COUNTS.blob_failed.load(Relaxed),
            slow_loads = COUNTS.slow_loads.load(Relaxed),
            entries_replaced = COUNTS.repaired.load(Relaxed),
            slow_loads_same_blob = COUNTS.slow_same.load(Relaxed),
            stub_like_made = COUNTS.stub_like.load(Relaxed),
            stub_like_kept = COUNTS.stub_kept.load(Relaxed),
            queue_now = COUNTS.queue.load(Relaxed),
            queue_peak = COUNTS.queue_peak.load(Relaxed),
            writes = %COUNTS.write.text(),
            get_cached_blob = %COUNTS.get_blob.text(),
            reads = %COUNTS.read.text(),
            create_with_blob = %by_kind(&COUNTS.with_blob),
            create_without = %by_kind(&COUNTS.without),
            blob_mb = %blob_mb,
            "pipeline blobs since the start: pipelines created with their blob and made without one (no entry \
             on disk, a damaged entry, or a blob the host refused, by result code), entries written by the writer \
             thread and their MB, its queue now and at most, and the times: writes, GetCachedBlob, reads, creation \
             with a blob and without by kind, and the MB of the blobs created with by kind; creations from a blob \
             that took as long as a compile, the entries replaced after them, the ones whose blob came back the \
             same, and the blobs of pipelines made that look like stubs (kept: a second creation did not make them whole)"
        );
        };
    }
    if at == "the end" {
        counts_line!(tracing::Level::INFO);
    } else {
        counts_line!(tracing::Level::DEBUG);
    }
    super::make::keep::say(at);
}

/// The counts' line at info level, for a process that does not end a title
/// (`larp prepare`).
pub(crate) fn say_at_end() {
    say("the end");
}

/// The diagnostics report's line (`copystat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    say("the diagnostics report");
}

#[cfg(test)]
mod stub_tests {
    use super::*;

    fn blob(n: u8) -> Arc<[u8]> {
        Arc::from(vec![n; 100])
    }

    /// A stub-shaped blob: `len` bytes ending in the section ids `ids`.
    fn shaped(len: usize, ids: &[u8]) -> Vec<u8> {
        let mut bytes = vec![7u8; len - ids.len() * 4];
        for id in ids {
            bytes.extend_from_slice(&(0x37b8_9d00u32 | u32::from(*id)).to_le_bytes());
        }
        bytes
    }

    #[test]
    fn slow_load_with_another_blob_replaces() {
        let on_disk = [1u8; 100];
        let now = blob(2);
        assert_eq!(judge(SLOW_LOAD_US, &on_disk, || Some(now.clone())), Judged::Replace(now));
        assert_eq!(judge(900_000, &on_disk, || Some(blob(3))), Judged::Replace(blob(3)));
    }

    #[test]
    fn fast_load_asks_nothing() {
        let on_disk = [1u8; 100];
        let mut asked = false;
        let judged = judge(SLOW_LOAD_US - 1, &on_disk, || {
            asked = true;
            Some(blob(2))
        });
        assert_eq!(judged, Judged::Fast);
        assert!(!asked, "GetCachedBlob is not called for a fast load");
    }

    #[test]
    fn slow_load_with_the_same_or_no_blob_keeps_the_entry() {
        let on_disk = [1u8; 100];
        assert_eq!(judge(SLOW_LOAD_US, &on_disk, || Some(blob(1))), Judged::Same);
        assert_eq!(judge(SLOW_LOAD_US, &on_disk, || None), Judged::Same);
        assert_eq!(judge(SLOW_LOAD_US, &on_disk, || Some(Arc::from(Vec::new()))), Judged::Same);
    }

    #[test]
    fn writer_replaces_an_entry_only_when_asked() {
        let dir = std::env::temp_dir().join(format!("larp-blob-replace-{}", std::process::id()));
        let name = format!("cd{}", "7".repeat(30));
        let path = path_of(&dir, &name);
        assert!(write_entry(&path, b"stub", false).unwrap());
        // Not asked: the entry there stays.
        assert!(!write_entry(&path, b"whole blob", false).unwrap());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[HEADER..], b"stub");
        // Asked: the new blob is under the name, with a header that holds.
        assert!(write_entry(&path, b"whole blob", true).unwrap());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[HEADER..], b"whole blob");
        assert_eq!(&bytes[..HEADER], &header(b"whole blob")[..]);
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "no temporary file is left");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stub_marker_is_small_and_has_section_0x35() {
        let ids = [0x30, 0x32, 0x33, 0x34, 0x35, 0x37];
        assert!(looks_like_stub(&shaped(6_500, &ids)));
        // The section absent, as in the blobs of real compiles.
        assert!(!looks_like_stub(&shaped(6_500, &[0x30, 0x32, 0x33, 0x34, 0x37])));
        // Large, with the section.
        assert!(!looks_like_stub(&shaped(STUB_MAX, &ids)));
        assert!(looks_like_stub(&shaped(STUB_MAX - 4, &ids)));
        // No table at the end.
        assert!(!looks_like_stub(&[0u8; 5_000]));
        assert!(!looks_like_stub(&[]));
    }
}
