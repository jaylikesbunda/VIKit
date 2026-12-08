//! Two watches on the layer's writes into title memory (6 Dec 2026), both off
//! by default; unset, every entry point below returns at its first test and
//! nothing is recorded, read or changed.
//!
//! **`LARP_TITLE_WRITES=report`**: a ledger of the layer's own writes into
//! title addresses, by site ([`Site`]): a line every 5 s with the count and
//! bytes of each site since the line before, and a ring of the last 256
//! writes (site, address, length, frame, source line) that the canary dumps
//! when it trips. Sites covered (larp-gpu): the readback landing (whole span
//! and declared ranges), the put-back of what shaders wrote
//! (`crate::shadow`), title copies carried out in title memory
//! (`crate::host::copy_mapped`), bottom-of-pipe value writes (values,
//! timestamps, query answers: `crate::queue::Written::write`), descriptor
//! records written into the title's handles (`crate::descriptor`), the
//! pointer a `Map` returns, the ray-tracing prebuild answer, and the
//! runtime's file and storage reads into title memory (through
//! [`crate::watch::kernel_write_begins`]). Not covered: see the build notes
//! of 6 Dec (the larp-hle kernel and audio out-parameters, start-up feature
//! answers, the pager's writes of its title globals, and anything the card
//! writes straight into memory the title maps).
//!
//! **`LARP_BUCKET_CANARY=report`**: once a frame (at present) the title's
//! phase bucket table (`g_PhaseBucketTables`, image +0x97D_FE58; the walker
//! `Gfx_DrawBucketItems` 0x140139bb0 reads it, see
//! `re\notes\lookup-6dec-draw-bucket-owner.md`) is read with reads that
//! cannot fault, and every draw item's drawable pointer (item +8, items of
//! 0x20 bytes at bucket +0x28, count at bucket +0x24, buckets of 0x30 bytes)
//! is checked to be a plausible user-mode address; new pointers are also
//! checked readable. A bad one is read again (header and item) to rule out
//! the title rebuilding the bucket under the read, then logged with the
//! frame, render buffer, phase, bucket, item, the bad value, the last good
//! value kept for that slot, the ledger's writes by site since the last
//! clean check and the ring entries that cover the item. Between checks every
//! ledger write is also tested against the item arrays seen at the last
//! check (`writes_into_item_arrays`, must be zero). The canary turns on the
//! ledger's ring (not its 5 s line). It never changes title memory, never
//! stops the title. A table not shaped as the note says is counted, its
//! first 8 odd fields described, and the check goes on (7 Dec 2026: it no
//! longer gives up after 600 odd checks in a row); a self-check line at the
//! exit says how many checks read bucket items (FAIL if none).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::Release, Ordering::Acquire};
use std::sync::{LazyLock, Mutex, RwLock};

/// Where a layer write into title memory comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Site {
    /// `crate::copyback::readbacks::land`: the whole span.
    ReadbackLanding = 0,
    /// The same, declared ranges only (`LARP_READBACK_LOCK=1,ranges`).
    ReadbackRanged = 1,
    /// `crate::shadow`: runs the card changed, put back.
    ShaderPutBack = 2,
    /// `crate::host::copy_mapped` into title memory: a title copy done here.
    TitleCopy = 3,
    /// `crate::queue::Written::write`: values, timestamps, query answers.
    BottomOfPipe = 4,
    /// `crate::descriptor`: a view's, sampler's or target view's record.
    Descriptor = 5,
    /// `crate::resource` `map`: the pointer stored at the title's out pointer.
    MapReturn = 6,
    /// A structure answer at a title out pointer (ray-tracing prebuild).
    StructOut = 7,
    /// The runtime's storage read into title memory (larp-hle dstorage).
    StorageRead = 8,
    /// The runtime's file read into title memory (larp-hle files).
    FileRead = 9,
}
const SITES: usize = 10;
const SITE_NAMES: [&str; SITES] = [
    "readback_landing",
    "readback_ranged",
    "shader_put_back",
    "title_copy",
    "bottom_of_pipe",
    "descriptor_record",
    "map_return",
    "structure_out",
    "storage_read",
    "file_read",
];

fn report_switch(name: &str) -> bool {
    match std::env::var(name).as_deref().map(str::trim) {
        Ok("report") => {
            tracing::info!("{name}=report: on (watch only; nothing in title memory is changed)");
            true
        }
        Ok("") | Ok("0") | Err(_) => false,
        Ok(other) => {
            tracing::warn!("{name}={other} is not report; off");
            false
        }
    }
}

/// `LARP_TITLE_WRITES=report`: the 5 s line.
static LINES: LazyLock<bool> = LazyLock::new(|| report_switch("LARP_TITLE_WRITES"));
/// `LARP_BUCKET_CANARY=report`.
static CANARY: LazyLock<bool> = LazyLock::new(|| report_switch("LARP_BUCKET_CANARY"));
/// Either: writes are recorded.
static RECORD: LazyLock<bool> = LazyLock::new(|| *LINES || *CANARY);

/// Whether writes are recorded.
#[inline]
pub(crate) fn on() -> bool {
    *RECORD
}

/// Since the start, by site: writes and bytes.
static COUNT: [[AtomicU64; 2]; SITES] = [const { [const { AtomicU64::new(0) }; 2] }; SITES];

const RING: usize = 256;
struct Slot {
    /// The write's number + 1 once its words are stored (0 while written).
    seq: AtomicU64,
    at: AtomicU64,
    len: AtomicU64,
    /// Frame << 8 | site.
    frame_site: AtomicU64,
    /// `&'static Location` as an address.
    location: AtomicUsize,
}
static SLOTS: [Slot; RING] = [const {
    Slot {
        seq: AtomicU64::new(0),
        at: AtomicU64::new(0),
        len: AtomicU64::new(0),
        frame_site: AtomicU64::new(0),
        location: AtomicUsize::new(0),
    }
}; RING];
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A layer write into title memory `[at, at + len)` from `site`, at the
/// caller's line. Call before or right after the write.
#[track_caller]
#[inline]
pub(crate) fn note(site: Site, at: usize, len: usize) {
    if on() {
        record(site, at, len, std::panic::Location::caller());
    }
}

/// As [`note`], with the source line given (a `#[track_caller]` function's
/// caller).
#[inline]
pub(crate) fn note_from(site: Site, at: usize, len: usize, location: &'static std::panic::Location<'static>) {
    if on() {
        record(site, at, len, location);
    }
}

#[cold]
fn record(site: Site, at: usize, len: usize, location: &'static std::panic::Location<'static>) {
    let s = site as usize;
    COUNT[s][0].fetch_add(1, Relaxed);
    COUNT[s][1].fetch_add(len as u64, Relaxed);
    let n = NEXT.fetch_add(1, Relaxed);
    let slot = &SLOTS[(n % RING as u64) as usize];
    slot.seq.store(0, Relaxed);
    slot.at.store(at as u64, Relaxed);
    slot.len.store(len as u64, Relaxed);
    slot.frame_site.store(crate::frame::current() << 8 | s as u64, Relaxed);
    slot.location.store(std::ptr::from_ref(location) as usize, Relaxed);
    slot.seq.store(n + 1, Release);
    if *CANARY {
        canary::layer_write(site, at, len, location);
    }
}

/// One ring entry, as read (entries being written are skipped).
struct Entry {
    seq: u64,
    at: u64,
    len: u64,
    frame: u64,
    site: usize,
    location: &'static std::panic::Location<'static>,
}

/// The ring, oldest first.
fn ring() -> Vec<Entry> {
    let mut out = Vec::with_capacity(RING);
    for slot in &SLOTS {
        let seq = slot.seq.load(Acquire);
        let location = slot.location.load(Relaxed);
        if seq == 0 || location == 0 {
            continue;
        }
        let fs = slot.frame_site.load(Relaxed);
        out.push(Entry {
            seq,
            at: slot.at.load(Relaxed),
            len: slot.len.load(Relaxed),
            frame: fs >> 8,
            site: (fs & 0xff) as usize % SITES,
            // SAFETY: stored from a `&'static Location`.
            location: unsafe { &*(location as *const std::panic::Location<'static>) },
        });
    }
    out.sort_by_key(|e| e.seq);
    out
}

fn counts() -> [[u64; 2]; SITES] {
    std::array::from_fn(|s| [COUNT[s][0].load(Relaxed), COUNT[s][1].load(Relaxed)])
}

fn by_site(now: &[[u64; 2]; SITES], before: &[[u64; 2]; SITES]) -> String {
    let mut text = String::new();
    for s in 0..SITES {
        let (n, b) = (now[s][0] - before[s][0], now[s][1] - before[s][1]);
        if n > 0 {
            if !text.is_empty() {
                text.push_str(", ");
            }
            text.push_str(&format!("{} {n} ({} KB)", SITE_NAMES[s], b.div_ceil(1024)));
        }
    }
    if text.is_empty() { "none".to_owned() } else { text }
}

/// At each present (`crate::host`): the ledger's 5 s line, the canary's
/// check, and the alias pool's report line (`crate::poolheap`).
pub(crate) fn frame() {
    crate::poolheap::line();
    if *LINES {
        static LAST: Mutex<Option<(std::time::Instant, [[u64; 2]; SITES])>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let c = counts();
        let said = match last.as_ref() {
            None => true,
            Some((at, before)) if now.duration_since(*at).as_secs() >= 5 => {
                tracing::info!(
                    "title writes (LARP_TITLE_WRITES) by the layer, last {:.1} s, writes (KB) by site: {}",
                    now.duration_since(*at).as_secs_f64(),
                    by_site(&c, before)
                );
                true
            }
            Some(_) => false,
        };
        if said {
            *last = Some((now, c));
        }
    }
    if *CANARY {
        canary::check();
    }
}

/// `LARP_BUCKET_CANARY`: arms the check on the title at `base`, when the hook
/// tables know the build (`known`). Call before the title runs.
pub fn canary_install(base: usize, known: bool) {
    if !*CANARY {
        return;
    }
    if !known {
        tracing::warn!("bucket canary: the build is not one the hook tables know; the canary stays off");
        return;
    }
    canary::TABLE.store(base + canary::TABLE_RVA, Relaxed);
    crate::stall::on_exit(canary::at_exit);
    tracing::info!(
        table = format_args!("{:#x}", base + canary::TABLE_RVA),
        "bucket canary (LARP_BUCKET_CANARY=report): the title's draw-bucket items checked once a frame; a line every 20 s"
    );
}

mod canary {
    use super::*;

    pub(super) const TABLE_RVA: usize = 0x97D_FE58;
    /// One block per render buffer.
    const BLOCK: usize = 0x548;
    const PHASE_COUNT: usize = 0x204;
    const PHASES: usize = 0x208;
    const PHASE_SIZE: usize = 0x18;
    const MOST_PHASES: usize = (BLOCK - PHASES) / PHASE_SIZE;
    const BUCKET_SIZE: usize = 0x30;
    const MOST_BUCKETS: u32 = 1024;
    const ITEM_SIZE: usize = 0x20;
    const MOST_ITEMS: u32 = 1 << 16;
    /// Items read in one check, at most (2 MB).
    const MOST_READ: usize = 1 << 16;

    pub(super) static TABLE: AtomicUsize = AtomicUsize::new(0);

    const SCANS: usize = 0;
    const BUCKETS: usize = 1;
    const ITEMS: usize = 2;
    const NULLS: usize = 3;
    const ODD: usize = 4;
    const BAD: usize = 5;
    const BAD_AGAIN: usize = 6;
    const GONE_ON_SECOND_READ: usize = 7;
    const INTO_ITEMS: usize = 8;
    const SCAN_US: usize = 9;
    const UNREADABLE: usize = 10;
    const CAPPED: usize = 11;
    /// Checks that read at least one bucket's items (the self-check's
    /// count), and the longest run of checks in a row that found the
    /// table's shape wrong with no bucket read.
    const WITH_ITEMS: usize = 12;
    const ODD_RUN_MOST: usize = 13;
    const N: usize = 14;
    /// Odd shapes described so far (the first 8).
    static ODD_SAID: AtomicU64 = AtomicU64::new(0);

    /// A field of the table not shaped as the note says: counted, the first
    /// 8 described (7 Dec 2026: the canary of the first flight stopped
    /// itself after 15 s and never said which field).
    fn odd(what: &str, rb: usize, phase: usize, bucket: usize, value: u64) {
        C[ODD].fetch_add(1, Relaxed);
        if ODD_SAID.fetch_add(1, Relaxed) < 8 {
            tracing::warn!(
                "bucket canary: the table's shape is not as the note says (counted; the canary goes on): {what} = {value:#x}                  (render buffer {rb}, phase {phase}, bucket {bucket}), frame {}",
                crate::frame::current()
            );
        }
    }

    /// At the exit: the self-check line.
    pub(super) fn at_exit() {
        if TABLE.load(Relaxed) == 0 {
            return;
        }
        let c: [u64; N] = std::array::from_fn(|i| C[i].load(Relaxed));
        let fail = c[WITH_ITEMS] == 0 || c[BAD] > 0 || c[INTO_ITEMS] > 0;
        let text = format!(
            "bucket canary self-check (LARP_BUCKET_CANARY): exercised: {} checks with bucket items of {} checks ({} items)              - {}; must be zero: bucket_items_bad_pointer {}, writes_into_item_arrays {}; table_shape_odd {} (longest run              with no bucket read {})",
            c[WITH_ITEMS],
            c[SCANS],
            c[ITEMS],
            if c[WITH_ITEMS] == 0 {
                "FAIL (no bucket item was checked)"
            } else if fail {
                "FAIL (a must-be-zero counter is not zero)"
            } else {
                "pass"
            },
            c[BAD],
            c[INTO_ITEMS],
            c[ODD],
            c[ODD_RUN_MOST],
        );
        if fail {
            tracing::warn!("{text}");
        } else {
            tracing::info!("{text}");
        }
    }
    static C: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

    /// The item arrays seen at the last check: (start, end, render buffer
    /// << 24 | phase << 16 | bucket), by start.
    static ARRAYS: RwLock<Vec<(usize, usize, u32)>> = RwLock::new(Vec::new());

    struct State {
        /// The last good drawable pointer of each item slot, by (render
        /// buffer, phase, bucket).
        good: HashMap<(u8, u8, u16), Vec<u64>>,
        /// Bad items said already (item address, value).
        said: HashSet<(usize, u64)>,
        /// 64 KiB pages a drawable pointer was found readable in.
        readable: HashSet<u64>,
        /// The ledger's counts at the last clean check.
        clean: [[u64; 2]; SITES],
        /// Checks in a row that found the table's shape wrong.
        odd_in_a_row: u32,
        ring_dumped: bool,
        line: Option<std::time::Instant>,
    }
    static STATE: Mutex<Option<State>> = Mutex::new(None);

    fn read_u32(at: usize) -> Option<u32> {
        let mut b = [0u8; 4];
        crate::host::read_title(at as *const u8, &mut b).then(|| u32::from_le_bytes(b))
    }

    fn read_u64(at: usize) -> Option<u64> {
        let mut b = [0u8; 8];
        crate::host::read_title(at as *const u8, &mut b).then(|| u64::from_le_bytes(b))
    }

    fn read(at: usize, len: usize, into: &mut Vec<u8>) -> bool {
        into.resize(len, 0);
        crate::host::read_title(at as *const u8, into)
    }

    fn plausible(v: u64) -> bool {
        (0x1_0000..0x8000_0000_0000).contains(&v)
    }

    fn word(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
    }

    fn half(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
    }

    /// A ledger write `[at, at + len)`: does it land in an item array seen
    /// at the last check?
    pub(super) fn layer_write(site: Site, at: usize, len: usize, location: &'static std::panic::Location<'static>) {
        let end = at.saturating_add(len.max(1));
        let arrays = ARRAYS.read().unwrap_or_else(|e| e.into_inner());
        let first = arrays.partition_point(|a| a.1 <= at);
        let Some(&(from, to, which)) = arrays.get(first).filter(|a| a.0 < end) else { return };
        drop(arrays);
        let n = C[INTO_ITEMS].fetch_add(1, Relaxed);
        if n < 8 {
            tracing::warn!(
                "bucket canary: a layer write into title memory landed in a draw-bucket item array (must be zero): site {} \
                 at {}:{}, write {at:#x}+{len:#x}, frame {}; item array {from:#x}..{to:#x} of render buffer {}, phase {}, \
                 bucket {}, first item touched {}",
                SITE_NAMES[site as usize],
                location.file(),
                location.line(),
                crate::frame::current(),
                which >> 24,
                (which >> 16) & 0xff,
                which & 0xffff,
                at.saturating_sub(from) / ITEM_SIZE,
            );
        }
    }

    /// The check, once a frame.
    pub(super) fn check() {
        let table = TABLE.load(Relaxed);
        if table == 0 {
            return;
        }
        let odd_at = odd;
        let started = std::time::Instant::now();
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let s = g.get_or_insert_with(|| State {
            good: HashMap::new(),
            said: HashSet::new(),
            readable: HashSet::new(),
            clean: counts(),
            odd_in_a_row: 0,
            ring_dumped: false,
            line: None,
        });
        let frame = crate::frame::current();
        let mut arrays: Vec<(usize, usize, u32)> = Vec::new();
        let mut buf = Vec::new();
        let mut buckets_buf = Vec::new();
        let mut phases_buf = Vec::new();
        let mut read_items = 0usize;
        let mut odd = false;
        let mut bad_here = false;
        let mut any_bucket = false;
        let mut trips: Vec<Trip> = Vec::new();
        'all: for rb in 0..2usize {
            let block = table + rb * BLOCK;
            let Some(phases) = read_u32(block + PHASE_COUNT) else {
                C[UNREADABLE].fetch_add(1, Relaxed);
                continue;
            };
            let phases = phases as usize;
            if phases > MOST_PHASES {
                odd = true;
                odd_at("phase count", rb, 0, 0, phases as u64);
                continue;
            }
            if phases == 0 || !read(block + PHASES, phases * PHASE_SIZE, &mut phases_buf) {
                continue;
            }
            for p in 0..phases {
                let entry = &phases_buf[p * PHASE_SIZE..(p + 1) * PHASE_SIZE];
                let (n_buckets, bucket_array) = (half(entry, 4), word(entry, 8) as usize);
                if n_buckets == 0 || bucket_array == 0 {
                    continue;
                }
                if n_buckets > MOST_BUCKETS || !plausible(bucket_array as u64) {
                    odd = true;
                    if n_buckets > MOST_BUCKETS {
                        odd_at("bucket count", rb, p, 0, u64::from(n_buckets));
                    } else {
                        odd_at("bucket array", rb, p, 0, bucket_array as u64);
                    }
                    continue;
                }
                if !read(bucket_array, n_buckets as usize * BUCKET_SIZE, &mut buckets_buf) {
                    C[UNREADABLE].fetch_add(1, Relaxed);
                    continue;
                }
                for b in 0..n_buckets as usize {
                    let bucket = &buckets_buf[b * BUCKET_SIZE..(b + 1) * BUCKET_SIZE];
                    let (n, items) = (half(bucket, 0x24), word(bucket, 0x28) as usize);
                    if n == 0 || items == 0 {
                        continue;
                    }
                    if n > MOST_ITEMS || !plausible(items as u64) {
                        odd = true;
                        if n > MOST_ITEMS {
                            odd_at("item count", rb, p, b, u64::from(n));
                        } else {
                            odd_at("item array", rb, p, b, items as u64);
                        }
                        continue;
                    }
                    if read_items + n as usize > MOST_READ {
                        C[CAPPED].fetch_add(1, Relaxed);
                        break 'all;
                    }
                    if !read(items, n as usize * ITEM_SIZE, &mut buf) {
                        C[UNREADABLE].fetch_add(1, Relaxed);
                        continue;
                    }
                    any_bucket = true;
                    read_items += n as usize;
                    C[BUCKETS].fetch_add(1, Relaxed);
                    C[ITEMS].fetch_add(u64::from(n), Relaxed);
                    let which = (rb as u32) << 24 | (p as u32) << 16 | b as u32;
                    arrays.push((items, items + n as usize * ITEM_SIZE, which));
                    let good = s.good.entry((rb as u8, p as u8, b as u16)).or_default();
                    if good.len() < n as usize {
                        good.resize(n as usize, 0);
                    }
                    for i in 0..n as usize {
                        let v = word(&buf, i * ITEM_SIZE + 8);
                        if v == 0 {
                            C[NULLS].fetch_add(1, Relaxed);
                            continue;
                        }
                        // Readable: asked once per 64 KiB page seen.
                        let fine = plausible(v)
                            && (good[i] == v
                                || s.readable.contains(&(v >> 16))
                                || (read_u64(v as usize).is_some() && s.readable.insert(v >> 16)));
                        if fine {
                            good[i] = v;
                            continue;
                        }
                        // Read again: the title may have rebuilt the bucket
                        // under the first read.
                        let header = (read_u32(bucket_array + b * BUCKET_SIZE + 0x24), read_u64(bucket_array + b * BUCKET_SIZE + 0x28));
                        let again = read_u64(items + i * ITEM_SIZE + 8);
                        if header != (Some(n), Some(items as u64)) || again != Some(v) {
                            C[GONE_ON_SECOND_READ].fetch_add(1, Relaxed);
                            continue;
                        }
                        bad_here = true;
                        let item_at = items + i * ITEM_SIZE;
                        if !s.said.insert((item_at, v)) {
                            C[BAD_AGAIN].fetch_add(1, Relaxed);
                            continue;
                        }
                        let k = C[BAD].fetch_add(1, Relaxed);
                        if k < 8 {
                            let previous = (good[i] != 0).then(|| format!("{:#x}", good[i])).unwrap_or_else(|| "none kept".to_owned());
                            let mut item = [0u8; ITEM_SIZE];
                            item.copy_from_slice(&buf[i * ITEM_SIZE..(i + 1) * ITEM_SIZE]);
                            trips.push(Trip { rb, p, b, n_buckets, i, n, items, item, v, previous });
                        }
                    }
                }
            }
        }
        for t in &trips {
            trip(t, frame, s);
        }
        arrays.sort_unstable_by_key(|a| a.0);
        *ARRAYS.write().unwrap_or_else(|e| e.into_inner()) = arrays;
        C[SCANS].fetch_add(1, Relaxed);
        // (Never stops: the first flight's canary gave up after 600 odd
        // checks in a row, 15 s into the loading screens, and checked
        // nothing for the rest of the flight. The run is counted instead.)
        if any_bucket {
            C[WITH_ITEMS].fetch_add(1, Relaxed);
        }
        if odd && !any_bucket {
            s.odd_in_a_row += 1;
            C[ODD_RUN_MOST].fetch_max(u64::from(s.odd_in_a_row), Relaxed);
        } else {
            s.odd_in_a_row = 0;
        }
        if !bad_here {
            s.clean = counts();
        }
        C[SCAN_US].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
        let now = std::time::Instant::now();
        match s.line {
            None => s.line = Some(now),
            Some(at) if now.duration_since(at).as_secs() >= 20 => {
                s.line = Some(now);
                let c: [u64; N] = std::array::from_fn(|i| C[i].load(Relaxed));
                tracing::info!(
                    checks = c[SCANS],
                    checks_with_items = c[WITH_ITEMS],
                    odd_run_longest = c[ODD_RUN_MOST],
                    buckets_checked = c[BUCKETS],
                    items_checked = c[ITEMS],
                    null_items = c[NULLS],
                    bucket_items_bad_pointer = c[BAD],
                    bad_seen_again = c[BAD_AGAIN],
                    cleared_on_second_read = c[GONE_ON_SECOND_READ],
                    writes_into_item_arrays = c[INTO_ITEMS],
                    table_shape_odd = c[ODD],
                    unreadable = c[UNREADABLE],
                    checks_capped = c[CAPPED],
                    us_per_check = c[SCAN_US] / c[SCANS].max(1),
                    "bucket canary (LARP_BUCKET_CANARY) since the start: bucket_items_bad_pointer and writes_into_item_arrays \
                     must be zero"
                );
            }
            Some(_) => {}
        }
    }

    /// A bad item found by a check, said after it.
    struct Trip {
        rb: usize,
        p: usize,
        b: usize,
        n_buckets: u32,
        i: usize,
        n: u32,
        items: usize,
        item: [u8; ITEM_SIZE],
        v: u64,
        previous: String,
    }

    fn trip(t: &Trip, frame: u64, s: &mut State) {
        let Trip { rb, p, b, n_buckets, i, n, items, ref item, v, ref previous } = *t;
        let item_at = items + i * ITEM_SIZE;
        let [lo, hi] = [v as u32, (v >> 32) as u32].map(f32::from_bits);
        let hex: String = item.iter().map(|b| format!("{b:02x}")).collect();
        let entries = ring();
        let covering: Vec<String> = entries
            .iter()
            .filter(|e| e.at < (item_at + ITEM_SIZE) as u64 && e.at + e.len.max(1) > item_at as u64)
            .map(|e| {
                format!(
                    "{} {:#x}+{:#x} frame {} at {}:{}",
                    SITE_NAMES[e.site],
                    e.at,
                    e.len,
                    e.frame,
                    e.location.file(),
                    e.location.line()
                )
            })
            .collect();
        tracing::warn!(
            "bucket canary: a draw item's drawable pointer is not plausible (the title keeps running): frame {frame}, render \
             buffer {rb}, phase {p}, bucket {b} of {n_buckets}, item {i} of {n}, item at {item_at:#x} (array {items:#x}), \
             value {v:#x} (as two f32 {lo} {hi}; as f64 {}), previous good value {previous}, item bytes {hex}; layer writes \
             into title memory since the last clean check: {}; of the last {} ledger writes, {} cover the item: {}",
            f64::from_bits(v),
            by_site(&counts(), &s.clean),
            entries.len(),
            covering.len(),
            if covering.is_empty() { "none".to_owned() } else { covering.join("; ") },
        );
        if !s.ring_dumped {
            s.ring_dumped = true;
            for (k, e) in entries.iter().enumerate() {
                tracing::warn!(
                    "bucket canary: ledger ring {k}: {} {:#x}+{:#x} frame {} at {}:{}",
                    SITE_NAMES[e.site],
                    e.at,
                    e.len,
                    e.frame,
                    e.location.file(),
                    e.location.line()
                );
            }
        }
    }
}
