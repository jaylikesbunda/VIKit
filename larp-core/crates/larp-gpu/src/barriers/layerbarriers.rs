//! `LARP_LAYER_BARRIERS`: resource scopes for the layer's own barrier waits.
//!
//! The copy-owned and indirect-clamp waits were recorded as global barriers:
//! correct for every resource, but ordering work that the copy or clamp does
//! not touch. Where the resource is known, a buffer barrier gives the same
//! edge for that resource without making unrelated shading or copies take part.
//!
//! `=verify` keeps the global barrier authoritative and counts what `=1`
//! would change. For sampled copy and clamp resources it also copies bytes at
//! the point the narrowed barrier would have stood and again behind the full
//! drain, into two read-back buffers held with the list; the drop compares
//! them after the list has run. `mismatches` must stay 0.

use super::{
    ACCESS_CONSTANT_BUFFER, ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_INDEX_BUFFER,
    ACCESS_INDIRECT_ARGUMENT, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS,
    ACCESS_VERTEX_BUFFER, Buffer, HostList, SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY,
    SYNC_EXECUTE_INDIRECT, SYNC_INDEX_INPUT, Wait,
};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    On,
    Verify,
}

fn setting(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("verify") => Mode::Verify,
        Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") => Mode::On,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = setting(std::env::var("LARP_LAYER_BARRIERS").ok().as_deref());
        match mode {
            Mode::On => tracing::warn!("LARP_LAYER_BARRIERS: known copy and clamp resources use buffer-scoped barriers"),
            Mode::Verify => tracing::warn!(
                "LARP_LAYER_BARRIERS=verify: full barriers stay authoritative; scoped decisions and sampled contents are checked"
            ),
            Mode::Off => {}
        }
        mode
    })
}

pub(crate) const COPY_BEFORE: usize = 0;
pub(crate) const COPY_BETWEEN: usize = 1;
pub(crate) const COPY_AFTER: usize = 2;
pub(crate) const CLAMP_AFTER: usize = 3;
pub(crate) const BUFFER_ENTRY: usize = 4;
const CAUSES: usize = 5;
const NAMES: [&str; CAUSES] = [
    "copy-before",
    "copy-between",
    "copy-after",
    "clamp-after",
    "buffer-entry",
];

static SEEN: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static SCOPED: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static FULL: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static VERIFY_WOULD_SCOPE: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static VERIFY_UNRESOLVED: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static VERIFY_TICKETS: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static VERIFY_SAMPLES: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static VERIFY_MISMATCHED: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static BUFFER_REASONS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static SAMPLES: AtomicU64 = AtomicU64::new(0);
static SAMPLE_BYTES: AtomicU64 = AtomicU64::new(0);
static MISMATCHES: AtomicU64 = AtomicU64::new(0);
static MISMATCHED_SAMPLES: AtomicU64 = AtomicU64::new(0);

fn inc(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

fn cause_seen(cause: usize) {
    inc(&SEEN[cause]);
}

/// A title buffer barrier fell back to a global because the layer cannot
/// prove which host buffer it names. Counted for the per-cause report; no
/// behaviour changes until that mapping is proved.
pub(crate) fn buffer_entry_fallback(reason: usize) {
    cause_seen(BUFFER_ENTRY);
    inc(&FULL[BUFFER_ENTRY]);
    inc(&VERIFY_UNRESOLVED[BUFFER_ENTRY]);
    inc(&BUFFER_REASONS[reason.min(BUFFER_REASONS.len() - 1)]);
}

fn count_global_cause(wait: Wait) {
    match wait {
        Wait::CopyBefore => cause_seen(COPY_BEFORE),
        Wait::CopyBetween => cause_seen(COPY_BETWEEN),
        Wait::CopyAfter => cause_seen(COPY_AFTER),
        Wait::ClampAfter => cause_seen(CLAMP_AFTER),
        _ => {}
    }
}

fn full(list: &HostList, wait: Wait, cause: usize) {
    inc(&FULL[cause]);
    super::wait(list, wait);
}

fn record_buffers(list: &HostList, wait: Wait, cause: usize, buffers: &mut [Buffer]) {
    list.noted_barrier();
    count_global_cause(wait);
    inc(&SCOPED[cause]);
    #[cfg(feature = "diagnostics")]
    {
        crate::passes::by(wait.site());
        super::recorded(list, wait.site());
    }
    super::record_for_list(list, &mut [], buffers, &[]);
}

fn buffer_use_before() -> u32 {
    // Host copies of title memory can be shader, fixed-function and indirect
    // sources as well as copy sources or destinations. The old global named
    // only shader writes before; the scoped buffer barrier names every way
    // the copy's source or destination can already be in use.
    ACCESS_SHADER_RESOURCE
        | ACCESS_UNORDERED_ACCESS
        | ACCESS_VERTEX_BUFFER
        | ACCESS_CONSTANT_BUFFER
        | ACCESS_INDEX_BUFFER
        | ACCESS_INDIRECT_ARGUMENT
        | ACCESS_COPY_SOURCE
        | ACCESS_COPY_DEST
}

fn buffer_use_after() -> u32 {
    ACCESS_SHADER_RESOURCE
        | ACCESS_UNORDERED_ACCESS
        | ACCESS_VERTEX_BUFFER
        | ACCESS_CONSTANT_BUFFER
        | ACCESS_INDEX_BUFFER
        | ACCESS_INDIRECT_ARGUMENT
        | ACCESS_COPY_SOURCE
}

fn copy_before_buffers(source: &ID3D12Resource, dest: Option<&ID3D12Resource>) -> Vec<Buffer> {
    let before = [
        SYNC_ALL_SHADING | SYNC_INDEX_INPUT | SYNC_EXECUTE_INDIRECT | SYNC_COPY,
        SYNC_COPY,
    ];
    let same = dest.is_some_and(|d| d.as_raw() == source.as_raw());
    let source_after = if same {
        ACCESS_COPY_SOURCE | ACCESS_COPY_DEST
    } else {
        ACCESS_COPY_SOURCE
    };
    let mut out = vec![Buffer::whole(
        source,
        before,
        [buffer_use_before(), source_after],
    )];
    if let Some(dest) = dest.filter(|d| d.as_raw() != source.as_raw()) {
        out.push(Buffer::whole(
            dest,
            before,
            [buffer_use_before(), ACCESS_COPY_DEST],
        ));
    }
    out
}

fn copy_after_buffer(dest: &ID3D12Resource) -> Buffer {
    Buffer::whole(
        dest,
        [
            SYNC_COPY,
            SYNC_ALL_SHADING | SYNC_INDEX_INPUT | SYNC_EXECUTE_INDIRECT | SYNC_COPY,
        ],
        [ACCESS_COPY_DEST, buffer_use_after()],
    )
}

fn copy_between_buffers(through: &ID3D12Resource, copied: &ID3D12Resource) -> [Buffer; 2] {
    // The first copy reads the copied buffer while the second writes its
    // destination range (the original global's edge). It also writes the
    // scratch the second copy reads; the legacy state transition is left in
    // place, and this explicit edge is the enhanced-barrier form of it.
    [
        Buffer::whole(
            copied,
            [SYNC_COPY, SYNC_COPY],
            [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST],
        ),
        Buffer::whole(
            through,
            [SYNC_COPY, SYNC_COPY],
            [ACCESS_COPY_DEST, ACCESS_COPY_SOURCE],
        ),
    ]
}

fn clamp_after_buffer(scratch: &ID3D12Resource) -> Buffer {
    Buffer::whole(
        scratch,
        [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
        [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
    )
}

// One barrier in this many is content-sampled in verify mode.
const VERIFY_EVERY: u64 = 8;
const VERIFY_BYTES: u64 = 4096;

struct Sample {
    early: ID3D12Resource,
    late: ID3D12Resource,
    early_at: *const u8,
    late_at: *const u8,
    bytes: u64,
    cause: usize,
}

// SAFETY: the resources are free-threaded. Their mappings are written by the
// GPU and read only when the owning list is reset after running, as HostList::hold
// guarantees; no other CPU access occurs meanwhile.
unsafe impl Send for Sample {}

impl Drop for Sample {
    fn drop(&mut self) {
        if self.early_at.is_null() || self.late_at.is_null() || self.bytes == 0 {
            return;
        }
        // SAFETY: both pointers map `bytes` of their read-back buffers, held
        // by this object until the list's GPU work is complete.
        let (a, b) = unsafe {
            (
                std::slice::from_raw_parts(self.early_at, self.bytes as usize),
                std::slice::from_raw_parts(self.late_at, self.bytes as usize),
            )
        };
        let mismatches = a.iter().zip(b).filter(|(x, y)| x != y).count() as u64;
        inc(&SAMPLES);
        inc(&VERIFY_SAMPLES[self.cause]);
        SAMPLE_BYTES.fetch_add(self.bytes, Ordering::Relaxed);
        MISMATCHES.fetch_add(mismatches, Ordering::Relaxed);
        if mismatches != 0 {
            inc(&MISMATCHED_SAMPLES);
            inc(&VERIFY_MISMATCHED[self.cause]);
            tracing::error!(
                "LARP_LAYER_BARRIERS=verify: {} sample differs at the narrowed and drained points: {} bytes of {} (mismatches must be 0)",
                NAMES[self.cause],
                mismatches,
                self.bytes,
            );
        }
    }
}

fn sample_prepare(
    list: &HostList,
    resource: &ID3D12Resource,
    cause: usize,
    offset: u64,
) -> Option<Sample> {
    if VERIFY_TICKETS[cause].fetch_add(1, Ordering::Relaxed) % VERIFY_EVERY != 0 {
        return None;
    }
    let host = crate::host::host()?;
    // SAFETY: a plain descriptor query of a live buffer.
    let width = unsafe { resource.GetDesc() }.Width;
    let bytes = width.saturating_sub(offset).min(VERIFY_BYTES);
    if bytes == 0 {
        return None;
    }
    let early = host.read_back_buffer(crate::hostmem::Pool::Diagnostics, bytes)?;
    let late = host.read_back_buffer(crate::hostmem::Pool::Diagnostics, bytes)?;
    let (mut early_at, mut late_at) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: read-back buffers may stay mapped for reading.
    unsafe {
        early.Map(0, None, Some(&mut early_at)).ok()?;
        late.Map(0, None, Some(&mut late_at)).ok()?;
    }
    let _ = list;
    Some(Sample {
        early,
        late,
        early_at: early_at.cast(),
        late_at: late_at.cast(),
        bytes,
        cause,
    })
}

fn sample_copy_early(list: &HostList, sample: &Sample, resource: &ID3D12Resource, offset: u64) {
    // SAFETY: both ranges are whole buffers of at least `bytes`; the sample
    // read-back is in copy-dest state and held with the list.
    unsafe {
        list.list
            .CopyBufferRegion(&sample.early, 0, resource, offset, sample.bytes);
    }
}

fn sample_copy_late(list: &HostList, sample: Sample, resource: &ID3D12Resource, offset: u64) {
    // SAFETY: as `sample_copy_early`.
    unsafe {
        list.list
            .CopyBufferRegion(&sample.late, 0, resource, offset, sample.bytes);
    }
    list.hold(Box::new(sample));
}

fn verify_or_full(
    list: &HostList,
    wait: Wait,
    cause: usize,
    resource: &ID3D12Resource,
    offset: u64,
    narrowed: &mut [Buffer],
) {
    inc(&VERIFY_WOULD_SCOPE[cause]);
    let sample = sample_prepare(list, resource, cause, offset);
    if let Some(sample) = &sample {
        // Emit the exact narrowed buffer barrier before the early read-back so
        // `sample.early` captures the bytes at the point the narrowed barrier
        // stands (not before any barrier at all, which raced with in-flight
        // writes on `copy_after`).
        super::record_for_list(list, &mut [], narrowed, &[]);
        sample_copy_early(list, sample, resource, offset);
    }
    full(list, wait, cause);
    if let Some(sample) = sample {
        sample_copy_late(list, sample, resource, offset);
    }
}

pub(crate) fn copy_before(
    list: &HostList,
    source: &ID3D12Resource,
    source_at: u64,
    dest: Option<&ID3D12Resource>,
) {
    match mode() {
        Mode::Off => {
            cause_seen(COPY_BEFORE);
            super::wait(list, Wait::CopyBefore);
        }
        Mode::Verify => {
            cause_seen(COPY_BEFORE);
            let mut buffers = copy_before_buffers(source, dest);
            verify_or_full(list, Wait::CopyBefore, COPY_BEFORE, source, source_at, &mut buffers);
        }
        Mode::On => {
            let mut buffers = copy_before_buffers(source, dest);
            record_buffers(list, Wait::CopyBefore, COPY_BEFORE, &mut buffers);
        }
    }
}

/// The destination half of `copy_before` where the source is a texture and
/// already has a texture barrier of its own.
pub(crate) fn copy_before_dest(list: &HostList, dest: &ID3D12Resource, dest_at: u64) {
    match mode() {
        Mode::Off => {
            cause_seen(COPY_BEFORE);
            super::wait(list, Wait::CopyBefore);
        }
        Mode::Verify => {
            cause_seen(COPY_BEFORE);
            let before = [
                SYNC_ALL_SHADING | SYNC_INDEX_INPUT | SYNC_EXECUTE_INDIRECT | SYNC_COPY,
                SYNC_COPY,
            ];
            let mut buffers = [Buffer::whole(
                dest,
                before,
                [buffer_use_before(), ACCESS_COPY_DEST],
            )];
            verify_or_full(list, Wait::CopyBefore, COPY_BEFORE, dest, dest_at, &mut buffers);
        }
        Mode::On => {
            let before = [
                SYNC_ALL_SHADING | SYNC_INDEX_INPUT | SYNC_EXECUTE_INDIRECT | SYNC_COPY,
                SYNC_COPY,
            ];
            let mut buffers = [Buffer::whole(
                dest,
                before,
                [buffer_use_before(), ACCESS_COPY_DEST],
            )];
            record_buffers(list, Wait::CopyBefore, COPY_BEFORE, &mut buffers);
        }
    }
}

pub(crate) fn copy_after(list: &HostList, dest: &ID3D12Resource, dest_at: u64) {
    match mode() {
        Mode::Off => {
            cause_seen(COPY_AFTER);
            super::wait(list, Wait::CopyAfter);
        }
        Mode::Verify => {
            cause_seen(COPY_AFTER);
            let mut buffers = [copy_after_buffer(dest)];
            verify_or_full(list, Wait::CopyAfter, COPY_AFTER, dest, dest_at, &mut buffers);
        }
        Mode::On => {
            let mut buffers = [copy_after_buffer(dest)];
            record_buffers(list, Wait::CopyAfter, COPY_AFTER, &mut buffers);
        }
    }
}

pub(crate) fn copy_between(list: &HostList, through: &ID3D12Resource, copied: &ID3D12Resource) {
    match mode() {
        Mode::Off => {
            cause_seen(COPY_BETWEEN);
            super::wait(list, Wait::CopyBetween);
        }
        Mode::Verify => {
            cause_seen(COPY_BETWEEN);
            let mut buffers = copy_between_buffers(through, copied);
            verify_or_full(list, Wait::CopyBetween, COPY_BETWEEN, through, 0, &mut buffers);
        }
        Mode::On => {
            let mut buffers = copy_between_buffers(through, copied);
            record_buffers(list, Wait::CopyBetween, COPY_BETWEEN, &mut buffers);
        }
    }
}

pub(crate) fn clamp_after(list: &HostList, scratch: &ID3D12Resource, scratch_at: u64) {
    match mode() {
        Mode::Off => {
            cause_seen(CLAMP_AFTER);
            super::wait(list, Wait::ClampAfter);
        }
        Mode::Verify => {
            cause_seen(CLAMP_AFTER);
            let mut b = clamp_after_buffer(scratch);
            // `sample_copy_early` reads `scratch` via `CopyBufferRegion`; add
            // copy sync/access in verify mode so the read-back itself does not
            // race with the clamp compute write.
            b.sync[1] |= SYNC_COPY;
            b.access[1] |= ACCESS_COPY_SOURCE;
            let mut buffers = [b];
            verify_or_full(list, Wait::ClampAfter, CLAMP_AFTER, scratch, scratch_at, &mut buffers);
        }
        Mode::On => {
            let mut buffers = [clamp_after_buffer(scratch)];
            record_buffers(list, Wait::ClampAfter, CLAMP_AFTER, &mut buffers);
        }
    }
}

pub(crate) fn report() {
    if !SEEN.iter().any(|v| v.load(Ordering::Relaxed) != 0) {
        return;
    }
    let part = |cause: usize| {
        format!(
            "{} seen {} scoped {} full {} verify-would-scope {} unresolved {} samples {} mismatched {}",
            NAMES[cause],
            SEEN[cause].load(Ordering::Relaxed),
            SCOPED[cause].load(Ordering::Relaxed),
            FULL[cause].load(Ordering::Relaxed),
            VERIFY_WOULD_SCOPE[cause].load(Ordering::Relaxed),
            VERIFY_UNRESOLVED[cause].load(Ordering::Relaxed),
            VERIFY_SAMPLES[cause].load(Ordering::Relaxed),
            VERIFY_MISMATCHED[cause].load(Ordering::Relaxed),
        )
    };
    tracing::info!(
        "barriers: layer barriers (LARP_LAYER_BARRIERS): {}; {}; {}; {}; {}; buffer-entry fallback reasons (barriers-off, null-resource, unknown-values, no-access, non-buffer-access, no-proved-host-copy) {:?}; samples {} bytes {} mismatches {} mismatched-samples {} (mismatches must be 0)",
        part(COPY_BEFORE),
        part(COPY_BETWEEN),
        part(COPY_AFTER),
        part(CLAMP_AFTER),
        part(BUFFER_ENTRY),
        BUFFER_REASONS
            .iter()
            .map(|v| v.load(Ordering::Relaxed))
            .collect::<Vec<_>>(),
        SAMPLES.load(Ordering::Relaxed),
        SAMPLE_BYTES.load(Ordering::Relaxed),
        MISMATCHES.load(Ordering::Relaxed),
        MISMATCHED_SAMPLES.load(Ordering::Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_values() {
        assert_eq!(setting(None), Mode::Off);
        assert_eq!(setting(Some("")), Mode::Off);
        assert_eq!(setting(Some("0")), Mode::Off);
        assert_eq!(setting(Some("off")), Mode::Off);
        assert_eq!(setting(Some("1")), Mode::On);
        assert_eq!(setting(Some("on")), Mode::On);
        assert_eq!(setting(Some("verify")), Mode::Verify);
    }
}
