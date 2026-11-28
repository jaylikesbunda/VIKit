//! VIKit patch 0012 (P5a.4): Direct zero-copy `D3D12_HEAP_TYPE_GPU_UPLOAD` BAR
//! allocation for `XMemVirtualAlloc` write-combined regions.
//!
//! When `VIKIT_XMEM_DIRECT_BAR=1` and the adapter supports ReBAR (`GPUUploadHeapSupported`),
//! upfront-committed write-combined (`0x400`) allocations whose mapped BAR virtual address
//! satisfies `xmem::address_range(flags)` and alignment are handed directly to the title:
//! - 0 RAM copy (data lives once in VRAM)
//! - 0 `MEM_WRITE_WATCH` / `GetWriteWatch` queries
//! - 0 `Shadow::refresh` / hashing / memcpy / copy-back
//! - Full local VRAM bandwidth on the GPU.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

struct DirectBar {
    /// The (aligned) address handed to the title.
    cpu_start: u64,
    cpu_end: u64,
    /// GPU address of `cpu_start`.
    gpu_base: u64,
    /// Bytes from the buffer's base to `cpu_start` (alignment padding).
    pad: u64,
    /// The whole buffer's size, padding included.
    bytes: u64,
    buffer: ID3D12Resource,
}

/// Size to allocate so that a `size`-byte region at an `align`-aligned
/// address fits in a mapping that is only guaranteed 64 KiB alignment.
fn padded_size(size: u64, align: u64) -> u64 {
    let size = size.next_multiple_of(64 << 10);
    if align > (64 << 10) { size + align - (64 << 10) } else { size }
}

/// Offset from `va` to the first `align`-aligned address at or above it.
fn align_pad(va: u64, align: u64) -> u64 {
    if align <= 1 { 0 } else { va.next_multiple_of(align) - va }
}

// SAFETY: D3D12 resources are free-threaded; the persistent BAR mapping lives as long as `buffer`.
unsafe impl Send for DirectBar {}
unsafe impl Sync for DirectBar {}

static BARS: RwLock<Vec<DirectBar>> = RwLock::new(Vec::new());
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static SHADOWS_BOUND: AtomicU64 = AtomicU64::new(0);

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_XMEM_DIRECT_BAR").is_some_and(|v| v == "1"))
}

fn relax_va() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_XMEM_DIRECT_BAR_RELAX_VA").is_some_and(|v| v == "1"))
}

fn max_bytes() -> u64 {
    static MAX: OnceLock<u64> = OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("VIKIT_XMEM_DIRECT_BAR_MAX_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(1536)
            << 20
    })
}

/// Attempts to back a write-combined `XMemVirtualAlloc` directly with a `GPU_UPLOAD` BAR buffer.
/// Returns a mapped CPU virtual address inside `[lowest, highest]` (honoring `align`), or null
/// to fall back cleanly to `VirtualAlloc2`.
pub fn vikit_bar_alloc(
    size: usize,
    lowest: usize,
    highest: usize,
    align: usize,
    protect: u32,
    flags: u64,
) -> *mut c_void {
    if !enabled() || (protect & 0x400) == 0 || size < (16 << 20) {
        return std::ptr::null_mut();
    }
    // D3D12 maps the buffer at a 64 KiB multiple; the title may ask for 2 MiB
    // (`XMEM_2MB_ALIGN`), so the buffer is made larger by the difference and the
    // title gets the first aligned address in it.
    if !align.is_power_of_two() && align != 0 {
        return std::ptr::null_mut();
    }
    let aligned_size = (size as u64).next_multiple_of(64 << 10);
    let alloc_size = padded_size(size as u64, align as u64);
    let current = ALLOC_BYTES.load(Relaxed);
    if current.saturating_add(alloc_size) > max_bytes() {
        tracing::info!(
            size_mb = alloc_size >> 20,
            used_mb = current >> 20,
            max_mb = max_bytes() >> 20,
            "vikit P5a.4 direct BAR: skipped (over VIKIT_XMEM_DIRECT_BAR_MAX_MB)"
        );
        return std::ptr::null_mut();
    }
    let Some(host) = crate::host::host() else {
        return std::ptr::null_mut();
    };
    if !host.mapped_card_memory() {
        return std::ptr::null_mut();
    }
    let Some((buffer, data)) = host.mapped_card_buffer(alloc_size, true) else {
        tracing::warn!(size_mb = alloc_size >> 20, "vikit P5a.4 direct BAR: GPU_UPLOAD allocation failed, falling back to RAM");
        return std::ptr::null_mut();
    };
    let pad = align_pad(data as u64, align as u64);
    let va = data as usize + pad as usize;
    let end = va.saturating_add(size.saturating_sub(1));
    let align_ok = (pad + aligned_size <= alloc_size) && (align == 0 || va.is_multiple_of(align));
    // Memory the GPU reads by address (any of the bandwidth tiers
    // `XMEM_STD_BW_*`/`XMEM_GPU_OPTBW_*`, all with bit 0x80) must keep the
    // title's range: console GPU addresses are 40-bit, and the title's
    // structure builder refuses a structure above (`DestAccelerationStructureData
    // can not have more than 40b of address set`, then E_INVALIDARG thrown).
    let gpu_addressed = flags & 0x80 != 0;
    let eff_highest = if relax_va() && (flags & 4) == 0 && !gpu_addressed { (1usize << 47) - 1 } else { highest };
    let range_ok = va >= lowest && end <= eff_highest && end >= va;
    if !range_ok || !align_ok {
        tracing::warn!(
            va = format_args!("{va:#x}"),
            size = format_args!("{size:#x}"),
            lowest = format_args!("{lowest:#x}"),
            highest = format_args!("{highest:#x}"),
            align = format_args!("{align:#x}"),
            protect = format_args!("{protect:#x}"),
            flags = format_args!("{flags:#x}"),
            "vikit P5a.4 direct BAR: mapped VA outside xmem address_range/alignment, falling back to RAM"
        );
        // SAFETY: buffer was just mapped by mapped_card_buffer.
        unsafe { buffer.Unmap(0, None) };
        drop(buffer);
        return std::ptr::null_mut();
    }
    // SAFETY: live committed GPU_UPLOAD buffer.
    let gpu_base = unsafe { buffer.GetGPUVirtualAddress() } + pad;
    crate::host::name(&buffer, || format!("vikit direct BAR {va:#x}+{aligned_size:#x}"));
    ALLOC_BYTES.fetch_add(alloc_size, Relaxed);
    BARS.write().unwrap_or_else(|e| e.into_inner()).push(DirectBar {
        cpu_start: va as u64,
        cpu_end: (va as u64).saturating_add(aligned_size),
        gpu_base,
        pad,
        bytes: alloc_size,
        buffer,
    });
    tracing::info!(
        va = format_args!("{va:#x}"),
        gpu = format_args!("{gpu_base:#x}"),
        size_mb = aligned_size >> 20,
        pad_kb = pad >> 10,
        protect = format_args!("{protect:#x}"),
        flags = format_args!("{flags:#x}"),
        "vikit P5a.4 direct BAR: handed GPU_UPLOAD VRAM directly to xmem (zero RAM copy, zero write-watch, zero refresh)"
    );
    // The aligned address inside the mapping, not the mapping's base.
    va as *mut c_void
}

/// If `[start, start + len)` lies inside a Direct BAR allocation, returns
/// `(buffer, gpu_address_of_start, byte_offset_from_buffer_base)`.
pub(crate) fn find(start: u64, len: u64) -> Option<(ID3D12Resource, u64, u64)> {
    let end = start.checked_add(len.max(1))?;
    let bars = BARS.read().unwrap_or_else(|e| e.into_inner());
    for b in bars.iter() {
        if b.cpu_start <= start && end <= b.cpu_end {
            let offset = start - b.cpu_start;
            SHADOWS_BOUND.fetch_add(1, Relaxed);
            return Some((b.buffer.clone(), b.gpu_base + offset, b.pad + offset));
        }
    }
    None
}

/// Releases a Direct BAR region if `at` matches its base address.
pub fn vikit_bar_free(at: usize) -> bool {
    let mut bars = BARS.write().unwrap_or_else(|e| e.into_inner());
    let Some(ix) = bars.iter().position(|b| b.cpu_start == at as u64) else {
        return false;
    };
    let bar = bars.swap_remove(ix);
    ALLOC_BYTES.fetch_sub(bar.bytes, Relaxed);
    crate::host::retire(bar);
    true
}

pub(crate) fn stats() -> (u64, u64, u64) {
    let n = BARS.read().unwrap_or_else(|e| e.into_inner()).len() as u64;
    (n, ALLOC_BYTES.load(Relaxed), SHADOWS_BOUND.load(Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_2mib_aligned_region_fits_in_a_64kib_aligned_mapping() {
        let (size, align) = (0x4fd0_0000u64, 2u64 << 20);
        let alloc = padded_size(size, align);
        // Every 64 KiB-aligned mapping address leaves room for the region.
        for va in [0x21d_04c1_0000u64, 0x21d_0420_0000, 0x21d_041f_0000, 0x21d_0401_0000] {
            let pad = align_pad(va, align);
            assert!((va + pad).is_multiple_of(align), "{va:#x}");
            assert!(pad + size <= alloc, "{va:#x}");
        }
        assert_eq!(padded_size(size, 64 << 10), size);
        assert_eq!(padded_size(size, 0), size);
        assert_eq!(align_pad(0x21d_04c1_0000, 0), 0);
    }

    #[test]
    fn probe_gpu_upload_bar_va() {
        let Some(host) = crate::host::host() else {
            eprintln!("probe_gpu_upload_bar_va: no host D3D12 device");
            return;
        };
        let supported = host.mapped_card_memory();
        eprintln!("probe_gpu_upload_bar_va: GPUUploadHeapSupported={supported}");
        if !supported {
            return;
        }
        let size = 64u64 << 20;
        let Some((buf, ptr)) = host.mapped_card_buffer(size, true) else {
            eprintln!("probe_gpu_upload_bar_va: mapped_card_buffer(64 MiB, uav=true) returned None");
            return;
        };
        let va = ptr as u64;
        let gpu = unsafe { buf.GetGPUVirtualAddress() };
        let fits_40bit = va >= (1u64 << 32) && va + size <= (1u64 << 40);
        let fits_47bit = va >= (1u64 << 32) && va + size <= (1u64 << 47);
        eprintln!(
            "probe_gpu_upload_bar_va: 64 MiB UAV BAR mapped at cpu_va={va:#x} gpu_va={gpu:#x} fits_40bit={fits_40bit} fits_47bit={fits_47bit} align_2m={}",
            va % (2 << 20) == 0
        );
        // Verify CPU write works directly through mapped BAR pointer.
        unsafe {
            std::ptr::write_volatile(ptr, 0x5Au8);
            buf.Unmap(0, None);
        }
        drop(buf);
    }
}
