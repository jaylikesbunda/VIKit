//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), which the
//!   title then streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

/// `LARP_CARD_FRAME_MS=report`: the card's time per game frame.
pub(crate) mod frametime;

/// `LARP_PLACE_LINE=report|<percent>`, `LARP_PLACE_MOVE=1`: the copies
/// [`may_place`] leaves in the PC's memory, the line itself, and moves.
pub(crate) mod placeline;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a sixteenth of
    /// it, at least [`MARGIN_LEAST`].
    pub(crate) fn target(&self) -> u64 {
        self.budget.saturating_sub((self.budget / 16).max(MARGIN_LEAST))
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        match reserve_switch() {
            Some(ReserveSwitch::Bytes(b)) => b,
            _ => self.default_reserve(),
        }
    }

    /// Today's reserve (`LARP_CARD_RESERVE_MB` unset).
    fn default_reserve(&self) -> u64 {
        (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

// ---------------------------------------------------------------------------
// `LARP_CARD_RESERVE_MB=report|<n>`: the room the budget holds back.
//
// Unset (or `0`, `off`): today's reserve. `report`: an INFO line every 5 s
// and at exit with what the target margin (budget less target) and the
// reserve (the texture heaps' free space asked for near the target,
// `crate::mips` `Store::trim`) hold now, the heaps made past the target,
// refused textures and looks with the use over the budget. `<n>` (MB, 1 to
// 4096): the same, and the reserve is n MB in place of a sixteenth of the
// budget (no clamp). Must be zero: textures refused
// (`crate::texheap::REFUSED`), looks with the use over the budget.

#[derive(Clone, Copy)]
enum ReserveSwitch {
    Report,
    Bytes(u64),
}

/// The switch, read once; with it set the report starts then.
fn reserve_switch() -> Option<ReserveSwitch> {
    static SET: std::sync::OnceLock<Option<ReserveSwitch>> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        let v = std::env::var("LARP_CARD_RESERVE_MB").unwrap_or_default().trim().to_ascii_lowercase();
        let mode = match v.as_str() {
            "" | "0" | "off" => return None,
            "report" => ReserveSwitch::Report,
            n => match n.parse::<u64>() {
                Ok(mb) if (1..=4096).contains(&mb) => ReserveSwitch::Bytes(mb << 20),
                _ => {
                    tracing::warn!("LARP_CARD_RESERVE_MB: {v:?} is not report or 1-4096 MB; off");
                    return None;
                }
            },
        };
        tracing::info!(
            "LARP_CARD_RESERVE_MB={v}: {}; an INFO line every 5 s and at exit",
            match mode {
                ReserveSwitch::Report => "report only".to_owned(),
                ReserveSwitch::Bytes(b) => format!("the texture heaps' reserve near the target is {} MB", b >> 20),
            }
        );
        crate::stall::on_exit(|| reserve_line(true));
        let spawned = std::thread::Builder::new().name("larp-reserve-report".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                reserve_line(false);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "LARP_CARD_RESERVE_MB: the report thread was not started (line at exit only)");
        }
        Some(mode)
    })
}

/// Looks at the system with the use over the budget (not the target), and
/// the most it was over, bytes; since the start.
static OVER_BUDGET: AtomicU64 = AtomicU64::new(0);
static OVER_BUDGET_MOST: AtomicU64 = AtomicU64::new(0);

/// The reserve's line.
fn reserve_line(exit: bool) {
    static LAST: Mutex<[u64; 4]> = Mutex::new([0; 4]);
    let Some(mode) = reserve_switch() else { return };
    let mb = |b: u64| b >> 20;
    let now = [
        crate::texheap::PAST_TARGET_ALL.load(Relaxed),
        crate::texheap::REFUSED.load(Relaxed),
        OVER_BUDGET.load(Relaxed),
        crate::texheap::blocks().map_or(0, |[blocks, ..]| blocks),
    ];
    let before = {
        let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = if exit { [0, 0, 0, 0] } else { *last };
        *last = now;
        before
    };
    let Some(f) = figures() else {
        tracing::info!("card reserve (LARP_CARD_RESERVE_MB): the system reports no figures");
        return;
    };
    let [heaps, taken] = crate::texheap::bytes().unwrap_or_default();
    let free = heaps.saturating_sub(taken);
    let asked = (f.used + f.reserve()).saturating_sub(f.target());
    tracing::info!(
        "card reserve (LARP_CARD_RESERVE_MB={}){}: budget {} (the system's {}), in use {}, target {}; the margin \
         (budget less target) {} MB, of it unused now {} MB; the reserve {} MB (today's would be {} MB), the texture \
         heaps {} MB with {} MB free ({} MB of it the reserve, {} MB asked free now: use + reserve - target); pool heaps \
         {} ({:+} since the last line), textures placed in a heap made past the target {}; must be zero: textures \
         refused {}, looks with the use over the budget {} (most over {} MB, since the start {})",
        match mode {
            ReserveSwitch::Report => "report".to_owned(),
            ReserveSwitch::Bytes(b) => mb(b).to_string(),
        },
        if exit { " at exit, counts since the start" } else { "" },
        mb(f.budget),
        mb(f.system),
        mb(f.used),
        mb(f.target()),
        mb(f.budget.saturating_sub(f.target())),
        mb(f.budget.saturating_sub(f.used.max(f.target()))),
        mb(f.reserve()),
        mb(f.default_reserve()),
        mb(heaps),
        mb(free),
        mb(free.min(f.reserve())),
        mb(asked),
        now[3],
        now[3] as i64 - before[3] as i64,
        now[0] - before[0],
        now[1] - before[1],
        now[2] - before[2],
        mb(OVER_BUDGET_MOST.load(Relaxed)),
        now[2],
    );
}

/// The least margin between the budget and the target.
const MARGIN_LEAST: u64 = 256 << 20;
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none.
fn look() -> (Option<Figures>, u64) {
    let frame = crate::frame::current();
    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
        return (l.figures, l.heaps);
    }
    let asked = ASKED.load(Relaxed);
    l.figures = crate::host::host().and_then(|h| h.video_memory()).map(|[system, used, ..]| Figures {
        budget: if asked == 0 { system } else { system.min(asked) },
        system,
        used,
    });
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    PLACED_SINCE.store(0, Relaxed);
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if l.figures.is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    // `LARP_CARD_RESERVE_MB`: the use over the budget itself (a must-be-zero).
    if let Some(f) = l.figures
        && f.used > f.budget
        && reserve_switch().is_some()
    {
        OVER_BUDGET.fetch_add(1, Relaxed);
        OVER_BUDGET_MOST.fetch_max(f.used - f.budget, Relaxed);
    }
    // `LARP_PLACE_LINE`: the same must-be-zero, counted apart.
    if let Some(f) = &l.figures {
        placeline::looked(f);
    }
    (l.figures, l.heaps)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        "not in effect: the title's band choice is not the layer's on this build".to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    f.used + grown + bytes <= f.target()
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
/// `LARP_PLACE_LINE=<percent>` names another share ([`placeline::line_for`];
/// unset it is the four fifths).
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    let may = f.used + PLACED_SINCE.load(Relaxed) + bytes <= placeline::line_for(f.budget);
    if may {
        PLACED_SINCE.fetch_add(bytes, Relaxed);
    }
    may
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1` or `0` says it for the run, whatever the card;
/// `report` and `verify` share nothing (the layout is still made, without
/// heaps, and counted or checked: `crate::poolheap`); `textures` shares the
/// textures' host copies only ([`alias_mode`]).
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> = std::sync::LazyLock::new(|| match alias_mode() {
        AliasMode::On | AliasMode::Textures => Some(true),
        AliasMode::Off | AliasMode::Report | AliasMode::Verify => Some(false),
        AliasMode::Auto => None,
    });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| f.budget < SHARE_UNDER)),
    })
}

/// What `LARP_ALIAS_SHARE` asks for (6 Dec 2026).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AliasMode {
    /// Unset (or a value none of these): by the budget ([`SHARE_UNDER`]).
    Auto,
    /// `1`: shared, whatever the card (as before).
    On,
    /// `0`: not shared.
    Off,
    /// `report`: not shared; the layout made without heaps and its MB by
    /// class counted (`crate::poolheap::line`).
    Report,
    /// `verify`: as `report`, and every page-sharing pair of the layout
    /// checked against the title's barriers in submission order
    /// (`crate::poolheap`, must-be-zero counters).
    Verify,
    /// `textures`: the textures' host copies shared; buffers keep memory of
    /// their own (zeroed). The checks of `verify` run on the texture pairs.
    Textures,
}

/// [`AliasMode`] for the run.
pub(crate) fn alias_mode() -> AliasMode {
    static MODE: std::sync::LazyLock<AliasMode> = std::sync::LazyLock::new(|| {
        let mode = match std::env::var("LARP_ALIAS_SHARE").as_deref() {
            Ok("1") => AliasMode::On,
            Ok("0") => AliasMode::Off,
            Ok("report") => AliasMode::Report,
            Ok("verify") => AliasMode::Verify,
            Ok("textures") => AliasMode::Textures,
            _ => AliasMode::Auto,
        };
        if matches!(mode, AliasMode::Report | AliasMode::Verify | AliasMode::Textures) {
            tracing::info!(
                ?mode,
                "alias pool (LARP_ALIAS_SHARE): {}; a line every 20 s once a layout is made",
                match mode {
                    AliasMode::Report => "report: nothing shared, the layout made without heaps and counted by class",
                    AliasMode::Verify => "verify: nothing shared, every page-sharing pair checked against the title's barriers",
                    _ => "textures: textures' host copies shared, buffers on their own; the pairs checked",
                }
            );
        }
        mode
    });
    *MODE
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]): as a Series S, with a host copy each, the layer held
/// 9.4 to 9.7 GB on the card. (The system's budget is under the card's
/// size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

/// [`PLACED_SINCE`] now.
pub(crate) fn placed_since() -> u64 {
    PLACED_SINCE.load(Relaxed)
}

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!(
            "; the streamed textures' heaps: {blocks} of {} MB, {} MB in heaps of one texture",
            mb(crate::texheap::BLOCK),
            mb(all.saturating_sub(pooled))
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}
