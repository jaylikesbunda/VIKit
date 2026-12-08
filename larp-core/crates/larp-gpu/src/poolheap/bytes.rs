//! `LARP_ALIAS_SHARE=verify`: the sharing path run on shadow copies, and
//! their bytes compared (7 Dec 2026).
//!
//! The title's textures keep a host copy of their own each (nothing is
//! shared). The layout's textures-alone heaps are made for real, empty
//! (`super::lay_out`, the shadow heaps: what `textures` holds), and each
//! texture the title uses gets a shadow copy placed there at its offset,
//! overlapping its peers as `textures` would place its host copy.
//!
//! **Mirrors.** Behind the lists of a graphics submission
//! (`crate::copyback::behind`, the list that already runs behind them),
//! each texture whose barriers in the submission end in a layout that only
//! reads, and that may have been written in it (a barrier into use, or to a
//! layout that writes, or a shadow not yet in step), is copied whole into
//! its shadow copy: in the order of its last barrier, so that where two
//! overlap the later owner's bytes are the ones left, as with sharing. A
//! mirror over a shadow copy marks every peer whose place it overlaps as
//! written over ("clobbered").
//!
//! **Compares.** A texture whose first barrier in the submission takes it
//! from a defined layout (the title keeps its bytes) and every barrier of
//! which there leaves it in a layout that only reads, whose shadow copy was
//! mirrored after it was last written: its host copy's first subresource
//! and its shadow copy's are copied to read-back buffers in the same list,
//! before that submission's mirrors, and compared byte for byte when the
//! list has run (`crate::host` `read_backs`). With sharing the host copy
//! would be the shadow copy: a difference is bytes a peer left in it
//! (must be zero). A compare of a texture whose last mirror landed on bytes
//! a peer's mirror had written (a hand-over to it) is a hand-over compared:
//! the self-check's count (`super::at_exit`).
//!
//! Bounded: 4 compares a frame (first subresources of 64 MiB or less, not
//! multisampled), 2 GiB of mirrors a frame (a texture over the bound is
//! left out of step and not compared until mirrored again). Compute-queue
//! submissions are not mirrored (the list behind is a graphics one): the
//! textures they name leave step. Not seen: a texture the title writes
//! with no barrier at all while it rests in a layout that writes (it is
//! not compared until a barrier takes it to one that only reads and it is
//! mirrored there), and other subresources than the first in the compare.
//!
//! Locks: [`MEMBERS`] on the submission thread with nothing of ours held
//! (`super::shadow_place` takes `super::STATE` under it, nothing else);
//! [`LANDING`] alone, at landing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
    D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12GraphicsCommandList, ID3D12Heap,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, FULL, LAYOUT_COPY_DEST, LAYOUT_COPY_SOURCE, LAYOUT_UNDEFINED, SYNC_COPY,
    SYNC_NONE,
};
use crate::cardmem::AliasMode;
use crate::host::HostList;
use crate::resource::HostTexture;

/// D3D12_BARRIER_ACCESS_NO_ACCESS.
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
/// Compares a frame, at most; a compared subresource's bytes, at most.
const MOST_COMPARES: u64 = 4;
const MOST_COMPARE_BYTES: u64 = 64 << 20;
/// Mirrored bytes a frame, at most.
const MOST_MIRROR_BYTES: u64 = 2 << 30;

/// Whether the shadow copies run (`verify`).
pub(crate) fn on() -> bool {
    crate::cardmem::alias_mode() == AliasMode::Verify
}

/// Whether the title's layout `layout` (a D3D12_BARRIER_LAYOUT) only reads:
/// generic read, depth read, shader resource, copy and resolve source,
/// shading rate source, and the direct and compute queues' of these. Every
/// other (common included) may write.
fn reads_only(layout: u32) -> bool {
    matches!(layout, 1 | 5 | 6 | 7 | 9 | 11 | 19 | 21 | 22 | 25 | 27 | 28)
}

// The counts since the start.
const SHADOW_HEAP_MB: usize = 0;
const SHADOW_HEAPS_REFUSED: usize = 1;
const SHADOWS_MADE: usize = 2;
const SHADOWS_REFUSED: usize = 3;
const MIRRORS: usize = 4;
const MIRROR_MB: usize = 5;
const MIRRORS_OVER_BOUND: usize = 6;
const COMPARES_SENT: usize = 7;
const COMPARED: usize = 8;
const DIFFER: usize = 9;
const DIFFER_AFTER_PEER: usize = 10;
const HANDOVERS_COMPARED: usize = 11;
const COMPARES_OVER_BOUND: usize = 12;
const COMPARES_NOT_FIT: usize = 13;
const COMPUTE_LEFT: usize = 14;
const NOT_RECORDED: usize = 15;
const MAP_FAILED: usize = 16;
const CLOBBERS: usize = 17;
const N: usize = 18;
static C: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Differences described so far (the first 8).
static SAID: AtomicU64 = AtomicU64::new(0);

/// `super::lay_out` made a shadow heap of `bytes`.
pub(super) fn shadow_heap_made(bytes: u64) {
    C[SHADOW_HEAP_MB].fetch_add(bytes >> 20, Relaxed);
}

/// `super::lay_out` could not make a shadow heap (said once).
pub(super) fn shadow_heap_refused() {
    if C[SHADOW_HEAPS_REFUSED].fetch_add(1, Relaxed) == 0 {
        tracing::warn!("alias pool verify: a shadow heap could not be made: its textures are not mirrored (said once)");
    }
}

/// What the module keeps of a pool texture with a shadow copy.
struct Member {
    object: usize,
    placement: u64,
    shadow: ID3D12Resource,
    heap: ID3D12Heap,
    peers: Vec<usize>,
    /// Bytes of a whole copy (the mirror bound).
    bytes: u64,
    target: bool,
    multisampled: bool,
    /// The shadow copy holds the host copy's bytes as last mirrored, and the
    /// title has not had it in a layout that writes since.
    in_step: bool,
    /// A peer's mirror wrote over its place since its own last mirror.
    clobbered: bool,
    /// Its last mirror landed on bytes a peer's had written (a hand-over to
    /// it), not yet compared.
    took_over: bool,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Member {}

static MEMBERS: Mutex<Option<HashMap<usize, Member>>> = Mutex::new(None);

/// A barrier of a submitted list on a laid-out texture, in submission order.
struct Seen {
    list: u64,
    address: usize,
    object: usize,
    into_use: bool,
    after: u32,
    copy: Option<Arc<HostTexture>>,
}
// SAFETY: as above.
unsafe impl Send for Seen {}

static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

/// The texture barriers of submitted list `list` on laid-out members, in
/// order: (address, object, into use, layout after, host copy).
#[allow(clippy::type_complexity)]
pub(super) fn submitted(list: u64, events: Vec<(usize, usize, bool, u32, Option<Arc<HostTexture>>)>) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    // (Bounded: a submission path that never comes behind leaves them.)
    if seen.len() > 1 << 16 {
        seen.clear();
    }
    seen.extend(events.into_iter().map(|(address, object, into_use, after, copy)| Seen { list, address, object, into_use, after, copy }));
}

/// The member at `address` (object `object`) ended.
pub(super) fn gone(object: usize, address: usize) {
    if !on() {
        return;
    }
    if let Some(m) = MEMBERS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if m.get(&address).is_some_and(|m| m.object == object) {
            m.remove(&address);
        }
    }
}

struct Compare {
    address: usize,
    own: Arc<HostTexture>,
    shadow: ID3D12Resource,
    _heap: ID3D12Heap,
    read: [ID3D12Resource; 2],
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    rows: u32,
    row_bytes: u64,
    clobbered: bool,
    took_over: bool,
}

struct Mirror {
    address: usize,
    own: Arc<HostTexture>,
    shadow: ID3D12Resource,
    _heap: ID3D12Heap,
    target: bool,
}

/// What runs behind a submission's lists.
pub(crate) struct Work {
    to: Vec<crate::barriers::Texture>,
    back: Vec<crate::barriers::Texture>,
    compares: Vec<Compare>,
    mirrors: Vec<Mirror>,
}
// SAFETY: as above.
unsafe impl Send for Work {}

/// This frame's compares and mirrored bytes.
static FRAME: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));

/// A shadow copy for the texture at `address` whose host copy is `own`.
fn shadow_of(members: &mut HashMap<usize, Member>, address: usize, object: usize, own: &HostTexture) -> bool {
    let current = crate::regions::pool_placements();
    if members.get(&address).is_some_and(|m| m.object == object && m.placement == current) {
        return true;
    }
    members.remove(&address);
    let Some(host) = crate::host::host() else { return false };
    let Some((heap, offset, laid, placement, peers)) = super::shadow_place(address) else { return false };
    // SAFETY: a plain query of a live resource.
    let desc = unsafe { own.texture.GetDesc() };
    if !super::same(&desc, &laid) {
        C[SHADOWS_REFUSED].fetch_add(1, Relaxed);
        return false;
    }
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation in a live heap, at an offset its layout gave.
    let ok = unsafe { host.device.CreatePlacedResource(&heap, offset, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made) };
    let Some(shadow) = made.filter(|_| ok.is_ok()) else {
        C[SHADOWS_REFUSED].fetch_add(1, Relaxed);
        return false;
    };
    // SAFETY: a plain query on a live device.
    let bytes = unsafe { host.device.GetResourceAllocationInfo(0, &[desc]) }.SizeInBytes;
    C[SHADOWS_MADE].fetch_add(1, Relaxed);
    members.insert(
        address,
        Member {
            object,
            placement,
            shadow,
            heap,
            peers,
            bytes,
            target: (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0,
            multisampled: desc.SampleDesc.Count > 1,
            in_step: false,
            clobbered: false,
            took_over: false,
        },
    );
    true
}

/// A read-back buffer of `bytes`.
fn read_back(bytes: u64) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer) }
        .ok()?;
    let buffer = buffer?;
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &heap, &buffer);
    Some(buffer)
}

/// Whether every subresource of host copy `own` is in a layout that only
/// reads.
fn own_reads_only(own: &HostTexture) -> bool {
    own.layouts().iter().all(|&(_, l)| reads_only(l))
}

/// For `crate::copyback::behind`: the mirrors and compares behind `runs`,
/// the lists of one submission (none on a compute submission).
pub(crate) fn behind(runs: &[&HostList]) -> Option<Work> {
    if !on() {
        return None;
    }
    let seen = std::mem::take(&mut *SEEN.lock().unwrap_or_else(|e| e.into_inner()));
    if seen.is_empty() {
        return None;
    }
    let ids: Vec<u64> = runs.iter().map(|r| r.id()).collect();
    // SAFETY: a plain query of a live list.
    let graphics = runs.last().is_some_and(|l| unsafe { l.list.GetType() } == D3D12_COMMAND_LIST_TYPE_DIRECT);
    let mut g = MEMBERS.lock().unwrap_or_else(|e| e.into_inner());
    let members = g.get_or_insert_with(HashMap::new);
    // Each texture's barriers in this submission, in order of first use.
    struct Use {
        object: usize,
        first_into_use: bool,
        any_into_use: bool,
        all_read: bool,
        last_read: bool,
        last_at: usize,
        copy: Option<Arc<HostTexture>>,
    }
    let mut uses: Vec<(usize, Use)> = Vec::new();
    for (at, s) in seen.into_iter().enumerate() {
        if !ids.contains(&s.list) || !graphics {
            // Another submission's (or the compute queue's): out of step.
            if let Some(m) = members.get_mut(&s.address) {
                m.in_step = false;
            }
            C[COMPUTE_LEFT].fetch_add(1, Relaxed);
            continue;
        }
        let read = reads_only(s.after);
        match uses.iter_mut().find(|(a, u)| *a == s.address && u.object == s.object) {
            Some((_, u)) => {
                u.any_into_use |= s.into_use;
                u.all_read &= read;
                u.last_read = read;
                u.last_at = at;
                if s.copy.is_some() {
                    u.copy = s.copy;
                }
            }
            None => uses.push((
                s.address,
                Use {
                    object: s.object,
                    first_into_use: s.into_use,
                    any_into_use: s.into_use,
                    all_read: read,
                    last_read: read,
                    last_at: at,
                    copy: s.copy,
                },
            )),
        }
    }
    if uses.is_empty() {
        return None;
    }
    let frame = crate::frame::current();
    let mut budget = FRAME.lock().unwrap_or_else(|e| e.into_inner());
    if budget.0 != frame {
        *budget = (frame, 0, 0);
    }
    let mut work = Work { to: Vec::new(), back: Vec::new(), compares: Vec::new(), mirrors: Vec::new() };
    // The compares, hand-overs first.
    let mut candidates: Vec<&(usize, Use)> = uses
        .iter()
        .filter(|(a, u)| {
            !u.first_into_use
                && u.all_read
                && u.copy.as_ref().is_some_and(|c| c.rest().is_none() && own_reads_only(c))
                && members.get(a).is_some_and(|m| m.object == u.object && m.in_step)
        })
        .collect();
    candidates.sort_by_key(|(a, _)| !members.get(a).is_some_and(|m| m.took_over));
    for (address, u) in candidates {
        let m = members.get_mut(address).expect("filtered on it");
        let own = u.copy.clone().expect("filtered on it");
        if budget.1 >= MOST_COMPARES {
            C[COMPARES_OVER_BOUND].fetch_add(1, Relaxed);
            continue;
        }
        if m.multisampled {
            C[COMPARES_NOT_FIT].fetch_add(1, Relaxed);
            continue;
        }
        let Some(host) = crate::host::host() else { break };
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let (mut rows, mut row_bytes, mut total) = (0u32, 0u64, 0u64);
        // SAFETY: plain queries; outputs for one subresource.
        unsafe {
            let desc = own.texture.GetDesc();
            host.device.GetCopyableFootprints(
                &desc,
                0,
                1,
                0,
                Some(&mut footprint),
                Some(&mut rows),
                Some(&mut row_bytes),
                Some(&mut total),
            );
        }
        if total == 0 || total == u64::MAX || total > MOST_COMPARE_BYTES || rows == 0 {
            C[COMPARES_NOT_FIT].fetch_add(1, Relaxed);
            continue;
        }
        let (Some(a), Some(b)) = (read_back(total), read_back(total)) else {
            C[COMPARES_NOT_FIT].fetch_add(1, Relaxed);
            continue;
        };
        budget.1 += 1;
        C[COMPARES_SENT].fetch_add(1, Relaxed);
        work.compares.push(Compare {
            address: *address,
            own,
            shadow: m.shadow.clone(),
            _heap: m.heap.clone(),
            read: [a, b],
            footprint,
            rows,
            row_bytes,
            clobbered: m.clobbered,
            took_over: m.took_over,
        });
        m.took_over = false;
    }
    // The mirrors, in the order of each texture's last barrier.
    let mut order: Vec<&(usize, Use)> = uses.iter().collect();
    order.sort_by_key(|(_, u)| u.last_at);
    for (address, u) in order {
        let may_have_written = u.any_into_use || !u.all_read;
        let wants = u.last_read
            && u.copy.as_ref().is_some_and(|c| c.rest().is_none() && own_reads_only(c))
            && (may_have_written || !members.get(address).is_some_and(|m| m.object == u.object && m.in_step));
        if !wants {
            // Left in a layout that writes (or with no host copy at hand):
            // out of step until mirrored again.
            if (may_have_written || !u.last_read)
                && let Some(m) = members.get_mut(address)
            {
                m.in_step = false;
            }
            continue;
        }
        let own = u.copy.clone().expect("checked");
        if !shadow_of(members, *address, u.object, &own) {
            continue;
        }
        let m = members.get_mut(address).expect("made above");
        if budget.2 + m.bytes > MOST_MIRROR_BYTES {
            m.in_step = false;
            C[MIRRORS_OVER_BOUND].fetch_add(1, Relaxed);
            continue;
        }
        budget.2 += m.bytes;
        C[MIRRORS].fetch_add(1, Relaxed);
        C[MIRROR_MB].fetch_add(m.bytes >> 20, Relaxed);
        work.mirrors.push(Mirror {
            address: *address,
            own,
            shadow: m.shadow.clone(),
            _heap: m.heap.clone(),
            target: m.target,
        });
        m.took_over |= m.clobbered;
        m.clobbered = false;
        m.in_step = true;
        let peers = m.peers.clone();
        for p in peers {
            if let Some(peer) = members.get_mut(&p) {
                peer.clobbered = true;
                C[CLOBBERS].fetch_add(1, Relaxed);
            }
        }
    }
    drop(budget);
    drop(g);
    if work.compares.is_empty() && work.mirrors.is_empty() {
        return None;
    }
    // Each host copy taken to the copy source layout and back.
    let mut sources: Vec<&Arc<HostTexture>> = Vec::new();
    for own in work.compares.iter().map(|c| &c.own).chain(work.mirrors.iter().map(|m| &m.own)) {
        if !sources.iter().any(|s| Arc::ptr_eq(s, own)) {
            sources.push(own);
        }
    }
    let (mut to, mut back) = (Vec::new(), Vec::new());
    for own in sources {
        let (there, from) = crate::barriers::bracket(own, ACCESS_COPY_SOURCE);
        to.extend(there);
        back.extend(from);
    }
    work.to = to;
    work.back = back;
    Some(work)
}

fn location(resource: &ID3D12Resource, footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>) -> D3D12_TEXTURE_COPY_LOCATION {
    // SAFETY: the location borrows the resource (no reference taken); the
    // caller keeps it alive while the list is recorded and run.
    let borrowed = unsafe { std::mem::transmute_copy(resource) };
    match footprint {
        Some(f) => D3D12_TEXTURE_COPY_LOCATION {
            pResource: borrowed,
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f },
        },
        None => D3D12_TEXTURE_COPY_LOCATION {
            pResource: borrowed,
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        },
    }
}

impl Work {
    /// Records the work into `list`, a list of the layer's on the graphics
    /// queue behind the submission's lists (every host copy in the layouts
    /// they leave it in).
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList) {
        use crate::barriers::{layer_whole, record_layer};
        record_layer(list, &[FULL], &self.to);
        // The compares: the shadow copies as their last mirror (and any
        // peer's since) left them, before this submission's mirrors.
        if !self.compares.is_empty() {
            let there: Vec<_> = self
                .compares
                .iter()
                .map(|c| layer_whole(&c.shadow, [SYNC_COPY, SYNC_COPY], [ACCESS_COPY_DEST, ACCESS_COPY_SOURCE], [LAYOUT_COPY_DEST, LAYOUT_COPY_SOURCE], 0))
                .collect();
            record_layer(list, &[], &there);
            for c in &self.compares {
                let [a, b] = &c.read;
                // SAFETY: an open list; live resources, held with the work
                // until the list has run.
                unsafe {
                    list.CopyTextureRegion(&location(a, Some(c.footprint)), 0, 0, 0, &location(&c.own.texture, None), None);
                    list.CopyTextureRegion(&location(b, Some(c.footprint)), 0, 0, 0, &location(&c.shadow, None), None);
                }
            }
            let back: Vec<_> = self
                .compares
                .iter()
                .map(|c| layer_whole(&c.shadow, [SYNC_COPY, SYNC_COPY], [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST], [LAYOUT_COPY_SOURCE, LAYOUT_COPY_DEST], 0))
                .collect();
            record_layer(list, &[FULL], &back);
        }
        // The mirrors, one after the other (where two overlap, the later
        // one's bytes stay), each shadow copy taken into use over whatever
        // its place holds, as the title's barrier from UNDEFINED does.
        for m in &self.mirrors {
            let into_use = layer_whole(
                &m.shadow,
                [SYNC_NONE, SYNC_COPY],
                [ACCESS_NO_ACCESS, ACCESS_COPY_DEST],
                [LAYOUT_UNDEFINED, LAYOUT_COPY_DEST],
                u32::from(m.target),
            );
            record_layer(list, &[FULL], &[into_use]);
            // SAFETY: an open list; live resources of one description, held
            // with the work until the list has run.
            unsafe { list.CopyResource(&m.shadow, &m.own.texture) };
        }
        record_layer(list, &[FULL], &self.back);
    }
}

/// What waits for a list to run: the compares, and what the mirrors use.
struct Landing {
    compares: Vec<Compare>,
    _held: Vec<Mirror>,
}
// SAFETY: as above.
unsafe impl Send for Landing {}

static LANDING: Mutex<Option<HashMap<u64, Vec<Landing>>>> = Mutex::new(None);

/// The work was recorded behind `last`, the submission's last list: its
/// compares are read when that list has run ([`landed`]).
pub(crate) fn recorded(last: &HostList, work: Work) {
    let mut g = LANDING.lock().unwrap_or_else(|e| e.into_inner());
    let landing = g.get_or_insert_with(HashMap::new);
    landing.entry(last.id()).or_default().push(Landing { compares: work.compares, _held: work.mirrors });
}

/// The list behind could not be recorded: the mirrored textures are out of
/// step.
pub(crate) fn not_recorded(work: Work) {
    C[NOT_RECORDED].fetch_add(1, Relaxed);
    if let Some(m) = MEMBERS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        for a in work.mirrors.iter().map(|m| m.address).chain(work.compares.iter().map(|c| c.address)) {
            if let Some(m) = m.get_mut(&a) {
                m.in_step = false;
            }
        }
    }
}

/// The host list numbered `list` has run (`crate::host` `read_backs`): its
/// compares are read.
pub(crate) fn landed(list: u64) {
    if !on() {
        return;
    }
    let Some(done) = LANDING.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|l| l.remove(&list)) else {
        return;
    };
    for c in done.into_iter().flat_map(|l| l.compares) {
        let mut data = [std::ptr::null_mut(); 2];
        // SAFETY: read-back buffers of ours, written by the list that has
        // run, mapped whole and read within their footprint.
        let differ_at = unsafe {
            if c.read[0].Map(0, None, Some(&mut data[0])).is_err() || c.read[1].Map(0, None, Some(&mut data[1])).is_err() {
                C[MAP_FAILED].fetch_add(1, Relaxed);
                continue;
            }
            let f = c.footprint.Footprint;
            let pitch = f.RowPitch as usize;
            let row = c.row_bytes as usize;
            let mut differ_at = None;
            'rows: for z in 0..f.Depth as usize {
                for y in 0..c.rows as usize {
                    let at = c.footprint.Offset as usize + (z * c.rows as usize + y) * pitch;
                    let a = std::slice::from_raw_parts(data[0].cast::<u8>().add(at), row);
                    let b = std::slice::from_raw_parts(data[1].cast::<u8>().add(at), row);
                    if a != b {
                        differ_at = Some((z, y, a.iter().zip(b).position(|(x, y)| x != y).unwrap_or(0)));
                        break 'rows;
                    }
                }
            }
            c.read[0].Unmap(0, None);
            c.read[1].Unmap(0, None);
            differ_at
        };
        C[COMPARED].fetch_add(1, Relaxed);
        if c.took_over {
            C[HANDOVERS_COMPARED].fetch_add(1, Relaxed);
        }
        if let Some((z, y, x)) = differ_at {
            C[DIFFER].fetch_add(1, Relaxed);
            if c.clobbered {
                C[DIFFER_AFTER_PEER].fetch_add(1, Relaxed);
            }
            if SAID.fetch_add(1, Relaxed) < 8 {
                // SAFETY: a plain query of a live resource.
                let d = unsafe { c.own.texture.GetDesc() };
                tracing::warn!(
                    "alias pool verify (LARP_ALIAS_SHARE): a host copy's bytes differ from its shadow copy's in the shared \
                     heap (must be zero): member {:#x}, texture {}x{}x{} format {} flags {:#x}, first difference at slice {z} \
                     row {y} byte {x}; a peer's bytes landed on its place since its mirror: {}; its mirror was a hand-over \
                     to it: {}",
                    c.address,
                    d.Width,
                    d.Height,
                    d.DepthOrArraySize,
                    d.Format.0,
                    d.Flags.0,
                    c.clobbered,
                    c.took_over,
                );
            }
        }
    }
}

/// The figures the self-check needs.
pub(super) struct Totals {
    pub(super) compared: u64,
    pub(super) differ: u64,
    pub(super) differ_after_peer: u64,
    pub(super) handovers_compared: u64,
}

pub(super) fn totals() -> Totals {
    Totals {
        compared: C[COMPARED].load(Relaxed),
        differ: C[DIFFER].load(Relaxed),
        differ_after_peer: C[DIFFER_AFTER_PEER].load(Relaxed),
        handovers_compared: C[HANDOVERS_COMPARED].load(Relaxed),
    }
}

/// The 20 s line (`super::line`), under `verify`.
pub(super) fn line() {
    if !on() {
        return;
    }
    let c: [u64; N] = std::array::from_fn(|i| C[i].load(Relaxed));
    tracing::info!(
        handovers_compared = c[HANDOVERS_COMPARED],
        byte_compares_sent = c[COMPARES_SENT],
        byte_compares_done = c[COMPARED],
        bytes_differ = c[DIFFER],
        bytes_differ_after_peer_landed = c[DIFFER_AFTER_PEER],
        mirrors = c[MIRRORS],
        mirrored_mb = c[MIRROR_MB],
        peer_places_written_over = c[CLOBBERS],
        shadow_heaps_mb = c[SHADOW_HEAP_MB],
        shadow_copies_made = c[SHADOWS_MADE],
        shadow_copies_refused = c[SHADOWS_REFUSED],
        shadow_heaps_refused = c[SHADOW_HEAPS_REFUSED],
        mirrors_over_bound = c[MIRRORS_OVER_BOUND],
        compares_over_bound = c[COMPARES_OVER_BOUND],
        compares_not_fit = c[COMPARES_NOT_FIT],
        left_out_of_step = c[COMPUTE_LEFT],
        not_recorded = c[NOT_RECORDED],
        map_failed = c[MAP_FAILED],
        "alias pool verify, shadow copies in the shared heaps (LARP_ALIAS_SHARE=verify) since the start: bytes_differ must \
         be zero; handovers_compared must not be"
    );
}
