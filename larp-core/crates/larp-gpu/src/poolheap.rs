//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//!
//! `LARP_ALIAS_SHARE` (`crate::cardmem::alias_mode`, 6 Dec 2026): `1` and
//! the automatic rule are as above. `report` and `verify` share nothing: the
//! layout of each reservation is still made at its first host copy, without
//! heaps, and [`line`] says every 20 s what it would hold, by class (targets,
//! other textures, buffers) and with the textures alone. `verify` also keeps
//! the page-sharing pairs of each layout ([`Layout::peers`]) and checks, in
//! the order lists are submitted, the title's barriers on the members
//! ([`submitted`]): a member taken from a defined layout after a peer that
//! shares its heap bytes was taken into use from UNDEFINED since its own
//! last such barrier would have found the peer's bytes (must be zero), a
//! member used under an earlier placement of the pool than the current one
//! (must be zero), with the first 8 described. `textures` shares the
//! textures' host copies only (buffers keep zeroed memory of their own: the
//! one class whose bytes the title's CPU can read back, research of 6 Dec
//! R2 a) and runs the same checks on the texture pairs.
//!
//! 7 Dec 2026: the checks key a list's barriers by the host list's number
//! (`HostList::id`), not its address: a submission moves the host list
//! out of the title's list (`crate::list` `detach`), so the address the
//! barriers were kept under was never the one submitted, and in the first
//! verify flight not one barrier was applied. `verify` also makes the
//! textures' shared heaps for real (shadow heaps, what `textures` would
//! hold) and has [`bytes`] mirror each texture's host copy into its place
//! there behind the lists, as sharing would leave the bytes, and compare a
//! sample against the host copy byte for byte. The hand-overs (a texture
//! taken into use over bytes a peer held) are counted, and each judged at
//! the outgoing member's next barrier.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) mod bytes;

use crate::cardmem::AliasMode;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    /// None under `report` and `verify` (a layout to count, not to place).
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
    /// By class (targets, other textures, buffers): members, and the bytes
    /// of a host copy of its own each.
    classes: [[u64; 2]; 3],
    /// The bytes of its heaps (made, or that would be).
    held: u64,
    /// Under `report` / `verify`: the bytes of the heaps the textures alone
    /// would take (what `textures` holds); under `textures`, `held`.
    held_textures: u64,
    /// Under `verify` / `textures`: each member's address, the members whose
    /// heap bytes it overlaps.
    peers: HashMap<usize, Vec<usize>>,
    /// Under `verify` / `textures`: the same for the textures alone, packed
    /// as `textures` packs them (what the texture checks follow).
    tex_peers: HashMap<usize, Vec<usize>>,
    /// Under `verify`: the textures' shared heaps made for real, by class,
    /// with nothing of the title's in them (the shadow heaps), and each
    /// texture's class and offset there ([`bytes`]).
    shadow: Option<(Vec<Option<ID3D12Heap>>, HashMap<usize, (usize, u64)>)>,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
    /// The members' objects, to their addresses (for the checks).
    by_object: HashMap<usize, usize>,
    /// The checks' record of each member, by address.
    track: HashMap<usize, Track>,
    /// Barriers into use applied so far (the checks' clock).
    clock: u64,
}

/// What the checks keep of a member.
#[derive(Default, Clone, Copy)]
struct Track {
    object: usize,
    /// The clock at its last barrier into use (from UNDEFINED; for a buffer,
    /// one with no access before).
    activated: u64,
    /// The clock when a peer was last taken into use, and which (all
    /// classes, as `1` packs them).
    taken: u64,
    taken_by: usize,
    /// The same for the texture peers as `textures` packs them.
    taken_tex: u64,
    taken_tex_by: usize,
    /// A peer was taken into use over its bytes since its last barrier into
    /// use (a hand-over away from it), not yet judged by its next barrier.
    handed: bool,
    /// The frame and the queue type of its last barrier.
    frame: u64,
    queue: u8,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
/// `report` / `verify`: host copies that would have been placed, textures
/// and buffers; `textures`: buffers' copies given memory of their own.
const WOULD_TEXTURES: usize = 8;
const WOULD_BUFFERS: usize = 9;
const BUFFERS_OWN: usize = 10;
const COUNTS: usize = 11;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    let mut g = state();
    let s = g.get_or_insert_with(State::default);
    s.members.insert(address, Member { object, end, desc, casts });
    s.by_object.insert(object, address);
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
        if s.track.get(&address).is_some_and(|t| t.object == object) {
            s.track.remove(&address);
        }
    }
    if s.by_object.get(&object) == Some(&address) {
        s.by_object.remove(&object);
    }
    drop(g);
    bytes::gone(object, address);
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64)> {
    // `textures`: a buffer keeps zeroed memory of its own.
    if crate::cardmem::alias_mode() == AliasMode::Textures {
        if crate::regions::pool_range_of(address).is_some() {
            COUNT[BUFFERS_OWN].fetch_add(1, Relaxed);
        }
        return None;
    }
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
    const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let range = crate::regions::pool_range_of(address)?;
    let mode = crate::cardmem::alias_mode();
    // `report` / `verify`: laid out and counted, never placed.
    let planning = matches!(mode, AliasMode::Report | AliasMode::Verify);
    if !planning && !crate::cardmem::share_pool() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one go, and of reservations
        // the title freed: their heaps stay with what is still placed in
        // them.
        let live = crate::regions::pool_ranges();
        if checks_on(mode) {
            // (Checks: members still alive in a layout that goes.)
            let alive: u64 = s
                .layouts
                .iter()
                .filter(|l| !(l.placement == placement && live.contains(&l.range)))
                .map(|l| l.places.keys().filter(|a| s.members.contains_key(a)).count() as u64)
                .sum();
            CHECK[DROPPED_WITH_LIVE].fetch_add(alive, Relaxed);
        }
        s.layouts.retain(|l| l.placement == placement && live.contains(&l.range));
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement, planning, mode != AliasMode::Textures, checks_on(mode), mode == AliasMode::Verify) {
            Ok(layout) => s.layouts.push(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    if planning {
        let class = if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER { WOULD_BUFFERS } else { WOULD_TEXTURES };
        COUNT[class].fetch_add(1, Relaxed);
        return None;
    }
    Some((layout.heaps[place.heap].clone(), place.offset))
}

enum Why {
    Busy,
    NoHeap,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
/// `plan_only` (`report`, `verify`): no heap is made, and the heaps of the
/// textures alone are worked out too. `buffers` false (`textures`): buffers
/// are left out of the layout. `peers`: each member's overlapping members
/// are kept (the checks). `shadow_heaps` (`verify`): the textures' heaps
/// are made, empty, for [`bytes`].
fn lay_out(
    members: &BTreeMap<usize, Member>,
    range: (usize, usize),
    placement: u64,
    plan_only: bool,
    buffers: bool,
    peers: bool,
    shadow_heaps: bool,
) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
    }
    /// Largest first, each at the lowest offset (0, or the end of one
    /// placed) where everything placed that it would overlap shares a page
    /// with it; only the members `keep` says. Each heap's (from, to, member),
    /// and each member's offset.
    fn pack(
        ones: &[One],
        shares: &[Vec<bool>],
        heaps_n: usize,
        keep: impl Fn(usize) -> bool,
    ) -> (Vec<Vec<(u64, u64, usize)>>, Vec<u64>) {
        let mut order: Vec<usize> = (0..ones.len()).filter(|&i| keep(i)).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
        let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
        let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
        let mut offsets = vec![0u64; ones.len()];
        for &i in &order {
            let one = &ones[i];
            let there = &mut placed[one.heap];
            let at = ends[one.heap]
                .iter()
                .map(|&end| end.next_multiple_of(one.alignment))
                .find(|&at| there.iter().all(|&(from, to, j)| to <= at || from >= at + one.size || shares[i][j]))
                .unwrap_or(0);
            offsets[i] = at;
            there.push((at, at + one.size, i));
            let end = at + one.size;
            let ends = &mut ends[one.heap];
            if let Err(spot) = ends.binary_search(&end) {
                ends.insert(spot, end);
            }
        }
        (placed, offsets)
    }
    /// A heap's size and alignment for what is placed in it.
    fn heap_size(ones: &[One], there: &[(u64, u64, usize)]) -> (u64, u64) {
        let top = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment = there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64);
        (top.next_multiple_of(alignment), alignment)
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // `textures`: buffers keep memory of their own, outside the layout.
        if !buffers && m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            continue;
        }
        // One the title gave no pages has no memory of the pool's.
        let mut any = false;
        for page in under(address, m.end) {
            by_page.entry(page).or_default().push(ones.len());
            any = true;
        }
        if !any {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&i| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        ones.push(One { address, desc: m.desc, size, alignment, heap: if one_heap { 0 } else { kind(&m.desc) } });
    }
    let mut shares: Vec<Vec<bool>> = vec![vec![false; ones.len()]; ones.len()];
    for there in by_page.values() {
        for &i in there {
            for &j in there {
                shares[i][j] = i != j;
            }
        }
    }
    let heaps_n = if one_heap { 1 } else { 3 };
    let (placed, offsets) = pack(&ones, &shares, heaps_n, |_| true);
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let (size, alignment) = heap_size(&ones, there);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: size,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        // `report` / `verify`: what the heap would take, none made.
        if plan_only {
            held += desc.SizeInBytes;
            continue;
        }
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        held += desc.SizeInBytes;
        heaps.push(heap);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::debug!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB in {} heap(s), members overlapping only where the title has them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
    );
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc }))
        .collect();
    let mut classes = [[0u64; 2]; 3];
    for o in &ones {
        let c = kind(&o.desc);
        classes[c][0] += 1;
        classes[c][1] += o.size;
    }
    // The textures alone, as `textures` packs them (it leaves the buffers
    // out of the layout, which is the same packing).
    let textures_pack =
        plan_only.then(|| pack(&ones, &shares, heaps_n, |i| ones[i].desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER));
    let held_textures: u64 = if let Some((textures, _)) = &textures_pack {
        textures.iter().filter(|t| !t.is_empty()).map(|t| heap_size(&ones, t).0).sum()
    } else if !buffers {
        held
    } else {
        0
    };
    let overlaps_of = |placed: &[Vec<(u64, u64, usize)>]| {
        let mut overlaps: HashMap<usize, Vec<usize>> = HashMap::new();
        for there in placed {
            for &(a0, a1, i) in there {
                for &(b0, b1, j) in there {
                    if i != j && a0 < b1 && b0 < a1 {
                        overlaps.entry(ones[i].address).or_default().push(ones[j].address);
                    }
                }
            }
        }
        overlaps
    };
    let overlaps = if peers { overlaps_of(placed.as_slice()) } else { HashMap::new() };
    let tex_peers = match (&textures_pack, peers) {
        (Some((textures, _)), true) => overlaps_of(textures.as_slice()),
        (None, true) if !buffers => overlaps.clone(),
        _ => HashMap::new(),
    };
    // `verify`: the textures' heaps made for real, empty, for the byte
    // compares (`bytes`): what `textures` holds on the card.
    let shadow = match (&textures_pack, shadow_heaps) {
        (Some((textures, offsets)), true) => {
            let mut made: Vec<Option<ID3D12Heap>> = Vec::with_capacity(heaps_n);
            let mut all = true;
            for (n, there) in textures.iter().enumerate() {
                if there.is_empty() {
                    made.push(None);
                    continue;
                }
                let (size, alignment) = heap_size(&ones, there);
                let desc = D3D12_HEAP_DESC {
                    SizeInBytes: size,
                    Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    Alignment: alignment,
                    Flags: flags[n],
                };
                let mut heap: Option<ID3D12Heap> = None;
                // SAFETY: plain creation.
                let ok = unsafe { host.device.CreateHeap(&desc, &mut heap) }.is_ok();
                match heap.filter(|_| ok) {
                    Some(heap) => {
                        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
                        crate::host::name(&heap, || {
                            format!("the alias pool's shadow heap (verify) {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0)
                        });
                        bytes::shadow_heap_made(desc.SizeInBytes);
                        made.push(Some(heap));
                    }
                    None => {
                        all = false;
                        made.push(None);
                    }
                }
            }
            if !all {
                bytes::shadow_heap_refused();
            }
            let places: HashMap<usize, (usize, u64)> = textures
                .iter()
                .flatten()
                .map(|&(_, _, i)| (ones[i].address, (ones[i].heap, offsets[i])))
                .collect();
            Some((made, places))
        }
        _ => None,
    };
    Ok(Layout { range, placement, heaps, places, classes, held, held_textures, peers: overlaps, tex_peers, shadow })
}

/// For [`bytes`]: where the texture at `address` lies in the shadow heaps of
/// the current placement's layout, with the description laid out, the
/// placement, and its texture peers there.
#[allow(clippy::type_complexity)]
pub(crate) fn shadow_place(address: usize) -> Option<(ID3D12Heap, u64, D3D12_RESOURCE_DESC, u64, Vec<usize>)> {
    let current = crate::regions::pool_placements();
    let g = state();
    let s = g.as_ref()?;
    let l = s.layouts.iter().find(|l| l.placement == current && l.places.contains_key(&address))?;
    let (heaps, places) = l.shadow.as_ref()?;
    let &(class, offset) = places.get(&address)?;
    let heap = heaps.get(class)?.clone()?;
    let desc = l.places.get(&address)?.desc;
    Some((heap, offset, desc, current, l.tex_peers.get(&address).cloned().unwrap_or_default()))
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
    );
}

// ----- `LARP_ALIAS_SHARE=report|verify|textures`: the line and the checks -----

/// Whether the checks run (`verify`, `textures`).
fn checks_on(mode: AliasMode) -> bool {
    matches!(mode, AliasMode::Verify | AliasMode::Textures)
}

/// Whether the title's barriers are given to the checks
/// (`crate::barriers`, `crate::host` at submission).
#[inline]
pub(crate) fn checking() -> bool {
    checks_on(crate::cardmem::alias_mode())
}

// The checks' counts since the start.
/// Barriers on members applied, in submission order; of them into use.
const EVENTS: usize = 0;
const ACTIVATIONS: usize = 1;
/// A texture taken from a defined layout after a texture peer that overlaps
/// it (as `textures` packs them) was taken into use since its own last
/// barrier into use: with sharing it would have found the peer's bytes, a
/// shared copy used while its other owner wrote. Must be zero.
const USED_AFTER_HANDED: usize = 2;
/// The same for a buffer (a barrier with an access before it, after a peer
/// was taken into use since the buffer's last barrier with none). Must be
/// zero for `1`; buffers are not shared under `textures`.
const BUF_KEPT_AFTER_PEER: usize = 3;
/// A member named under an earlier placement of the pool than the current
/// one: a host copy that would keep the old sharing. Must be zero.
const OLD_PLACEMENT: usize = 4;
/// A barrier on a member no layout has (made after it, or never asked a
/// host copy): nothing would be shared, informative.
const NOT_LAID_OUT: usize = 5;
/// A target or depth texture taken into use from UNDEFINED without the
/// discard flag: picture hazard only (a clear may follow), informative.
const NO_DISCARD: usize = 6;
/// A member named on one queue type in a frame where an overlapping peer was
/// named on the other: the title's fences may order them, informative.
const OTHER_QUEUE: usize = 7;
/// Members still alive in a layout dropped for a new placement or a freed
/// reservation, informative.
const DROPPED_WITH_LIVE: usize = 8;
/// Lists whose events were dropped (more than 8,192 lists held).
const LISTS_DROPPED: usize = 9;
/// A texture used from a defined layout that never had a barrier into use
/// while a texture peer was taken into use over its bytes: a barrier
/// missing at a hand-over. Must be zero.
const BARRIER_MISSING: usize = 10;
/// Hand-overs: a texture taken into use over bytes a texture peer had been
/// taken into use on; and of them, those judged at the outgoing member's
/// next barrier (into use again: clean; from a defined layout: counted
/// above).
const HANDOVERS: usize = 11;
const HANDOVERS_JUDGED: usize = 12;
/// A texture taken from a defined layout after a peer of any class (as `1`
/// packs them) was taken into use since its last barrier into use:
/// informative under `verify` (the figure for `1`).
const TEX_KEPT_ALL: usize = 13;
/// Lists submitted whose barriers on members were applied.
const LISTS_APPLIED: usize = 14;
const CHECKS: usize = 15;
static CHECK: [AtomicU64; CHECKS] = [const { AtomicU64::new(0) }; CHECKS];
/// Offenders described so far (the first 8).
static SAID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct Event {
    object: usize,
    kind: u8,
    /// A texture's layout after the barrier (0 for a buffer), and its host
    /// copy where the barrier reader had it (`verify`'s byte compares).
    after: u32,
    copy: Option<std::sync::Arc<crate::resource::HostTexture>>,
}
const TEX_ACTIVATE: u8 = 0;
const TEX_ACTIVATE_DISCARD: u8 = 1;
const TEX_KEPT: u8 = 2;
const BUF_FRESH: u8 = 3;
const BUF_KEPT: u8 = 4;

thread_local! {
    /// The barriers of the title call being read (`crate::barriers::read`).
    static PENDING: std::cell::RefCell<Vec<Event>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The barriers on members of each list, in recorded order, by list
/// number.
static LISTS: Mutex<Option<HashMap<u64, Vec<Event>>>> = Mutex::new(None);

/// A title texture barrier on `object`: from UNDEFINED or not, with the
/// discard flag or not, to layout `after`. Call only when [`checking`].
pub(crate) fn barrier_texture(object: usize, from_undefined: bool, discard: bool, after: u32) {
    let kind = match (from_undefined, discard) {
        (true, true) => TEX_ACTIVATE_DISCARD,
        (true, false) => TEX_ACTIVATE,
        _ => TEX_KEPT,
    };
    PENDING.with_borrow_mut(|p| p.push(Event { object, kind, after, copy: None }));
}

/// The host copy of the texture of the barrier just given to
/// [`barrier_texture`] (`verify`'s byte compares). Call only when
/// [`checking`].
pub(crate) fn texture_copy(object: usize, copy: &std::sync::Arc<crate::resource::HostTexture>) {
    if !bytes::on() {
        return;
    }
    PENDING.with_borrow_mut(|p| {
        if let Some(e) = p.last_mut().filter(|e| e.object == object && e.copy.is_none()) {
            e.copy = Some(copy.clone());
        }
    });
}

/// A title buffer barrier on `object`, with no access before it (`fresh`)
/// or some. Call only when [`checking`].
pub(crate) fn barrier_buffer(object: usize, fresh: bool) {
    PENDING.with_borrow_mut(|p| p.push(Event { object, kind: if fresh { BUF_FRESH } else { BUF_KEPT }, after: 0, copy: None }));
}

/// The title call just read was recorded on the host list numbered `list`
/// (`HostList::id`, which a submission does not change): its barriers on
/// members are the list's, applied when it is submitted.
pub(crate) fn listed(list: u64) {
    if !checking() {
        return;
    }
    let events = PENDING.with_borrow_mut(std::mem::take);
    if events.is_empty() {
        return;
    }
    let kept: Vec<Event> = {
        let g = state();
        let Some(s) = g.as_ref() else { return };
        events.into_iter().filter(|e| s.by_object.contains_key(&e.object)).collect()
    };
    if kept.is_empty() {
        return;
    }
    let mut g = LISTS.lock().unwrap_or_else(|e| e.into_inner());
    let lists = g.get_or_insert_with(HashMap::new);
    if lists.len() > 8192 {
        CHECK[LISTS_DROPPED].fetch_add(lists.len() as u64, Relaxed);
        lists.clear();
    }
    lists.entry(list).or_default().extend(kept);
}

/// The host list numbered `list` was reset: its barriers go.
pub(crate) fn list_cleared(list: u64) {
    if !checking() {
        return;
    }
    if let Some(lists) = LISTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        lists.remove(&list);
    }
}

/// The host list numbered `list` is submitted, in the title's order, on a
/// queue of type `queue`: its barriers on members are applied (and, under
/// `verify`, its texture barriers given to [`bytes`]).
pub(crate) fn submitted(list: u64, queue: u8) {
    if !checking() {
        return;
    }
    let Some(events) = LISTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|l| l.get(&list).cloned()) else {
        return;
    };
    CHECK[LISTS_APPLIED].fetch_add(1, Relaxed);
    let frame = crate::frame::current();
    let current = crate::regions::pool_placements();
    let bytes_on = bytes::on();
    let mut laid: Vec<(usize, Event)> = Vec::new();
    {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        for e in events {
            if let Some(address) = s.apply(&e, frame, queue, current)
                && bytes_on
                && matches!(e.kind, TEX_ACTIVATE | TEX_ACTIVATE_DISCARD | TEX_KEPT)
            {
                laid.push((address, e));
            }
        }
    }
    if !laid.is_empty() {
        bytes::submitted(list, laid.into_iter().map(|(a, e)| (a, e.object, e.kind != TEX_KEPT, e.after, e.copy)).collect());
    }
}

fn describe(d: &D3D12_RESOURCE_DESC) -> String {
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        format!("buffer {} KB", d.Width >> 10)
    } else {
        format!(
            "texture {}x{}x{} format {} mips {} flags {:#x}",
            d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.MipLevels, d.Flags.0
        )
    }
}

impl State {
    /// One barrier of a submitted list, in submission order: the member's
    /// address where a layout has it.
    fn apply(&mut self, e: &Event, frame: u64, queue: u8, current: u64) -> Option<usize> {
        let Some(&address) = self.by_object.get(&e.object) else { return None };
        // The layout that has it: of the current placement first.
        let Some(li) = self
            .layouts
            .iter()
            .position(|l| l.placement == current && l.places.contains_key(&address))
            .or_else(|| self.layouts.iter().position(|l| l.places.contains_key(&address)))
        else {
            CHECK[NOT_LAID_OUT].fetch_add(1, Relaxed);
            return None;
        };
        CHECK[EVENTS].fetch_add(1, Relaxed);
        let layout_placement = self.layouts[li].placement;
        let peers: Vec<usize> = self.layouts[li].peers.get(&address).cloned().unwrap_or_default();
        let tex_peers: Vec<usize> = self.layouts[li].tex_peers.get(&address).cloned().unwrap_or_default();
        let desc = self.members.get(&address).map(|m| m.desc);
        let mut track = self.track.get(&address).copied().unwrap_or_default();
        // A new object at the address starts afresh; a record a peer's
        // barrier made before the member's first (object 0) is kept.
        if track.object != e.object && track.object != 0 {
            track = Track { object: e.object, ..Default::default() };
        }
        track.object = e.object;
        let say = |what: &str, peer: Option<usize>, s: &State| {
            if SAID.fetch_add(1, Relaxed) < 8 {
                let peer_text = peer.map_or_else(
                    || "-".to_owned(),
                    |p| format!("{p:#x} ({})", s.members.get(&p).map_or_else(|| "gone".to_owned(), |m| describe(&m.desc))),
                );
                tracing::warn!(
                    "alias pool check (LARP_ALIAS_SHARE): {what}: member {address:#x} ({}), object {:#x}, peer {peer_text},                      frame {frame}, queue type {queue}, placement {layout_placement} (current {current})",
                    desc.as_ref().map_or_else(|| "gone".to_owned(), describe),
                    e.object,
                );
            }
        };
        if layout_placement != current {
            CHECK[OLD_PLACEMENT].fetch_add(1, Relaxed);
            say("used under an earlier placement of the pool (must be zero)", None, self);
        }
        match e.kind {
            TEX_ACTIVATE | TEX_ACTIVATE_DISCARD | BUF_FRESH => {
                CHECK[ACTIVATIONS].fetch_add(1, Relaxed);
                self.clock += 1;
                track.activated = self.clock;
                let target = desc.is_some_and(|d| {
                    (d.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0
                });
                if e.kind == TEX_ACTIVATE && target {
                    CHECK[NO_DISCARD].fetch_add(1, Relaxed);
                }
                // Its bytes taken back by a barrier into use: a hand-over
                // away from it ended cleanly.
                if track.handed {
                    track.handed = false;
                    CHECK[HANDOVERS_JUDGED].fetch_add(1, Relaxed);
                }
                for &p in &peers {
                    let t = self.track.entry(p).or_default();
                    t.taken = self.clock;
                    t.taken_by = address;
                }
                if e.kind != BUF_FRESH {
                    for &p in &tex_peers {
                        let t = self.track.entry(p).or_default();
                        t.taken_tex = self.clock;
                        t.taken_tex_by = address;
                        // A peer that held these bytes (taken into use
                        // before): they are handed over to this member.
                        if t.activated > 0 && t.object != 0 && !t.handed {
                            t.handed = true;
                            CHECK[HANDOVERS].fetch_add(1, Relaxed);
                        }
                    }
                }
            }
            BUF_KEPT => {
                if track.taken > track.activated {
                    CHECK[BUF_KEPT_AFTER_PEER].fetch_add(1, Relaxed);
                    say(
                        "a buffer used with its bytes kept after an overlapping peer was taken into use (must be zero for 1)",
                        Some(track.taken_by),
                        self,
                    );
                }
            }
            _ => {
                if track.taken_tex > track.activated {
                    if track.activated == 0 {
                        CHECK[BARRIER_MISSING].fetch_add(1, Relaxed);
                        say(
                            "a texture used from a defined layout with no barrier into use of its own after a peer took its                              bytes: a barrier missing at a hand-over (must be zero)",
                            Some(track.taken_tex_by),
                            self,
                        );
                    } else {
                        CHECK[USED_AFTER_HANDED].fetch_add(1, Relaxed);
                        say(
                            "a texture taken from a defined layout after an overlapping peer was taken into use: a shared                              copy used while its other owner wrote (must be zero)",
                            Some(track.taken_tex_by),
                            self,
                        );
                    }
                }
                if track.handed {
                    track.handed = false;
                    CHECK[HANDOVERS_JUDGED].fetch_add(1, Relaxed);
                }
                if track.taken > track.activated {
                    CHECK[TEX_KEPT_ALL].fetch_add(1, Relaxed);
                }
            }
        }
        for &p in &peers {
            if self.track.get(&p).is_some_and(|t| t.frame == frame && t.queue != queue && t.object != 0) {
                CHECK[OTHER_QUEUE].fetch_add(1, Relaxed);
                break;
            }
        }
        track.frame = frame;
        track.queue = queue;
        self.track.insert(address, track);
        Some(address)
    }
}

/// `report` / `verify` / `textures`: the line, every 20 s once a layout is
/// made (called at each present, `crate::titlewatch::frame`).
pub(crate) fn line() {
    let mode = crate::cardmem::alias_mode();
    if !matches!(mode, AliasMode::Report | AliasMode::Verify | AliasMode::Textures) {
        return;
    }
    // The self-check at the exit, whether a layout is made or not.
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    AT_EXIT.call_once(|| crate::stall::on_exit(at_exit));
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        match *last {
            Some(at) if now.duration_since(at).as_secs() < 20 => return,
            _ => *last = Some(now),
        }
    }
    let (layouts, classes, held, held_textures, objects) = {
        let g = state();
        let Some(s) = g.as_ref() else { return };
        let mut classes = [[0u64; 2]; 3];
        let (mut held, mut held_textures) = (0, 0);
        for l in &s.layouts {
            for c in 0..3 {
                classes[c][0] += l.classes[c][0];
                classes[c][1] += l.classes[c][1];
            }
            held += l.held;
            held_textures += l.held_textures;
        }
        (s.layouts.len(), classes, held, held_textures, s.members.len())
    };
    if layouts == 0 {
        return;
    }
    let own_all: u64 = classes.iter().map(|c| c[1]).sum();
    let own_textures = classes[0][1] + classes[1][1];
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let k: [u64; CHECKS] = std::array::from_fn(|i| CHECK[i].load(Relaxed));
    let planning = matches!(mode, AliasMode::Report | AliasMode::Verify);
    tracing::info!(
        ?mode,
        pool_objects_now = objects,
        layouts_live = layouts,
        targets = classes[0][0],
        targets_mb_own = classes[0][1] >> 20,
        other_textures = classes[1][0],
        other_textures_mb_own = classes[1][1] >> 20,
        buffers = classes[2][0],
        buffers_mb_own = classes[2][1] >> 20,
        mb_heaps_all_shared = if planning { held >> 20 } else { 0 },
        mb_heaps_textures_shared = held_textures >> 20,
        mb_saved_all = if planning { own_all.saturating_sub(held) >> 20 } else { 0 },
        mb_saved_textures_only = own_textures.saturating_sub(held_textures) >> 20,
        would_place_textures = c[WOULD_TEXTURES],
        would_place_buffers = c[WOULD_BUFFERS],
        placed_textures = c[PLACED_TEXTURES],
        buffers_on_their_own = c[BUFFERS_OWN],
        late = c[LATE],
        unlike = c[UNLIKE],
        busy = c[BUSY],
        no_heap = c[NO_HEAP],
        refused = c[REFUSED],
        "alias pool (LARP_ALIAS_SHARE) since the start: MB a host copy of its own each by class, MB the shared heaps \
         would hold (all classes: what 1 holds; textures alone: what textures holds), saving"
    );
    if mode == AliasMode::Textures {
        let freed = own_textures.saturating_sub(held_textures) >> 20;
        tracing::info!(
            card_mb_freed = freed,
            pc_commit_mb_freed = freed,
            pc_ram_mb_freed = 0,
            "alias pool (LARP_ALIAS_SHARE=textures): on the card, the textures' host copies hold the shared heaps instead              of one each; in the PC, the process commit falls by the same MB (the card's memory is charged to commit,              no RAM behind it) until the kept-texture cache takes the room back (it grows to the card's target unless              LARP_KEPT_CAP_MB caps it); RAM is unchanged"
        );
    }
    if checks_on(mode) {
        tracing::info!(
            ?mode,
            lists_applied = k[LISTS_APPLIED],
            barriers_applied = k[EVENTS],
            into_use = k[ACTIVATIONS],
            handovers = k[HANDOVERS],
            handovers_judged = k[HANDOVERS_JUDGED],
            used_after_handed_away = k[USED_AFTER_HANDED],
            barrier_missing_at_handover = k[BARRIER_MISSING],
            texture_kept_after_peer_took = k[USED_AFTER_HANDED] + k[BARRIER_MISSING],
            buffer_kept_after_peer_took = k[BUF_KEPT_AFTER_PEER],
            texture_kept_after_peer_took_all_classes = k[TEX_KEPT_ALL],
            used_under_old_placement = k[OLD_PLACEMENT],
            not_laid_out = k[NOT_LAID_OUT],
            target_into_use_without_discard = k[NO_DISCARD],
            peer_on_other_queue_same_frame = k[OTHER_QUEUE],
            live_members_of_dropped_layouts = k[DROPPED_WITH_LIVE],
            lists_dropped = k[LISTS_DROPPED],
            "alias pool checks (LARP_ALIAS_SHARE) since the start: used_after_handed_away, barrier_missing_at_handover              and used_under_old_placement must be zero (buffer_kept_after_peer_took and              texture_kept_after_peer_took_all_classes too, for 1); the rest informative"
        );
        bytes::line();
    }
}

/// At the exit (`verify` / `textures`): the self-check line.
fn at_exit() {
    let mode = crate::cardmem::alias_mode();
    if !checks_on(mode) {
        return;
    }
    let k: [u64; CHECKS] = std::array::from_fn(|i| CHECK[i].load(Relaxed));
    let b = bytes::totals();
    let must = k[USED_AFTER_HANDED] + k[BARRIER_MISSING] + k[OLD_PLACEMENT] + b.differ;
    // `verify`: hand-overs compared byte for byte; `textures` (no shadow
    // copies to compare): hand-overs judged by the barriers.
    let n = if mode == AliasMode::Verify { b.handovers_compared } else { k[HANDOVERS_JUDGED] };
    let verdict = if n == 0 {
        "FAIL (nothing compared: the check did not run)"
    } else if must > 0 {
        "FAIL (a must-be-zero counter is not zero)"
    } else {
        "pass"
    };
    let text = format!(
        "alias pool self-check (LARP_ALIAS_SHARE={}): verify exercised: {n} hand-overs compared - {verdict}; hand-overs {}          (judged by the next barrier {}), byte compares {} (differ {}, of them after a peer's bytes landed {}), lists          applied {}, barriers applied {}; must be zero: bytes differ {}, used after handed away {}, barrier missing at a          hand-over {}, used under an old placement {}",
        if mode == AliasMode::Verify { "verify" } else { "textures" },
        k[HANDOVERS],
        k[HANDOVERS_JUDGED],
        b.compared,
        b.differ,
        b.differ_after_peer,
        k[LISTS_APPLIED],
        k[EVENTS],
        b.differ,
        k[USED_AFTER_HANDED],
        k[BARRIER_MISSING],
        k[OLD_PLACEMENT],
    );
    if n == 0 || must > 0 {
        tracing::warn!("{text}");
    } else {
        tracing::info!("{text}");
    }
}
