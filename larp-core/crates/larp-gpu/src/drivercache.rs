//! `LARP_DRIVER_CACHE_TRIM=report|1|<seconds>`: the graphics driver's
//! shader cache files, mapped into the process, kept out of its working set
//! (R2 of RESEARCH-RAM-28GB-6DEC.md; ported from the newer source tree's
//! module of this name, with a report mode, counters and a re-check of each
//! view before each piece).
//!
//! The driver maps its disk cache of compiled shaders whole into the
//! process (a file under `...\NVIDIA\DXCache\`), and the pages it has read
//! stay in the process's working set: in the newer tree's run, views of 8
//! and 2 GB with 6.9 GB of them in memory of a working set of 17.5 GB, while
//! the PC had under 1 GB available. They are pages of a file, shared, so no
//! private column shows them. The driver reads most of its file at the
//! start and afterwards only the entries of the pipelines it makes.
//!
//! So each view is taken out of the working set once, at the first look
//! that finds it. A thread of its own looks [`LOOKS`] times, the switch's
//! seconds apart (60 for `report` and `1`), then ends. `VirtualUnlock` on
//! memory that is not locked takes the pages out of the working set: clean
//! file pages go to the standby list, still in RAM and counted available;
//! a later read is a soft fault (or a read of the file if the system reused
//! the page). Pieces of [`PIECE`] bytes with a 2 ms pause between, so other
//! threads' page faults do not wait on the working set's lock for long.
//!
//! - `report`: each look finds the views and measures how much of them is
//!   in the working set (`QueryWorkingSetEx` in pieces); nothing is taken out.
//! - `1` (or a number of seconds of 2 and up): as `report`, and each new
//!   view is taken out; the next looks measure what came back.
//!
//! Counters (a line a look and one at exit): views, mapped MB, resident MB
//! before and after, MB taken out (released), MB of released views back in
//! the working set at the next look (the driver reading entries again:
//! expected small, not zero); MUST BE ZERO: pieces not taken out because the
//! range was no longer that view when its turn came (a view the driver let
//! go between the look and the trim: nothing of it is touched then).
//!
//! Cost: none with the switch unset. On: a thread that wakes [`LOOKS`]
//! times; each look one `VirtualQuery` walk of the address space and one
//! `QueryWorkingSetEx` per 64 MiB of the views (printed in ms).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Looks for views, then the thread ends.
const LOOKS: u32 = 5;
const PIECE: usize = 64 << 20;
const PAGE: usize = 4096;

/// Mode for `LARP_STREAM_FAST`: enables O(log N) driver-cache VAS scan + idle
/// thread priority + skip `QueryWorkingSetEx` in trim mode, `mips` read-buffer
/// pool, and `texheap` allocation info cache & narrow search. Off when unset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StreamFastMode {
    Off,
    On,
    Verify,
}

fn parse_stream_fast_mode(raw: Option<&str>) -> StreamFastMode {
    match raw.map(str::trim).unwrap_or("") {
        "1" | "on" | "ON" | "true" | "TRUE" => StreamFastMode::On,
        "verify" | "VERIFY" | "report" | "REPORT" => StreamFastMode::Verify,
        _ => StreamFastMode::Off,
    }
}

pub(crate) fn stream_fast_mode() -> StreamFastMode {
    static MODE: std::sync::OnceLock<StreamFastMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| parse_stream_fast_mode(std::env::var("LARP_STREAM_FAST").ok().as_deref()))
}

#[inline]
pub(crate) fn stream_fast_on() -> bool {
    stream_fast_mode() != StreamFastMode::Off
}

/// Seconds between looks and whether views are taken out; `None` off.
fn switch() -> Option<(u64, bool)> {
    let v = std::env::var("LARP_DRIVER_CACHE_TRIM").ok()?;
    match v.trim() {
        "report" => Some((60, false)),
        "1" => Some((60, true)),
        s => s.parse::<u64>().ok().filter(|&n| n >= 2).map(|n| (n, true)),
    }
}

/// Views at the last look, their mapped bytes, their resident bytes at the
/// last look (after any trim), bytes taken out since the start, bytes of
/// released views back in the working set at later looks, pieces skipped
/// as the range was no longer that view (must be 0).
static FIG: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static LOOKED: AtomicU64 = AtomicU64::new(0);

/// For `crate::ramacct`: views, mapped bytes, resident at the last look,
/// taken out since the start, back since; `None` before a look.
pub(crate) fn figures() -> Option<[u64; 5]> {
    (LOOKED.load(Relaxed) > 0).then(|| std::array::from_fn(|i| FIG[i].load(Relaxed)))
}

/// Whether a mapped file is the driver's shader cache, by its path as the
/// system gives it (`\Device\HarddiskVolumeN\...\NVIDIA\DXCache\x.nvph`).
pub(crate) fn is_driver_cache(path: &str) -> bool {
    path.to_ascii_lowercase().contains("\\nvidia\\dxcache\\")
}

/// Starts the thread once, if the switch asks (`crate::ramacct::second`).
pub(crate) fn start() {
    let Some((every, trim)) = switch() else { return };
    tracing::info!(
        "LARP_DRIVER_CACHE_TRIM: the driver's shader cache views {} ({LOOKS} looks {every} s apart)",
        if trim { "taken out of the working set once each" } else { "measured, not taken out (report)" }
    );
    crate::stall::on_exit(at_exit);
    let _ = std::thread::Builder::new().name("larp driver cache".into()).spawn(move || run(every, trim));
}

fn run(every: u64, trim: bool) {
    let fast = stream_fast_on();
    if fast {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE};
        // SAFETY: lowers priority of this maintenance thread so VAS walks never
        // preempt title or D3D12 recording threads.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
        }
    }
    let mut done: Vec<(usize, usize)> = Vec::new();
    for look in 1..=LOOKS {
        std::thread::sleep(Duration::from_secs(every));
        let t0 = Instant::now();
        let views = find();
        let mapped: u64 = views.iter().map(|v| v.1 as u64).sum();
        // What came back in views taken out at earlier looks (still mapped).
        // When `LARP_STREAM_FAST` is active in trim mode, skip `QueryWorkingSetEx`
        // (which holds the process working-set lock across multi-GiB DXCache views).
        let back: u64 = if fast && trim {
            0
        } else {
            done.iter().filter(|d| views.contains(d)).map(|&(b, l)| resident(b, l)).sum()
        };
        FIG[4].fetch_add(back, Relaxed);
        let fresh: Vec<(usize, usize)> = views.iter().filter(|v| !done.iter().any(|d| d.0 == v.0)).copied().collect();
        let before: u64 = if fast && trim {
            0
        } else {
            fresh.iter().map(|&(b, l)| resident(b, l)).sum()
        };
        let ws_before = crate::ramacct::process()[1];
        let mut after = before;
        let mut skipped = 0;
        if trim && !fresh.is_empty() {
            for &(base, len) in &fresh {
                skipped += take_out(base, len);
            }
            if !(fast && trim) {
                after = fresh.iter().map(|&(b, l)| resident(b, l)).sum();
            }
            done.extend(fresh.iter().copied());
            FIG[3].fetch_add(before.saturating_sub(after), Relaxed);
            FIG[5].fetch_add(skipped, Relaxed);
        }
        let ws_after = crate::ramacct::process()[1];
        // Every view is either new at this look or taken out earlier.
        let all_resident = back + after;
        FIG[0].store(views.len() as u64, Relaxed);
        FIG[1].store(mapped, Relaxed);
        FIG[2].store(all_resident, Relaxed);
        LOOKED.store(u64::from(look), Relaxed);
        let mb = |b: u64| b >> 20;
        tracing::info!(
            "driver shader cache (LARP_DRIVER_CACHE_TRIM), look {look} of {LOOKS}: {} views of {} MB mapped; new views {} \
             with {} MB in the working set{}; views taken out earlier back in the working set {} MB; working set {} -> \
             {} MB; pieces skipped as the range was no longer that view {} (must be 0); {} ms",
            views.len(),
            mb(mapped),
            fresh.len(),
            mb(before),
            if trim && !fresh.is_empty() {
                format!(", {} MB after taking them out ({} MB released)", mb(after), mb(before.saturating_sub(after)))
            } else if trim {
                String::new()
            } else {
                " (report: left in)".to_owned()
            },
            mb(back),
            mb(ws_before),
            mb(ws_after),
            skipped,
            t0.elapsed().as_millis(),
        );
    }
}

fn at_exit() {
    if LOOKED.load(Relaxed) == 0 {
        return;
    }
    let f: [u64; 6] = std::array::from_fn(|i| FIG[i].load(Relaxed));
    tracing::info!(
        "driver shader cache (LARP_DRIVER_CACHE_TRIM) at exit: {} looks; {} views of {} MB mapped at the last; released \
         since the start {} MB; back in the working set at later looks {} MB; pieces skipped as the range was no longer \
         that view {} (must be 0)",
        LOOKED.load(Relaxed),
        f[0],
        f[1] >> 20,
        f[3] >> 20,
        f[4] >> 20,
        f[5],
    );
}

fn query(at: usize) -> Option<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    (unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

/// Skips the rest of `alloc_base` in O(log N) `VirtualQuery` calls via
/// galloping + binary search instead of walking every 4K/64K sub-region.
fn skip_allocation(alloc_base: usize, from: usize) -> usize {
    let mut lo = from;
    let mut step = 64usize << 10;
    let mut hi: Option<usize> = None;
    while let Some(probe) = lo.checked_add(step) {
        if let Some(m) = query(probe)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            step = step.saturating_mul(2).min(1usize << 30);
        } else {
            hi = Some(probe);
            break;
        }
    }
    let Some(mut hi) = hi else {
        return lo;
    };
    while lo < hi {
        let mid = lo + ((hi - lo) / 2);
        let aligned = mid & !(PAGE - 1);
        if aligned <= lo {
            if let Some(m) = query(lo)
                && m.AllocationBase as usize == alloc_base
            {
                lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            }
            break;
        }
        if let Some(m) = query(aligned)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        } else {
            hi = aligned;
        }
    }
    lo
}

/// The views of the driver's shader cache in the process: base and length.
pub(crate) fn find() -> Vec<(usize, usize)> {
    use windows_sys::Win32::System::Memory::MEM_MAPPED;
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let fast = stream_fast_on();
    let mut views = Vec::new();
    let mut at = 0usize;
    let mut name = [0u16; 1024];
    while let Some(m) = query(at) {
        let base = m.BaseAddress as usize;
        let alloc = m.AllocationBase as usize;
        // One entry per view: its first region (a view's regions share its allocation base).
        if m.Type == MEM_MAPPED && alloc == base {
            // SAFETY: our own process; `name` holds that many characters.
            let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), base as *const _, name.as_mut_ptr(), name.len() as u32) };
            if n > 0 && is_driver_cache(&String::from_utf16_lossy(&name[..n as usize])) {
                let len = if fast {
                    skip_allocation(base, base.saturating_add(m.RegionSize)).saturating_sub(base)
                } else {
                    view_len(base)
                };
                views.push((base, len));
                if fast && len > 0 {
                    match base.checked_add(len) {
                        Some(next) if next > at => {
                            at = next;
                            continue;
                        }
                        _ => break,
                    }
                }
            }
        }
        let next = match base.checked_add(m.RegionSize) {
            Some(n) if n > at => n,
            _ => break,
        };
        at = if fast && alloc != 0 { skip_allocation(alloc, next).max(next) } else { next };
    }
    views
}

/// The length of the view at `base`: its regions while they share it as
/// their allocation base.
fn view_len(base: usize) -> usize {
    let mut at = base;
    while let Some(m) = query(at) {
        if m.AllocationBase as usize != base {
            break;
        }
        at = m.BaseAddress as usize + m.RegionSize;
    }
    at - base
}

/// Whether `at` still lies in a mapped view whose allocation base is `base`.
fn still_view(base: usize, at: usize) -> bool {
    query(at).is_some_and(|m| {
        m.Type == windows_sys::Win32::System::Memory::MEM_MAPPED && m.AllocationBase as usize == base
    })
}

/// Bytes of `[base, base + len)` in the working set, by `QueryWorkingSetEx`
/// a piece at a time with a 1 ms pause between.
pub(crate) fn resident(base: usize, len: usize) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut q: Vec<[usize; 2]> = Vec::with_capacity(PIECE / PAGE);
    let mut pages = 0u64;
    let mut at = base;
    while at < base + len {
        let n = PIECE.min(base + len - at);
        q.clear();
        q.extend((0..n / PAGE).map(|i| [at + i * PAGE, 0]));
        // SAFETY: our own process; `q` holds that many entries of two words
        // (address, attributes), as the call's structure is laid out.
        if unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), q.as_mut_ptr().cast(), (q.len() * 16) as u32) } != 0 {
            pages += q.iter().filter(|e| e[1] & 1 != 0).count() as u64;
        }
        at += n;
        std::thread::sleep(Duration::from_millis(1));
    }
    pages * PAGE as u64
}

/// Takes `[base, base + len)` out of the working set, [`PIECE`] bytes at a
/// time with 2 ms between, each piece only while the range is still that
/// view. Returns the pieces skipped (must be 0).
pub(crate) fn take_out(base: usize, len: usize) -> u64 {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    let mut at = base;
    let mut skipped = 0;
    while at < base + len {
        let n = PIECE.min(base + len - at);
        if !still_view(base, at) {
            skipped += (base + len - at).div_ceil(PIECE) as u64;
            break;
        }
        // SAFETY: a view of the process's own, checked just above; on memory
        // that is not locked the call fails with ERROR_NOT_LOCKED and has
        // taken the pages out of the working set.
        unsafe { VirtualUnlock(at as *const _, n) };
        at += n;
        std::thread::sleep(Duration::from_millis(2));
    }
    skipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_driver_cache() {
        assert!(is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.nvph"));
        assert!(is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DxCache\0002a91c.nvph"));
        assert!(!is_driver_cache(r"\Device\HarddiskVolume3\Users\x\AppData\Local\D3DSCache\31ef\a.dxcache-shm"));
    }

    #[test]
    fn stream_fast_mode_defaults_off_and_parses_values() {
        assert_eq!(parse_stream_fast_mode(None), StreamFastMode::Off);
        assert_eq!(parse_stream_fast_mode(Some("0")), StreamFastMode::Off);
        assert_eq!(parse_stream_fast_mode(Some("1")), StreamFastMode::On);
        assert_eq!(parse_stream_fast_mode(Some("verify")), StreamFastMode::Verify);
    }
}
