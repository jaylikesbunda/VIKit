//! Bytes the RAM manager may let go and read again (`crate::memman`): shader
//! containers and the host code of their translations.
//!
//! With `LARP_MEM` unset a [`Spillable`] is a plain vector, read by borrow:
//! nothing differs from before. With it set (any mode) the bytes are an
//! `Arc` behind a short lock, stamped at each read ([`Slot::last_s`]); in
//! `verify` and `1` the manager's worker may write them to a spill file
//! keyed by their BLAKE3 and drop them ([`Slot::release`]); the next read,
//! on whatever thread asks, reads the file back and checks its BLAKE3
//! against the key before anything uses it ([`Spillable::get`]).
//!
//! A release never takes bytes a reader holds: the worker only `try_lock`s
//! the slot, and lets the bytes go only while the slot's `Arc` is the only
//! one (a reader clones it under the lock, so none can appear meanwhile).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::Instant;

/// What the bytes are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Kind {
    /// A shader container the title gave (`crate::pipeline::Shader`).
    Container = 0,
    /// The host code (DXIL) of a translation (`crate::pipeline::Translated`).
    Dxil = 1,
}

impl Kind {
    pub(crate) fn ext(self) -> &'static str {
        match self {
            Kind::Container => "container",
            Kind::Dxil => "dxil",
        }
    }
}

/// Bytes borrowed (switch off) or shared (switch on); both read as a slice.
pub(crate) enum Code<'a> {
    Borrowed(&'a [u8]),
    Shared(Arc<[u8]>),
}

impl std::ops::Deref for Code<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Code::Borrowed(b) => b,
            Code::Shared(a) => a,
        }
    }
}

/// Bytes kept for the run, which the manager may let go and read again.
pub(crate) enum Spillable {
    Fixed(Vec<u8>),
    Slot(Box<Slot>),
}

pub(crate) struct Slot {
    len: usize,
    key: [u8; 32],
    bytes: Mutex<Option<Arc<[u8]>>>,
    /// Seconds since the start ([`super::now_s`]) at the last read, and at
    /// the last release (0: never let go).
    last: AtomicU32,
    out_at: AtomicU32,
}

impl Spillable {
    /// `bytes` whose BLAKE3 is `key`.
    pub(crate) fn keyed(bytes: Vec<u8>, key: [u8; 32]) -> Self {
        if !super::tracks() || bytes.is_empty() {
            return Spillable::Fixed(bytes);
        }
        Spillable::Slot(Box::new(Slot {
            len: bytes.len(),
            key,
            bytes: Mutex::new(Some(Arc::from(bytes))),
            last: AtomicU32::new(super::now_s()),
            out_at: AtomicU32::new(0),
        }))
    }

    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        if !super::tracks() || bytes.is_empty() {
            return Spillable::Fixed(bytes);
        }
        let key = *blake3::hash(&bytes).as_bytes();
        Self::keyed(bytes, key)
    }

    pub(crate) const fn empty() -> Self {
        Spillable::Fixed(Vec::new())
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Spillable::Fixed(v) => v.len(),
            Spillable::Slot(s) => s.len,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// For the manager: the slot, when the bytes may be let go.
    pub(crate) fn slot(&self) -> Option<&Slot> {
        match self {
            Spillable::Fixed(_) => None,
            Spillable::Slot(s) => Some(s),
        }
    }

    /// The bytes; read back from the spill file first if they were let go
    /// (counted; on a frame thread counted apart, must be 0 in practice for
    /// containers). If the file cannot be read or its bytes are not the
    /// ones let go, the reader gets an empty slice (counted, must be 0) and
    /// the next read tries again.
    pub(crate) fn get(&self, kind: Kind) -> Code<'_> {
        let s = match self {
            Spillable::Fixed(v) => return Code::Borrowed(v),
            Spillable::Slot(s) => s,
        };
        s.last.store(super::now_s(), Relaxed);
        let mut g = s.bytes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = g.as_ref() {
            return Code::Shared(a.clone());
        }
        match restore(kind, &s.key, s.len, s.out_at.load(Relaxed)) {
            Some(a) => {
                *g = Some(a.clone());
                Code::Shared(a)
            }
            None => Code::Shared(Arc::from(Vec::new())),
        }
    }
}

/// Why a release did not happen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skip {
    /// A reader holds the slot's lock now.
    Busy,
    /// A reader holds the bytes.
    Held,
    /// Already let go.
    Out,
    /// The spill file could not be written, or (verify) did not read back.
    File,
}

impl Slot {
    pub(crate) fn len(&self) -> u64 {
        self.len as u64
    }

    /// Seconds since the start at its last read.
    pub(crate) fn last_s(&self) -> u32 {
        self.last.load(Relaxed)
    }

    /// Whether the bytes are in memory now (a slot being read counts in).
    pub(crate) fn resident(&self) -> bool {
        match self.bytes.try_lock() {
            Ok(g) => g.is_some(),
            Err(TryLockError::Poisoned(e)) => e.into_inner().is_some(),
            Err(TryLockError::WouldBlock) => true,
        }
    }

    /// The manager's worker only: the bytes written to their spill file (if
    /// not there yet; `verify` reads it back and checks it) and let go.
    pub(crate) fn release(&self, kind: Kind, verify: bool) -> Result<u64, Skip> {
        let bytes = {
            let g = match self.bytes.try_lock() {
                Ok(g) => g,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return Err(Skip::Busy),
            };
            match g.as_ref() {
                Some(a) => a.clone(),
                None => return Err(Skip::Out),
            }
        };
        // The slot's and ours: more is a reader's.
        if Arc::strong_count(&bytes) > 2 {
            count(kind, S_SKIP_HELD, 1);
            return Err(Skip::Held);
        }
        if !write(kind, &self.key, &bytes, verify) {
            return Err(Skip::File);
        }
        drop(bytes);
        let mut g = match self.bytes.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(Skip::Busy),
        };
        match g.as_ref() {
            None => return Err(Skip::Out),
            Some(a) if Arc::strong_count(a) > 1 => {
                count(kind, S_SKIP_HELD, 1);
                return Err(Skip::Held);
            }
            Some(_) => {}
        }
        let Some(a) = g.take() else { return Err(Skip::Out) };
        // Under the slot's lock with no other `Arc`: nothing can hold it now.
        // MUST BE ZERO: let go while another holder had the bytes.
        if Arc::strong_count(&a) != 1 {
            count(kind, S_HELD_AT_RELEASE, 1);
        }
        self.out_at.store(super::now_s(), Relaxed);
        drop(g);
        drop(a);
        count(kind, S_RELEASED, 1);
        count(kind, S_RELEASED_BYTES, self.len as u64);
        Ok(self.len as u64)
    }
}

// ------------------------------------------------------------------ counts

pub(crate) const S_RELEASED: usize = 0;
pub(crate) const S_RELEASED_BYTES: usize = 1;
pub(crate) const S_RESTORED: usize = 2;
pub(crate) const S_RESTORED_BYTES: usize = 3;
pub(crate) const S_RESTORE_US: usize = 4;
pub(crate) const S_RESTORE_US_MAX: usize = 5;
pub(crate) const S_WITHIN_30S_BYTES: usize = 6;
/// Restores on a frame thread (records, renders or submits the title's frames).
pub(crate) const S_ON_FRAME: usize = 7;
/// Restores on any thread but the manager's.
pub(crate) const S_OFF_WORKER: usize = 8;
/// MUST BE ZERO: the file's bytes were not the ones let go.
pub(crate) const S_DIFFER: usize = 9;
/// MUST BE ZERO: a read after a release that got no bytes (no file).
pub(crate) const S_NO_RESTORE: usize = 10;
/// MUST BE ZERO: let go while another holder had the bytes.
pub(crate) const S_HELD_AT_RELEASE: usize = 11;
/// Releases not done because a reader held the bytes.
pub(crate) const S_SKIP_HELD: usize = 12;
/// Items written to the pack; writes that failed or (verify) did not read
/// back as written.
pub(crate) const S_FILES: usize = 13;
pub(crate) const S_FILE_BAD: usize = 14;
const S_N: usize = 15;

static STATS: [[AtomicU64; S_N]; 2] = [const { [const { AtomicU64::new(0) }; S_N] }; 2];

fn count(kind: Kind, i: usize, n: u64) {
    STATS[kind as usize][i].fetch_add(n, Relaxed);
}

pub(crate) fn stats(kind: Kind) -> [u64; S_N] {
    std::array::from_fn(|i| STATS[kind as usize][i].load(Relaxed))
}

thread_local! {
    static WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The calling thread is the manager's worker.
pub(crate) fn worker_thread() {
    WORKER.set(true);
}

// ------------------------------------------------------------------ files

/// The run's spill folder: `LARP_MEM_SPILL` or the system's temporary
/// folder, then `larp-mem-<process id>`; removed at exit.
fn dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("LARP_MEM_SPILL").map_or_else(std::env::temp_dir, PathBuf::from);
        let dir = base.join(format!("larp-mem-{}", std::process::id()));
        match std::fs::create_dir_all(&dir) {
            Ok(()) => Some(dir),
            Err(e) => {
                tracing::warn!(error = %e, dir = %dir.display(), "LARP_MEM: no spill folder, nothing is let go that would need one");
                None
            }
        }
    })
    .as_ref()
}

/// At the start: spill folders of earlier runs (one game at a time) removed;
/// the run's made.
pub(crate) fn prepare() -> Option<String> {
    let mine = dir()?;
    if let Some(base) = mine.parent()
        && let Ok(entries) = std::fs::read_dir(base)
    {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            let name = name.to_string_lossy();
            if p != *mine && name.starts_with("larp-mem-") && e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
    Some(mine.display().to_string())
}

/// At exit: the packs closed and the run's spill folder removed.
pub(crate) fn clean() {
    for p in &PACKS {
        *p.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if let Some(d) = dir() {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// One pack file a kind, appended to: every spilled item once, by its key
/// (content-addressed, so an item let go again is not written again). One
/// open handle, positional reads and writes: no file made per item (the
/// first build wrote one file an item: 15 ms each in flight F7).
struct Pack {
    file: Arc<std::fs::File>,
    end: u64,
    at: std::collections::HashMap<[u8; 32], u64>,
}

static PACKS: [std::sync::Mutex<Option<Pack>>; 2] = [const { std::sync::Mutex::new(None) }; 2];

fn pack_lock(kind: Kind) -> std::sync::MutexGuard<'static, Option<Pack>> {
    PACKS[kind as usize].lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the item lies in its pack, and the pack's handle.
fn find(kind: Kind, key: &[u8; 32]) -> Option<(Arc<std::fs::File>, u64)> {
    let g = pack_lock(kind);
    let p = g.as_ref()?;
    p.at.get(key).map(|&at| (p.file.clone(), at))
}

fn read_at(file: &std::fs::File, at: u64, len: usize) -> Option<Vec<u8>> {
    use std::os::windows::fs::FileExt;
    let mut v = vec![0u8; len];
    let mut done = 0;
    while done < len {
        match file.seek_read(&mut v[done..], at + done as u64) {
            Ok(0) | Err(_) => return None,
            Ok(n) => done += n,
        }
    }
    Some(v)
}

/// The bytes in their pack (appended unless there); `verify`: read back
/// and checked. Worker only (the only writer).
fn write(kind: Kind, key: &[u8; 32], bytes: &[u8], verify: bool) -> bool {
    use std::os::windows::fs::FileExt;
    let at = match find(kind, key).map(|(_, at)| at) {
        Some(at) => at,
        None => {
            // The handle and the place, under the lock; the write after it.
            let (file, at) = {
                let mut g = pack_lock(kind);
                if g.is_none() {
                    let Some(d) = dir() else { return false };
                    let opened = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(d.join(format!("{}.pack", kind.ext())));
                    match opened {
                        Ok(f) => *g = Some(Pack { file: Arc::new(f), end: 0, at: std::collections::HashMap::new() }),
                        Err(_) => {
                            count(kind, S_FILE_BAD, 1);
                            return false;
                        }
                    }
                }
                let p = g.as_mut().expect("pack opened");
                let at = p.end;
                p.end += bytes.len() as u64;
                (p.file.clone(), at)
            };
            let mut done = 0;
            while done < bytes.len() {
                match file.seek_write(&bytes[done..], at + done as u64) {
                    Ok(0) | Err(_) => {
                        count(kind, S_FILE_BAD, 1);
                        return false;
                    }
                    Ok(n) => done += n,
                }
            }
            pack_lock(kind).as_mut().map(|p| p.at.insert(*key, at));
            count(kind, S_FILES, 1);
            at
        }
    };
    if verify {
        let good = find(kind, key)
            .and_then(|(f, _)| read_at(&f, at, bytes.len()))
            .is_some_and(|v| blake3::hash(&v).as_bytes() == key);
        if !good {
            if let Some(p) = pack_lock(kind).as_mut() {
                p.at.remove(key);
            }
            count(kind, S_FILE_BAD, 1);
            return false;
        }
    }
    true
}

/// The bytes read back from their pack and checked against their key.
fn restore(kind: Kind, key: &[u8; 32], len: usize, out_at: u32) -> Option<Arc<[u8]>> {
    let t0 = Instant::now();
    let read = find(kind, key).and_then(|(f, at)| read_at(&f, at, len));
    let Some(v) = read else {
        count(kind, S_NO_RESTORE, 1);
        tracing::error!(?kind, "LARP_MEM: bytes let go could not be read back (not in the pack): the reader got none");
        return None;
    };
    if blake3::hash(&v).as_bytes() != key {
        count(kind, S_DIFFER, 1);
        tracing::error!(?kind, len, "LARP_MEM: bytes read back are not the ones let go: the reader got none");
        return None;
    }
    let us = t0.elapsed().as_micros() as u64;
    count(kind, S_RESTORED, 1);
    count(kind, S_RESTORED_BYTES, len as u64);
    count(kind, S_RESTORE_US, us);
    STATS[kind as usize][S_RESTORE_US_MAX].fetch_max(us, Relaxed);
    if out_at != 0 && super::now_s().saturating_sub(out_at) < 30 {
        count(kind, S_WITHIN_30S_BYTES, len as u64);
    }
    if crate::hoststall::frame_thread() {
        count(kind, S_ON_FRAME, 1);
    }
    if !WORKER.get() {
        count(kind, S_OFF_WORKER, 1);
    }
    Some(Arc::from(v))
}
