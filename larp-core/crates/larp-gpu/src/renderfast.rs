//! Small render-side CPU fast paths ported from a newer build of this layer
//! (GPL-3.0-or-later; its `draw.rs` heap-table cache, `rt.rs`
//! `fast_trace_flags`), each off by default behind its own switch, with a
//! report mode first.
//!
//! - `LARP_FAST_HEAP_TABLES=report|1` ([`heap_table`], [`heap_table_fill`]):
//!   a draw state's last answer of `State::view_shifts` and
//!   `State::heap_buffers`, keyed by the host list, the bound title heaps and
//!   dropped when heaps are set, answers before the heap lookup. `report`:
//!   the lookups are counted with how many the cache would have answered,
//!   and every one it would have is compared with the lookup's answer; `1`:
//!   it answers, and 1 in 256 of its answers is looked up all the same and
//!   compared. A differing answer is counted (must be zero) and said.
//!   Under `1` the strides table is also kept by the list before the
//!   once-per-list check (the same port's lifetime fix): a second view heap
//!   bound later in a list keeps its table until the list has run.
//! - `LARP_RT_FAST_TRACE=0|1|all` ([`rt_flags`], [`rt_built`]): the ray
//!   tracing structure builds' flags. `0`: the title's (counted); `1`:
//!   `PREFER_FAST_TRACE` in place of `PREFER_FAST_BUILD` on top levels and on
//!   bottom levels built without `ALLOW_UPDATE`; `all`: on every build. At
//!   the prebuild and the build alike, so the sizes the title is told fit.
//!   Same geometry, same picture.
//!
//! Unset, each hook is one cached load.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

// ---- LARP_FAST_HEAP_TABLES ---------------------------------------------------

/// 0 off, 1 `report`, 2 `1`.
pub(crate) fn heap_tables_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_FAST_HEAP_TABLES").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" => 0,
            "report" => 1,
            "1" => 2,
            other => {
                tracing::warn!(value = other, "LARP_FAST_HEAP_TABLES: report or 1; anything else is off");
                0
            }
        };
        if m != 0 {
            tracing::info!(
                "heap tables (LARP_FAST_HEAP_TABLES={}): {}; a line every 5 s and at exit",
                v.trim(),
                if m == 2 {
                    "the draw state's cache answers, 1 in 256 answers compared with the lookup; the strides table kept before the once-per-list check"
                } else {
                    "lookups counted with what the cache would have answered, each such answer compared (report only)"
                }
            );
            crate::stall::on_exit(heap_tables_exit);
        }
        m
    })
}

/// Whether the cache answers (`1`).
pub(crate) fn heap_tables_live() -> bool {
    heap_tables_mode() == 2
}

/// What [`heap_table`] says.
#[derive(Clone, Copy)]
pub(crate) enum Fast {
    /// The switch is off.
    Off,
    /// Look up; the cache's answer (if it has one) to compare with.
    Ask(Option<u64>),
    /// The cache's answer, to be returned.
    Answer(u64),
}

/// A draw state's cache of one table: host list id, the bound title heaps,
/// the table's GPU address (0: none).
pub(crate) type Cached = (u64, [usize; 2], u64);

/// Lookups the slow way; of them, those the cache would have answered or
/// answered under a sample; the cache's answers returned; answers that
/// differed from the lookup (must be zero).
static ASKED: AtomicU64 = AtomicU64::new(0);
static WOULD: AtomicU64 = AtomicU64::new(0);
static ANSWERED: AtomicU64 = AtomicU64::new(0);
static DIFFERED: AtomicU64 = AtomicU64::new(0);
static DIFFERED_RUN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Answers not yet added to [`ANSWERED`]; the sample counter.
    static ANSWERS: Cell<u32> = const { Cell::new(0) };
    static SAMPLE: Cell<u32> = const { Cell::new(0) };
}

/// Before the heap lookup of `State::view_shifts` / `State::heap_buffers`:
/// `cached` is the state's cache of that table, `id` the host list, `heaps`
/// the bound title heaps.
#[inline]
pub(crate) fn heap_table(cached: &Cached, id: u64, heaps: [usize; 2]) -> Fast {
    let mode = heap_tables_mode();
    if mode == 0 {
        return Fast::Off;
    }
    let hit = (cached.0 == id && cached.1 == heaps && cached.2 != 0).then_some(cached.2);
    if mode == 2
        && let Some(gpu) = hit
    {
        let sampled = SAMPLE.with(|s| {
            let n = s.get().wrapping_add(1);
            s.set(n);
            n % 256 == 0
        });
        if !sampled {
            ANSWERS.with(|a| {
                let n = a.get() + 1;
                if n >= 1024 {
                    ANSWERED.fetch_add(u64::from(n), Relaxed);
                    a.set(0);
                    heap_tables_maybe_line();
                } else {
                    a.set(n);
                }
            });
            return Fast::Answer(gpu);
        }
    }
    Fast::Ask(hit)
}

/// After the lookup found the table at `gpu`: compares the cache's answer
/// (if [`heap_table`] had one) and fills the cache.
#[inline]
pub(crate) fn heap_table_fill(slot: &mut Cached, fast: Fast, id: u64, heaps: [usize; 2], gpu: u64) {
    let Fast::Ask(hit) = fast else { return };
    ASKED.fetch_add(1, Relaxed);
    if let Some(cached) = hit {
        WOULD.fetch_add(1, Relaxed);
        if cached != gpu {
            DIFFERED.fetch_add(1, Relaxed);
            if DIFFERED_RUN.fetch_add(1, Relaxed) < 8 {
                tracing::error!(
                    id,
                    cached = format_args!("{cached:#x}"),
                    looked_up = format_args!("{gpu:#x}"),
                    "heap tables (LARP_FAST_HEAP_TABLES): the cache's answer differs from the lookup (must not happen)"
                );
            }
        }
    }
    *slot = (id, heaps, gpu);
    heap_tables_maybe_line();
}

static HT_LINE_MS: AtomicU64 = AtomicU64::new(0);
static HT_LINE_FRAME: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static AT: OnceLock<Instant> = OnceLock::new();
    *AT.get_or_init(Instant::now)
}

fn heap_tables_maybe_line() {
    let now = epoch().elapsed().as_millis() as u64;
    let last = HT_LINE_MS.load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && HT_LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        heap_tables_line("the last 5 s");
    }
}

fn heap_tables_line(when: &str) {
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(HT_LINE_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let asked = ASKED.swap(0, Relaxed);
    let would = WOULD.swap(0, Relaxed);
    let answered = ANSWERED.swap(0, Relaxed);
    let differed = DIFFERED.swap(0, Relaxed);
    tracing::info!(
        "heap tables (LARP_FAST_HEAP_TABLES) per frame, {when} ({frames:.0} frames): lookups {:.1}, of them the cache \
         had the answer {:.1} ({}); answered by the cache {:.1} (counted in steps of 1,024 a thread); answers that \
         differed {differed} (must be 0; {} in the run)",
        asked as f64 / frames,
        would as f64 / frames,
        if heap_tables_live() { "the sampled compares" } else { "would have answered" },
        answered as f64 / frames,
        DIFFERED_RUN.load(Relaxed),
    );
}

fn heap_tables_exit() {
    heap_tables_line("at exit, since the last line");
}

// ---- LARP_RT_FAST_TRACE ------------------------------------------------------

/// None: unset (nothing counted); Some(0) the title's flags, counted;
/// Some(1) top levels and never-refitted bottom levels; Some(2) every build.
fn rt_mode() -> Option<u8> {
    static MODE: OnceLock<Option<u8>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_RT_FAST_TRACE").ok()?;
        let m = match v.trim() {
            "" => return None,
            "0" | "report" => 0,
            "1" => 1,
            "all" | "2" => 2,
            other => {
                tracing::warn!(value = other, "LARP_RT_FAST_TRACE: 0, 1 or all; anything else is unset");
                return None;
            }
        };
        let what = [
            "the title's build flags (builds counted)",
            "PREFER_FAST_TRACE on top levels and on bottom levels built without ALLOW_UPDATE",
            "PREFER_FAST_TRACE on every build",
        ];
        tracing::info!("host ray tracing: LARP_RT_FAST_TRACE={} {}; a line every 5 s and at exit", v.trim(), what[m as usize]);
        crate::stall::on_exit(rt_exit);
        Some(m)
    })
}

const ALLOW_UPDATE: u32 = 0x1;
const PREFER_FAST_TRACE: u32 = 0x4;
const PREFER_FAST_BUILD: u32 = 0x8;
const PERFORM_UPDATE: u32 = 0x20;

/// `flags` (the title's) under `mode`: `PREFER_FAST_TRACE` in place of
/// `PREFER_FAST_BUILD` (the two exclude each other); `ALLOW_UPDATE`,
/// `ALLOW_COMPACTION`, `MINIMIZE_MEMORY` and `PERFORM_UPDATE` as asked. Takes
/// only the level and `ALLOW_UPDATE`, which a structure's build and its
/// updates share, so an update keeps its build's flags.
fn fast_trace_flags(mode: u8, top: bool, flags: u32) -> u32 {
    let on = match mode {
        1 => top || flags & ALLOW_UPDATE == 0,
        2 => true,
        _ => false,
    };
    if on { flags & !PREFER_FAST_BUILD | PREFER_FAST_TRACE } else { flags }
}

/// The flags the host is given for a structure of level `top` the title
/// asked `flags` of (prebuild and build alike).
#[inline]
pub(crate) fn rt_flags(top: bool, flags: u32) -> u32 {
    match rt_mode() {
        None | Some(0) => flags,
        Some(m) => fast_trace_flags(m, top, flags),
    }
}

/// Builds by kind: top full, top update, bottom refittable full, bottom
/// never-refitted full, bottom update; then those whose flags were changed.
static RT_BUILDS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static RT_CHANGED: AtomicU64 = AtomicU64::new(0);
static RT_LINE_MS: AtomicU64 = AtomicU64::new(0);
static RT_LINE_FRAME: AtomicU64 = AtomicU64::new(0);
/// The (level, title flags) pairs said so far (at most 32 said).
static RT_SEEN: std::sync::Mutex<Vec<(bool, u32)>> = std::sync::Mutex::new(Vec::new());

/// A build (or update) of a structure of level `top` with the title's
/// `flags` (as the build takes them), on the host.
pub(crate) fn rt_built(top: bool, flags: u32) {
    let Some(mode) = rt_mode() else { return };
    let update = flags & PERFORM_UPDATE != 0;
    let kind = match (top, update, flags & ALLOW_UPDATE != 0) {
        (true, false, _) => 0,
        (true, true, _) => 1,
        (false, false, true) => 2,
        (false, false, false) => 3,
        (false, true, _) => 4,
    };
    RT_BUILDS[kind].fetch_add(1, Relaxed);
    let host = fast_trace_flags(mode, top, flags);
    if host != flags {
        RT_CHANGED.fetch_add(1, Relaxed);
    }
    {
        let mut seen = RT_SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&(top, flags)) && seen.len() < 32 {
            seen.push((top, flags));
            tracing::info!(
                "host ray tracing (LARP_RT_FAST_TRACE): {} {} with the title's flags {flags:#x} built with {:#x}{}",
                if top { "top level" } else { "bottom level" },
                if update { "update" } else { "build" },
                if mode == 0 { flags } else { host },
                if mode != 0 && host != flags { " (changed)" } else { "" },
            );
        }
    }
    let now = epoch().elapsed().as_millis() as u64;
    let last = RT_LINE_MS.load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && RT_LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        rt_line("the last 5 s");
    }
}

fn rt_line(when: &str) {
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(RT_LINE_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let b = RT_BUILDS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    let changed = RT_CHANGED.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "host ray tracing (LARP_RT_FAST_TRACE={}) per frame, {when} ({frames:.0} frames): builds {:.2} (top levels {:.2} \
         full and {:.2} updates; bottom levels {:.2} full refittable, {:.2} full never refitted, {:.2} updates); built \
         with PREFER_FAST_TRACE by the switch {changed:.2}",
        match rt_mode() {
            Some(1) => "1",
            Some(2) => "all",
            _ => "0",
        },
        b.iter().sum::<f64>(),
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
    );
}

fn rt_exit() {
    rt_line("at exit, since the last line");
}

// ---- LARP_OPT_LIST_REUSE -----------------------------------------------------

/// 0 off, 1 `report`, 2 `1`: `crate::list::recycle` gives back a
/// submission's host lists and draw states under one take of each pool lock
/// instead of one (states) and two (lists) per list.
pub(crate) fn list_reuse_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_OPT_LIST_REUSE").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" => 0,
            "report" => 1,
            "1" => 2,
            other => {
                tracing::warn!(value = other, "LARP_OPT_LIST_REUSE: report or 1; anything else is off");
                0
            }
        };
        if m != 0 {
            tracing::info!(
                "list reuse (LARP_OPT_LIST_REUSE={}): {}; a line every 5 s and at exit",
                v.trim(),
                if m == 2 { "recycling takes the pool locks once per submission" } else { "counted only" }
            );
            crate::stall::on_exit(lists_exit);
        }
        m
    })
}

/// Host lists taken from the idle pool, made new; recycles, lists given
/// back, pool-lock takes made by recycling and what one take per pool would
/// have made.
static LISTS_REUSED: AtomicU64 = AtomicU64::new(0);
static LISTS_MADE: AtomicU64 = AtomicU64::new(0);
static RECYCLES: AtomicU64 = AtomicU64::new(0);
static RECYCLED: AtomicU64 = AtomicU64::new(0);
static RECYCLE_TAKES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LISTS_LINE_MS: AtomicU64 = AtomicU64::new(0);
static LISTS_LINE_FRAME: AtomicU64 = AtomicU64::new(0);

/// A host list was wanted: `reused` from the idle pool, else made.
#[inline]
pub(crate) fn list_taken(reused: bool) {
    if list_reuse_mode() == 0 {
        return;
    }
    (if reused { &LISTS_REUSED } else { &LISTS_MADE }).fetch_add(1, Relaxed);
}

/// A recycle of `lists` lists: `takes` pool-lock takes made, `batched`
/// what one take per pool needs.
pub(crate) fn list_recycled(lists: usize, takes: u64, batched: u64) {
    RECYCLES.fetch_add(1, Relaxed);
    RECYCLED.fetch_add(lists as u64, Relaxed);
    RECYCLE_TAKES[0].fetch_add(takes, Relaxed);
    RECYCLE_TAKES[1].fetch_add(batched, Relaxed);
    let now = epoch().elapsed().as_millis() as u64;
    let last = LISTS_LINE_MS.load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && LISTS_LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        lists_line("the last 5 s");
    }
}

fn lists_line(when: &str) {
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(LISTS_LINE_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let per = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "list reuse (LARP_OPT_LIST_REUSE) per frame, {when} ({frames:.0} frames): host lists reused {:.1}, made new \
         {:.1}; recycles {:.1} giving back {:.1} lists with {:.1} pool-lock takes ({:.1} at one take per pool)",
        per(&LISTS_REUSED),
        per(&LISTS_MADE),
        per(&RECYCLES),
        per(&RECYCLED),
        per(&RECYCLE_TAKES[0]),
        per(&RECYCLE_TAKES[1]),
    );
}

fn lists_exit() {
    lists_line("at exit, since the last line");
}

#[cfg(test)]
mod tests {
    use super::fast_trace_flags;

    // As the newer build's test: ALLOW_UPDATE 0x1, ALLOW_COMPACTION 0x2,
    // PREFER_FAST_TRACE 0x4, PREFER_FAST_BUILD 0x8, MINIMIZE_MEMORY 0x10,
    // PERFORM_UPDATE 0x20.
    #[test]
    fn fast_trace_rewrite() {
        for top in [false, true] {
            assert_eq!(fast_trace_flags(0, top, 0x9), 0x9);
        }
        assert_eq!(fast_trace_flags(1, false, 0x8 | 0x2 | 0x10), 0x4 | 0x2 | 0x10);
        assert_eq!(fast_trace_flags(1, false, 0x8 | 0x1), 0x8 | 0x1);
        assert_eq!(fast_trace_flags(1, false, 0x8 | 0x1 | 0x20), 0x8 | 0x1 | 0x20);
        assert_eq!(fast_trace_flags(1, true, 0x8 | 0x1), 0x4 | 0x1);
        assert_eq!(fast_trace_flags(1, true, 0x8 | 0x1 | 0x20), 0x4 | 0x1 | 0x20);
        assert_eq!(fast_trace_flags(2, false, 0x8 | 0x1 | 0x20), 0x4 | 0x1 | 0x20);
        assert_eq!(fast_trace_flags(2, false, 0x0), 0x4);
        assert_eq!(fast_trace_flags(1, false, 0x4), 0x4);
    }
}
