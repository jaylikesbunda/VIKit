//! `LARP_BUS_ACCOUNT=report`: what crosses the bus between the PC and the
//! card, by path, in megabytes a frame. Report only: nothing it counts
//! changes what runs, and with the switch unset every hook is one relaxed
//! load of a flag that is set once.
//!
//! The paths, each counted where the layer moves the bytes:
//!
//! - (a) CPU-pushed uploads through staging (upload memory in the PC's
//!   memory) that a copy on the card pulls over: the copy queue's copies
//!   by class (the fed graphics heap, buffer objects, taken buffers,
//!   pieces: `Host::copy_send`, counted once a copy is sent, after copies
//!   another one covers are dropped); texture uploads (the texture events'
//!   drains, the mip handles' uploads, uploads into texture objects: the
//!   bytes of each placed footprint); big copies' card sides sent up from
//!   their PC side (`Host::card_before`); and other uploads (read-back
//!   objects' bytes up, list upload buffers).
//! - (b) CPU writes into card memory the CPU maps (a GPU upload heap): the
//!   refreshes of copies placed there (mapped windows outside buffers,
//!   `Shadow::bus_place` "mapped"), batched or not, by the bytes the
//!   refresh copied; and the lists' scratch memory (constants filled at
//!   submission, tables, made rectangles), which is in such memory where
//!   the host allows and in upload memory the card reads otherwise: either
//!   way its bytes cross once.
//! - (c) title buffers' copies in the PC's memory (`Shadow::bus_place`
//!   "pcb": under 1 MiB, the copies `LARP_PLACE_LINE` does not count) that
//!   a draw or dispatch binds this frame: each copy's bytes once per frame
//!   per class of binding (vertex or index buffer; constants; views and
//!   root views shaders read or write), and once per frame over all
//!   classes (the column). What the card actually loads of them is not
//!   seen; this is the bound bytes, an upper bound of a frame's first
//!   reads. Windows outside buffers in the PC's memory ("pcw") are counted
//!   apart the same way; copies the card itself makes out of PC-memory
//!   copies (fills taken to the card, constants copied to the card) apart
//!   too.
//! - (d) card to PC: big copies' pieces fetched after a submission
//!   (`Host::card_back`, the relay), read-back objects' copies behind their
//!   lists, and the CPU's reads of mapped card memory.
//! - (e) for contrast, copies on the card that do not cross the bus:
//!   copies between card copies, title copies made on the card, the steps'
//!   copies moved to the card.
//!
//! Output: a line every five seconds with the frame-rate line, a line at
//! the exit over the whole run, and with `LARP_BENCH_CSV` eight columns at
//! the end of each row of frames.csv ([`HEADER`]).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// Whether the account is on (`LARP_BUS_ACCOUNT=report`, or `1`).
#[inline(always)]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_BUS_ACCOUNT").is_ok_and(|v| matches!(v.trim(), "report" | "1"));
        if on {
            tracing::info!(
                "LARP_BUS_ACCOUNT=report: bytes over the bus counted by path (report only; a line every 5 s, one at \
                 exit, and columns {} at the end of frames.csv)",
                HEADER.trim_start_matches(',')
            );
        }
        on
    })
}

// The counters' places.
const A_HEAP: usize = 0;
const A_OBJECT: usize = 1;
const A_TAKEN: usize = 2;
const A_PIECES: usize = 3;
const A_TEXTURE: usize = 4;
const A_SENT_UP: usize = 5;
const A_OTHER: usize = 6;
const B_MAPPED: usize = 7;
const B_SCRATCH: usize = 8;
const C_GEOMETRY: usize = 9;
const C_CONSTANTS: usize = 10;
const C_SHADER: usize = 11;
const C_ANY: usize = 12;
const C_WINDOWS: usize = 13;
const C_CARD_COPIES: usize = 14;
const D_FETCHED: usize = 15;
const D_READBACK: usize = 16;
const D_MAPPED_READ: usize = 17;
const E_CARD: usize = 18;
/// Not on the bus at the write: refreshes into copies in the PC's memory
/// (their bytes cross when the card reads them, path c) or into big
/// copies' PC side (they cross when sent up, `A_SENT_UP`).
const PC_REFRESH: usize = 19;
const N: usize = 20;

/// Bytes since the last present, per place.
static NOW: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Since the last five-second line, and over the run.
static WINDOW: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static RUN: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Presents counted into `WINDOW` and `RUN`.
static FRAMES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The last present's columns ([`columns`]), as `f32` bits.
static LAST: [AtomicU32; COLUMNS] = [const { AtomicU32::new(0) }; COLUMNS];

#[inline(always)]
fn add(at: usize, bytes: u64) {
    NOW[at].fetch_add(bytes, Relaxed);
}

/// A copy the copy queue was sent, of `CopyClass` `class` (0-3).
#[inline(always)]
pub(crate) fn queued(class: usize, bytes: u64) {
    if on() {
        add(A_HEAP + class.min(3), bytes);
    }
}

/// A texture upload of one placed footprint: `row_pitch` bytes a row,
/// `height` texel rows, `depth` slices, of DXGI format `format`.
#[inline(always)]
pub(crate) fn texture(format: i32, row_pitch: u32, height: u32, depth: u32) {
    if on() {
        // Block-compressed rows hold four texel rows.
        let rows = if block(format) { height.div_ceil(4) } else { height };
        add(A_TEXTURE, u64::from(row_pitch) * u64::from(rows) * u64::from(depth.max(1)));
    }
}

/// The DXGI formats of 4x4 blocks (BC1-BC7).
fn block(format: i32) -> bool {
    matches!(format, 70..=84 | 94..=99)
}

/// A big copy's changed range sent up from its PC side.
#[inline(always)]
pub(crate) fn sent_up(bytes: u64) {
    if on() {
        add(A_SENT_UP, bytes);
    }
}

/// Other uploads from upload memory: read-back objects' bytes, list upload
/// buffers.
#[inline(always)]
pub(crate) fn other_up(bytes: u64) {
    if on() {
        add(A_OTHER, bytes);
    }
}

/// A refresh of `shadow` copied `bytes` of title memory into it.
#[inline(always)]
pub(crate) fn refreshed(shadow: &crate::shadow::Shadow, bytes: usize) {
    if on() && bytes > 0 {
        let at = if shadow.bus_place() == 1 { B_MAPPED } else { PC_REFRESH };
        add(at, bytes as u64);
    }
}

/// `bytes` of a list's scratch memory taken (written by the CPU).
#[inline(always)]
pub(crate) fn scratch(bytes: u64) {
    if on() {
        add(B_SCRATCH, bytes);
    }
}

/// Slots of the once-a-frame table ([`asked`]): a copy's number and a
/// class in the low 24 bits, the frame above them.
const SLOTS: usize = 1 << 15;
static SEEN: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

/// Whether `copy`'s class `class` is noted for the first time this frame.
/// A slot taken meanwhile by another copy is taken over: rarely, a copy is
/// counted twice in a frame.
#[inline(always)]
fn first_this_frame(copy: u64, class: usize, frame: u64) -> bool {
    let key = copy.wrapping_mul(4).wrapping_add(class as u64);
    let slot = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 49) as usize & (SLOTS - 1);
    let want = (frame.wrapping_add(1) << 24) | (key & 0xFF_FFFF);
    SEEN[slot].load(Relaxed) != want && SEEN[slot].swap(want, Relaxed) != want
}

/// A draw or dispatch (or a copy, `who` says) asked for `shadow`.
#[inline(always)]
pub(crate) fn asked(shadow: &crate::shadow::Shadow, who: crate::askwhy::Who) {
    if !on() {
        return;
    }
    use crate::askwhy::Who;
    let place = shadow.bus_place();
    let windows = place == 3;
    if !windows && place != 2 {
        return;
    }
    let class = match who {
        Who::Vertex | Who::Index => C_GEOMETRY,
        Who::RootCbv | Who::TableCbv => C_CONSTANTS,
        Who::CopySource | Who::CopyDest | Who::Fill => return,
        _ => C_SHADER,
    };
    let (id, frame, len) = (shadow.id(), crate::frame::current(), shadow.span().1);
    if windows {
        if first_this_frame(id, 3, frame) {
            add(C_WINDOWS, len);
        }
        return;
    }
    if first_this_frame(id, class - C_GEOMETRY, frame) {
        add(class, len);
        if first_this_frame(id, 3, frame) {
            add(C_ANY, len);
        }
    }
}

/// A copy the card makes out of `shadow` into card memory (a fill taken
/// to the card, constants copied to the card): over the bus if the copy is
/// in the PC's memory, else on the card.
#[inline(always)]
pub(crate) fn card_copy_from(shadow: &crate::shadow::Shadow, bytes: u64) {
    if on() {
        let pc = shadow.bus_place() >= 2;
        add(if pc { C_CARD_COPIES } else { E_CARD }, bytes);
    }
}

/// Big copies' pieces fetched from the card after a submission.
#[inline(always)]
pub(crate) fn fetched(bytes: u64) {
    if on() {
        add(D_FETCHED, bytes);
    }
}

/// A read-back object's range copied into its read-back buffer.
#[inline(always)]
pub(crate) fn read_back(bytes: u64) {
    if on() {
        add(D_READBACK, bytes);
    }
}

/// The CPU read `bytes` of a copy mapped in the card's memory.
#[inline(always)]
pub(crate) fn mapped_read(bytes: u64) {
    if on() {
        add(D_MAPPED_READ, bytes);
    }
}

/// A copy on the card between two buffers in the card's memory.
#[inline(always)]
pub(crate) fn card_copy(bytes: u64) {
    if on() {
        add(E_CARD, bytes);
    }
}

/// The columns after all others of frames.csv.
pub(crate) const HEADER: &str =
    ",bus_a_upload_mb,bus_a_heap_mb,bus_a_tex_mb,bus_b_mapped_mb,bus_c_small_pc_mb,bus_d_back_mb,bus_e_card_mb,bus_sum_mb";
/// The number of those columns.
pub(crate) const COLUMNS: usize = 8;

/// Path sums of `v` (bytes by place) in MB: a, a's heap part, a's
/// textures, b, c (copies once a frame over all classes), d, e, and the
/// sum of what crosses (a + b + c + windows in the PC's memory + the
/// card's copies out of PC copies + d).
fn paths(v: &[u64; N], frames: f64) -> [f64; COLUMNS] {
    let mb = |x: u64| x as f64 / 1e6 / frames.max(1.0);
    let a = mb(v[A_HEAP] + v[A_OBJECT] + v[A_TAKEN] + v[A_PIECES] + v[A_TEXTURE] + v[A_SENT_UP] + v[A_OTHER]);
    let b = mb(v[B_MAPPED] + v[B_SCRATCH]);
    let c = mb(v[C_ANY]);
    let d = mb(v[D_FETCHED] + v[D_READBACK] + v[D_MAPPED_READ]);
    let sum = a + b + c + mb(v[C_WINDOWS] + v[C_CARD_COPIES]) + d;
    [a, mb(v[A_HEAP]), mb(v[A_TEXTURE]), b, c, d, mb(v[E_CARD]), sum]
}

/// At each present, before frames.csv takes its row: the bytes since the
/// last present become the row's columns, and go into the window and run.
pub(crate) fn frame() {
    if !on() {
        return;
    }
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    AT_EXIT.call_once(|| crate::stall::on_exit(at_exit));
    let v: [u64; N] = std::array::from_fn(|i| NOW[i].swap(0, Relaxed));
    for (i, &x) in v.iter().enumerate() {
        WINDOW[i].fetch_add(x, Relaxed);
        RUN[i].fetch_add(x, Relaxed);
    }
    FRAMES[0].fetch_add(1, Relaxed);
    FRAMES[1].fetch_add(1, Relaxed);
    for (slot, value) in LAST.iter().zip(paths(&v, 1.0)) {
        slot.store((value as f32).to_bits(), Relaxed);
    }
}

/// The last present's columns ([`HEADER`]); `None` with the switch off.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    on().then(|| std::array::from_fn(|i| f32::from_bits(LAST[i].load(Relaxed))))
}

/// The line of `v` over `frames` presents.
fn line(what: &str, v: &[u64; N], frames: f64) {
    let mb = |i: usize| v[i] as f64 / 1e6 / frames.max(1.0);
    let p = paths(v, frames);
    tracing::info!(
        "bus account (LARP_BUS_ACCOUNT) {what}, MB a frame over {frames:.0} frames: crossing in all {:.1}; (a) uploads \
         {:.1} = copy queue: fed graphics heap {:.2}, buffer objects {:.2}, taken buffers {:.2}, pieces {:.2}; textures \
         and mips {:.2}; big copies' card sides sent up {:.2}; other uploads {:.2}; (b) CPU writes into mapped card \
         memory {:.1} = mapped windows' refreshes {:.2}, lists' scratch {:.2}; (c) small copies in the PC's memory bound \
         this frame, once a copy {:.2} = by class vertex/index {:.2}, constants {:.2}, shader views {:.2}; windows in the \
         PC's memory bound {:.2}; the card's copies out of PC-memory copies {:.2}; (d) card to PC {:.2} = pieces \
         fetched {:.2}, read-back objects {:.2}, CPU reads of mapped card memory {:.3}; (e) copies on the card, not on \
         the bus {:.1}; refreshes into PC-memory copies and PC sides, not on the bus at the write {:.1}",
        p[7],
        p[0],
        mb(A_HEAP),
        mb(A_OBJECT),
        mb(A_TAKEN),
        mb(A_PIECES),
        mb(A_TEXTURE),
        mb(A_SENT_UP),
        mb(A_OTHER),
        p[3],
        mb(B_MAPPED),
        mb(B_SCRATCH),
        p[4],
        mb(C_GEOMETRY),
        mb(C_CONSTANTS),
        mb(C_SHADER),
        mb(C_WINDOWS),
        mb(C_CARD_COPIES),
        p[5],
        mb(D_FETCHED),
        mb(D_READBACK),
        mb(D_MAPPED_READ),
        p[6],
        mb(PC_REFRESH),
    );
}

/// With the frame-rate line (every five seconds): the window's line.
pub(crate) fn report() {
    if !on() {
        return;
    }
    let v: [u64; N] = std::array::from_fn(|i| WINDOW[i].swap(0, Relaxed));
    let frames = FRAMES[0].swap(0, Relaxed);
    if frames > 0 {
        line("since the last line", &v, frames as f64);
    }
}

/// At the exit: the run's line.
fn at_exit() {
    let v: [u64; N] = std::array::from_fn(|i| RUN[i].load(Relaxed));
    let frames = FRAMES[1].load(Relaxed);
    if frames > 0 {
        line("summary at exit, the whole run", &v, frames as f64);
    }
}
