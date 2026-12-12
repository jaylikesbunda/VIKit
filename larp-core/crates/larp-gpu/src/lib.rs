//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

mod submitzones;
mod submitphases;
pub mod framewaits;
#[cfg(feature = "aftermath")]
mod aftermath;
mod allocators;
mod askwhy;
mod texheap;
mod barriers;
mod barrierhold;
/// `LARP_BINDLESS_VIEWS`: content-keyed permanent descriptors (report mode).
mod bindless;
mod byteviews;
mod pix;
mod made;
mod heaps;
mod sparse;
pub mod cardmem;
mod hostmem;
// `LARP_RAM_ACCOUNT=report|walk`, `LARP_DRIVER_CACHE_TRIM=report|1`,
// `LARP_RAM_KEEP_FREE_MB=report`, `LARP_RAM_TRIM=report|1` (off when unset).
mod ramacct;
mod drivercache;
mod ramkeep;
// `LARP_MEM=report|verify|1` (+ `LARP_MEM_LINES`, `LARP_MEM_SPILL`): the RAM manager (B2).
mod memman;
// `LARP_HEAP_TRACK=report`: the release build's global allocator, counted when on.
mod heaptrack;
mod poolheap;
pub mod heapfeed;
/// What ends the host's render passes, counted.
#[cfg(feature = "diagnostics")]
mod passes;
pub mod pager;
pub mod pieces;
/// Streamed mip levels on the card, under handles (in the title's memory's place).
pub mod mips;
/// `LARP_GPU_DETILE`: compute detiling of streamed block-compressed mips (off when unset).
mod detile_gpu;
mod bufobj;
/// The title's freed view slots, held back from its pool while lists in flight can name them.
pub mod slotfree;
/// Diagnostics: what each host descriptor shows, and those that show a destroyed object.
mod shows;
/// Diagnostics: the slots a material's texture-index table names, by what each names.
#[cfg(feature = "diagnostics")]
pub mod tableslots;
pub mod bvh;
pub mod dlss;
pub mod dlssfg;
pub mod ffx;
pub mod fsr;
mod fsrfg;
pub mod capture;
pub mod console;
pub mod copyback;
#[cfg(feature = "diagnostics")]
mod constcheck;
#[cfg(feature = "diagnostics")]
pub mod passrec;
#[cfg(feature = "diagnostics")]
mod copystat;
pub mod descriptor;
pub mod device;
mod draw;
mod drawtime;
pub mod dxgi;
pub mod fence;
pub mod frame;
pub mod lane;
// `LARP_ASYNC_SUBMIT`: submissions on an ordered thread behind the lanes.
mod asyncsubmit;
// `LARP_PACE_MS`: a least time between presents.
mod pace;
mod finals;
pub mod cardzones;
mod busacct;
/// `LARP_AUDIO_REPORT=gaps` (`larp-hle` audio): audio gap columns at the end of frames.csv.
pub mod audiocsv;
// `LARP_HOST_STALL=report`: host create and release calls timed.
mod hoststall;
// `LARP_COPY_SLABS=report|verify|1`, `LARP_ONE_MAKER=report|1`: small host
// copies from standing heaps; one maker per new copy.
mod copyslab;
mod fillclose;
mod formatviews;
mod halves;
mod host;
mod indirect;
pub mod list;
#[cfg(feature = "diagnostics")]
mod loopreport;
mod meshreport;
/// The VIKit in-game menu's post-present pass (`LARP_MENU=1`).
mod menu;
pub mod object;
pub mod overlay;
pub mod pipeline;
mod primitive;
pub mod query;
pub mod queue;
mod queues;
/// `LARP_COMPUTE_LIST_GATE`: the gate and classifier of compute-type host lists.
mod computegate;
mod f16test;
pub mod reflex;
pub mod regions;
mod residency;
mod ownedslab;
/// `LARP_RENDER_LOCKS=report`: copy-queue runs, the view table's lock, the release lock.
mod renderlocks;
/// `LARP_VIEW_STRIPES`, `LARP_OPT_VIEW_MIRROR`, `LARP_OPT_RELEASE_HELD` (ported; off when unset).
mod renderopt;
/// `LARP_VIEW_HOLD=report`, `LARP_TEX_BEFORE_LOCK=report|1`: the view lock's holds, textures made before it (off when unset).
mod viewhold;
/// `LARP_BUFFER_AHEAD=report|1`: buffer host copies made by a worker at the title's view write (off when unset).
mod bufahead;
/// `LARP_FAST_HEAP_TABLES`, `LARP_RT_FAST_TRACE`: small render-side fast paths (ported).
mod renderfast;
pub mod resource;
pub mod root;
pub mod rootsize;
mod rt;
mod sampler;
pub mod shader_cache;
pub mod shader_replace;
pub mod sharpen;
mod memory;
mod shadow;
mod safecopy;
mod staging;
#[cfg(feature = "diagnostics")]
mod nullviews;
#[cfg(feature = "diagnostics")]
mod skinstat;
pub mod signature;
pub mod texevents;
#[cfg(feature = "diagnostics")]
mod pickwatch;
#[cfg(feature = "diagnostics")]
mod texlevels;
mod texture;
mod titleviews;
pub mod titlewatch;
mod planes;
mod stall;
pub mod stallstacks;
pub mod streamed;
pub mod tablefill;
/// `LARP_TABLE_REUSE=report`: table builds and binds against a memo of their last build (off when unset).
mod tablereuse;
/// `LARP_TABLE_REUSE=report`: host calls issued and left out, by type.
mod hostcalls;
/// `LARP_TABLE_REUSE=report`: runs of consecutive draws one indirect execution could carry.
mod drawruns;
mod vmcalls;
mod watch;
pub mod wcheap;
pub mod wcdemand;
#[cfg(feature = "diagnostics")]
mod writers;

pub use host::{alt_enter, on_every_report, on_failure, on_frame_thread, on_report};
pub use hostmem::title_wc_heap;
pub use ramacct::title_default as ram_title_default;
pub use titleviews::title_memory_view;
pub use stall::{exit_summaries, exit_summary_from, our_wait_open};
/// Draws run on the host so far (the moving benchmark's "world reached" test, `larp_hle::benchfly`).
pub fn draws_so_far() -> u64 {
    draw::drawn()
}
/// For the runtime's changes of mapping (`larp-hle` xmem): `f`, a call
/// that maps (`unmap` false) or takes away (true) a view of title memory,
/// timed with our own memory-map calls in diagnostics builds.
pub fn mapping_call<T>(unmap: bool, f: impl FnOnce() -> T) -> T {
    let _zone = if unmap {
        larp_tracy::zone!("title memory: unmap a view")
    } else {
        larp_tracy::zone!("title memory: map a view")
    };
    vmcalls::timed(f, |_| if unmap { vmcalls::Vm::Unmap } else { vmcalls::Vm::Map })
}
/// The runtime's memory-map calls other than mapping a view into a
/// placeholder and taking one away ([`mapping_call`]).
#[derive(Clone, Copy)]
pub enum MappingCall {
    /// Splitting a placeholder around a range before mapping a view there,
    /// or joining the placeholders a range lies over.
    Split,
}
/// For the runtime's other memory-map calls: `f`, a call of kind `kind`,
/// timed with our own memory-map calls in diagnostics builds; `ok` says
/// whether it did what it was asked (a split that failed is counted apart).
pub fn mapping_call_of<T>(kind: MappingCall, f: impl FnOnce() -> T, ok: impl FnOnce(&T) -> bool) -> T {
    let _zone = match kind {
        MappingCall::Split => larp_tracy::zone!("title memory: split a placeholder"),
    };
    vmcalls::timed(f, |r| match kind {
        MappingCall::Split if ok(r) => vmcalls::Vm::Split,
        MappingCall::Split => vmcalls::Vm::SplitFailed,
    })
}
/// Diagnostics, for the runtime's changes of mapping: counts `n` under
/// `what` (0 scattered mappings, 1 their pages, 2 their runs of addresses
/// that follow one another, 3 pages mapped where they are shown already,
/// 4 placeholder splits not made as the range was known to be one
/// placeholder, 5 of those mappings failing all the same).
pub fn mapping_note(what: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    vmcalls::mapping_note(what, n);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (what, n);
}
/// Where a change of title memory's mapping comes from ([`mapping_change`]).
#[derive(Clone, Copy)]
pub enum MappingOrigin {
    /// `XMemMapPhysicalPages` called by `XMemMapPhysicalPagesScatter`, page
    /// by page.
    Scatter,
    /// `XMemMapPhysicalPages` called by the title, returning to `at`; the
    /// title's image is at `image` (0 unknown).
    Title { at: usize, image: usize },
}
/// Diagnostics: one change of title memory's mapping from `origin`, mapping
/// (`map`) or clearing `pages` pages.
pub fn mapping_change(origin: MappingOrigin, map: bool, pages: u64) {
    #[cfg(feature = "diagnostics")]
    vmcalls::mapping_change(origin, map, pages);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (origin, map, pages);
}
/// Supplies build-embedded `f16_bits.dxil` bytecode for the host f16 conversion self-test.
pub fn set_f16_selftest(bytes: &'static [u8]) {
    f16test::set_embedded(bytes);
}

pub use watch::{
    ViewShort, kernel_write_begins, kernel_wrote, title_memory_reading, title_memory_remapped,
    title_memory_remapping,
    title_memory_view_again, title_memory_view_call, title_memory_view_cut, title_memory_view_short,
};

#[cfg(test)]
mod structural;
#[cfg(test)]
mod perdrawbench;
