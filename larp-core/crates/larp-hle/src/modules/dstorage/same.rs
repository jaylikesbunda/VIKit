use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use larp_gpu::mips::Destination;
use super::Request;
use super::store::{FileId, Key};

pub(super) fn key(request: &Request, file: Option<&FileId>) -> Option<Key> {
    static ON: OnceLock<bool> = OnceLock::new();
    file.filter(|_| *ON.get_or_init(|| std::env::var("LARP_DSTORAGE_SAME").is_ok_and(|v| v.trim() == "1")))
        .map(|f| Key::of(f, request))
}

#[derive(Clone, Copy)]
struct Left {
    at: usize,
    hash: Option<[u8; 32]>,
}

static LEFT: Mutex<Option<HashMap<Key, Left>>> = Mutex::new(None);
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const MOST: usize = 1 << 18;

fn hash(at: usize, len: usize) -> [u8; 32] {
    let started = std::time::Instant::now();
    // SAFETY: the destination remains valid until the request completes.
    let hash = *blake3::hash(unsafe { std::slice::from_raw_parts(at as *const u8, len) }).as_bytes();
    COUNTS[4].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
    hash
}

fn place(request: &Request, into: Option<&Destination>) -> Option<(usize, usize)> {
    matches!(into, Some(Destination::Title | Destination::Buffer(_)))
        .then_some((request.destination as usize, request.destination_size as usize))
}

pub(super) fn holds(request: &Request, into: Option<&Destination>, key: &Key) -> bool {
    let Some((at, len)) = place(request, into) else { return false };
    let left = LEFT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(key).copied());
    let Some(left) = left else { return false };
    let Some(want) = left.hash else { return false };
    if left.at != at {
        COUNTS[2].fetch_add(1, Relaxed);
        return false;
    }
    if hash(at, len) != want {
        COUNTS[3].fetch_add(1, Relaxed);
        return false;
    }
    if matches!(into, Some(Destination::Title)) {
        larp_gpu::kernel_write_begins(at, len);
        larp_gpu::kernel_wrote(at, len);
    }
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(len as u64, Relaxed);
    line();
    true
}

pub(super) fn wrote(request: &Request, into: Option<&Destination>, key: Key) {
    let Some((at, len)) = place(request, into) else { return };
    let seen = LEFT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.contains_key(&key));
    let hash = seen.then(|| hash(at, len));
    let mut left = LEFT.lock().unwrap_or_else(|e| e.into_inner());
    let map = left.get_or_insert_with(HashMap::new);
    if map.len() >= MOST && !map.contains_key(&key) {
        map.retain(|_, l| l.hash.is_some());
        if map.len() >= MOST { map.clear(); }
    }
    map.insert(key, Left { at, hash });
}

fn line() {
    static SAID: AtomicU64 = AtomicU64::new(0);
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
    let said = SAID.load(Relaxed);
    if now < said + 10_000 || SAID.compare_exchange(said, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let c = COUNTS.each_ref().map(|n| n.load(Relaxed));
    tracing::info!(
        "dstorage: repeats into unchanged destinations: {} completed ({} MB); {} other destinations, {} changed; hashing {} ms",
        c[0], c[1] >> 20, c[2], c[3], c[4] / 1_000_000
    );
}
