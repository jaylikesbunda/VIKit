//! `LARP_VIEW_PADDING=report|verify|1` (off by default; read once): the
//! padding and undefined words of a placed view's description zeroed before
//! its shape is named (`super::shape_of`).
//!
//! Idea credit: the public fork "larp-dilih" 1.2 (DropItLikeItsHot, commit
//! 48e671e, GPL-3.0-or-later), `LARP_PLACED_PADDING` / `canonical_placed`
//! in its descriptor.rs, which zeroes view word 3 of shader views, word 9 of
//! buffer views and resource words 1 and 13. This is our own version, with
//! the undefined words worked out for every view dimension.
//!
//! The title leaves stack garbage in words no consumer reads, so two views
//! that are the same view can be two shapes, each a shape number for the
//! run (RESEARCH-OTHER-FORK-7DEC.md item 1). Zeroed here, and only here:
//!
//! - the resource description (14 words, D3D12's resource description):
//!   words 1 (after the dimension, before the 8-byte alignment) and 13 (the
//!   tail); `crate::resource::placed_desc_key`, which the texture registry
//!   and the placed textures already key by.
//! - the view description, words 0-9 (D3D12's 40-byte shader or unordered
//!   access view description, which `host::srv_desc` / `uav_desc` hand to
//!   the host as they are), by the view dimension in word 1:
//!   - shader views: word 3 always (padding before the 8-byte union at
//!     word 4); then the union words the dimension does not define:
//!     buffer (1) 9; 1D (2) 7-9; 1D array (3) 9; 2D (4) 8-9; 2D array (5)
//!     none; 2D MS (6) 5-9 (word 4, its unused field, kept); 2D MS array (7)
//!     6-9; 3D (8) 7-9; cube (9) 7-9; cube array (10) 9; ray-tracing
//!     structure (11) 6-9; any other dimension: none beyond word 3.
//!   - unordered views (union at word 2): buffer (1) 9; 1D (2) 3-9; 1D array
//!     (3) 5-9; 2D (4) 4-9; 2D array (5) 6-9; 2D MS (6) 3-9 (word 2 kept);
//!     2D MS array (7) 4-9; 3D (8) 5-9; any other: none.
//!   - words 10-11 are the address (not in the shape); words 12-15 are the
//!     console's own and are NOT touched (the report says whether they carry
//!     noise too, as information only).
//!
//! Modes:
//! - `report`: shapes as today; at each new shape: whether its words differ
//!   from the cleaned ones (which words: a mask), and whether its cleaned key
//!   was already seen (a shape `1` would not have made).
//! - `verify`: as report, and for each new shape with noise the layer's own
//!   readers of the view are asked of both the raw and the cleaned view (the
//!   buffer range a buffer view reads; the first level a texture shader view
//!   shows). MUST BE ZERO: answers that differ.
//! - `1`: the cleaned words are the shape (and so the view the shape names
//!   from then on: zeros where the title left noise).
//!
//! Counters: a line every 5 s and at exit.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::Shape;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Off,
    Report,
    Verify,
    On,
}

pub(super) fn mode() -> Mode {
    static M: OnceLock<Mode> = OnceLock::new();
    *M.get_or_init(|| {
        let v = std::env::var("LARP_VIEW_PADDING").unwrap_or_default().trim().to_ascii_lowercase();
        let mode = match v.as_str() {
            "" | "0" | "off" => Mode::Off,
            "report" => Mode::Report,
            "verify" => Mode::Verify,
            "1" | "on" => Mode::On,
            other => {
                tracing::warn!(value = other, "LARP_VIEW_PADDING: report, verify or 1; anything else is off");
                Mode::Off
            }
        };
        if mode != Mode::Off {
            tracing::info!(
                "LARP_VIEW_PADDING={v}: placed views' padding and undefined words (resource words 1, 13; view words \
                 by dimension, never 10-15) {}; a line every 5 s and at exit",
                if mode == Mode::On { "zeroed before the shape is named" } else { "measured, shapes as today" }
            );
            crate::stall::on_exit(|| line(true));
            let spawned = std::thread::Builder::new().name("larp-viewpad-report".into()).spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(5));
                    line(false);
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "LARP_VIEW_PADDING: the report thread was not started (line at exit only)");
            }
        }
        mode
    })
}

/// The view words (0-9) the description does not define for a view of
/// dimension `dimension`, as a mask (module comment).
fn undefined(unordered: bool, dimension: u32) -> u16 {
    const fn span(from: u32, to: u32) -> u16 {
        let mut m = 0u16;
        let mut i = from;
        while i <= to {
            m |= 1 << i;
            i += 1;
        }
        m
    }
    if unordered {
        match dimension {
            1 => span(9, 9),
            2 => span(3, 9),
            3 => span(5, 9),
            4 => span(4, 9),
            5 => span(6, 9),
            6 => span(3, 9),
            7 => span(4, 9),
            8 => span(5, 9),
            _ => 0,
        }
    } else {
        span(3, 3)
            | match dimension {
                1 => span(9, 9),
                2 => span(7, 9),
                3 => span(9, 9),
                4 => span(8, 9),
                6 => span(5, 9),
                7 => span(6, 9),
                8 | 9 => span(7, 9),
                10 => span(9, 9),
                11 => span(6, 9),
                _ => 0,
            }
    }
}

/// `resource` and `desc` with their padding and undefined words zeroed.
pub(super) fn clean(unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> ([u32; 14], [u32; 16]) {
    let mask = undefined(unordered, desc[1]);
    let mut d = *desc;
    for (i, w) in d.iter_mut().enumerate().take(10) {
        if mask & (1 << i) != 0 {
            *w = 0;
        }
    }
    (crate::resource::placed_desc_key(resource), d)
}

/// The shape of cleaned words (`super::shape_of`'s layout).
fn clean_shape(shape: &Shape) -> Shape {
    let (unordered, resource, rest) = *shape;
    let mut desc = [0u32; 16];
    desc[..10].copy_from_slice(&rest[..10]);
    desc[12..].copy_from_slice(&rest[10..]);
    let (r, d) = clean(unordered, &resource, &desc);
    let mut out = [0u32; 14];
    out[..10].copy_from_slice(&d[..10]);
    out[10..].copy_from_slice(&d[12..]);
    (unordered, r, out)
}

// ------------------------------------------------------------- the counters

#[derive(Clone, Copy)]
#[repr(usize)]
enum C {
    NewShapes,
    Noisy,
    WouldMatch,
    WouldMatchHigh,
    Checked,
    Differ,
    Cleaned,
    SetsCleared,
}
const N: usize = 8;
static CN: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Which words carried noise: view words 0-15 in the low 16 bits, resource
/// words 1 and 13 in bits 17 and 29 (16 + the word); window and total.
static MASK_N: AtomicU64 = AtomicU64::new(0);
static MASK_T: AtomicU64 = AtomicU64::new(0);

fn add(c: C, n: u64) {
    CN[c as usize].fetch_add(n, Relaxed);
    CT[c as usize].fetch_add(n, Relaxed);
}

/// Cleaned keys seen (hashes): with words 12-15 as they are, and also
/// zeroed (information only). Cleared at [`MOST_KEPT`].
struct Seen {
    clean: HashSet<u64>,
    high: HashSet<u64>,
}
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
const MOST_KEPT: usize = 1 << 22;

thread_local! {
    /// (`1`) Views whose words were cleaned, not yet added (flushed every 1024).
    static CLEANED: Cell<u32> = const { Cell::new(0) };
}

/// (`1`, every placed view named) The view's words differed from the
/// cleaned ones.
pub(super) fn cleaned_one() {
    CLEANED.with(|c| {
        let n = c.get() + 1;
        if n >= 1024 {
            add(C::Cleaned, u64::from(n));
            c.set(0);
        } else {
            c.set(n);
        }
    });
}

/// A shape got its number now (any mode on; no lock of the views held).
pub(super) fn new_shape(shape: &Shape, address: u64) {
    add(C::NewShapes, 1);
    let cleaned = clean_shape(shape);
    let noisy = cleaned != *shape;
    let mut high = cleaned;
    high.2[10..].fill(0);
    if noisy {
        add(C::Noisy, 1);
        let mut m = 0u64;
        for i in 0..10 {
            if shape.2[i] != cleaned.2[i] {
                m |= 1 << i;
            }
        }
        for i in [1usize, 13] {
            if shape.1[i] != cleaned.1[i] {
                m |= 1 << (16 + i);
            }
        }
        MASK_N.fetch_or(m, Relaxed);
        MASK_T.fetch_or(m, Relaxed);
    }
    let (hc, hh) = (super::shape_hash(&cleaned), super::shape_hash(&high));
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let s = seen.get_or_insert_with(|| Seen { clean: HashSet::new(), high: HashSet::new() });
        if s.clean.len() >= MOST_KEPT {
            s.clean.clear();
            s.high.clear();
            add(C::SetsCleared, 1);
        }
        if !s.clean.insert(hc) {
            add(C::WouldMatch, 1);
        }
        if !s.high.insert(hh) {
            add(C::WouldMatchHigh, 1);
        }
    }
    if mode() == Mode::Verify && noisy {
        verify(shape, &cleaned, address);
    }
}

/// (`verify`) The layer's readers of the view, asked of both.
fn verify(raw: &Shape, cleaned: &Shape, address: u64) {
    let view = |s: &Shape| {
        let mut desc = [0u32; 16];
        desc[..10].copy_from_slice(&s.2[..10]);
        // (A placed address: the same for both; the range is what differs.)
        let at = if address == 0 { 0x1_0000_0000 } else { address };
        (desc[10], desc[11]) = (at as u32, (at >> 32) as u32);
        desc[12..].copy_from_slice(&s.2[10..]);
        super::View::Placed(s.0, s.1, desc)
    };
    let (a, b) = (view(raw), view(cleaned));
    add(C::Checked, 1);
    let mut differ = super::host::buffer_range(&a) != super::host::buffer_range(&b);
    if !raw.0 {
        differ |= crate::resource::first_mip(&raw.2[..10]) != crate::resource::first_mip(&cleaned.2[..10]);
    }
    if differ {
        let n = CT[C::Differ as usize].load(Relaxed);
        add(C::Differ, 1);
        if n < 16 {
            tracing::error!(
                "LARP_VIEW_PADDING=verify: a view's reading differs once cleaned (must be zero): unordered {}, \
                 resource {:08x?}, view {:08x?}",
                raw.0,
                raw.1,
                raw.2
            );
        }
    }
}

fn line(exit: bool) {
    let c: [u64; N] = if exit { CT.each_ref().map(|a| a.load(Relaxed)) } else { CN.each_ref().map(|a| a.swap(0, Relaxed)) };
    let mask = if exit { MASK_T.load(Relaxed) } else { MASK_N.swap(0, Relaxed) };
    static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
    let now = crate::frame::current();
    let frames = if exit { now.max(1) } else { now.saturating_sub(LAST_FRAME.swap(now, Relaxed)).max(1) };
    let g = |x: C| c[x as usize];
    let per = |x: C| g(x) as f64 / frames as f64;
    let words: Vec<String> = (0..16)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("v{i}"))
        .chain([1u32, 13].into_iter().filter(|i| mask & (1 << (16 + i)) != 0).map(|i| format!("r{i}")))
        .collect();
    tracing::info!(
        "view padding (LARP_VIEW_PADDING={}) {}: {} frames; new shapes {} ({:.2} a frame), of them with noise in \
         padding/undefined words {} ({:.2} a frame; words {}), whose cleaned key was seen already {} ({:.2} a frame: \
         shapes `1` would not make); also with words 12-15 zeroed (information only, never done) {}; views cleaned \
         (`1`) {}; seen-sets cleared {}; verify: checked {}, readings differing {} (must be zero)",
        match mode() {
            Mode::On => "1",
            Mode::Verify => "verify",
            _ => "report",
        },
        if exit { "at exit, the whole run" } else { "the last 5 s" },
        frames,
        g(C::NewShapes),
        per(C::NewShapes),
        g(C::Noisy),
        per(C::Noisy),
        if words.is_empty() { "none".to_owned() } else { words.join(" ") },
        g(C::WouldMatch),
        per(C::WouldMatch),
        g(C::WouldMatchHigh),
        g(C::Cleaned),
        g(C::SetsCleared),
        g(C::Checked),
        g(C::Differ),
    );
}
