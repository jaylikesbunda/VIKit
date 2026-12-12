//! `LARP_TABLE_REUSE=report`: the host calls a draw issues, and the draws
//! that could run as one indirect execution.
//!
//! The per-draw bench prices a call in isolation; this counts the calls the
//! recording path actually makes and leaves out, by type, and times one in
//! [`SAMPLE`] of each with its own counter (as `LARP_DRAW_TIMES` does), so the
//! line says which call type the driver cost of a draw is in. The same switch
//! drives `crate::drawruns`, the runs of consecutive draws whose fixed state
//! is one.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

use crate::tablereuse::on;

/// The host call types the draw path issues.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Call {
    SetPipelineState = 0,
    SetGraphicsRootSignature,
    SetComputeRootSignature,
    SetDescriptorHeaps,
    RootTable,
    RootView,
    RootConstants,
    IaVertex,
    IaIndex,
    IaTopology,
    OmTargets,
    RsViewport,
    RsScissor,
    OmBlend,
    OmStencil,
    Barrier,
    Draw,
    Dispatch,
    ExecuteIndirect,
    ListClose,
    ExecuteCommandLists,
}
const CALLS: usize = Call::ExecuteCommandLists as usize + 1;
const NAMES: [&str; CALLS] = [
    "SetPipelineState",
    "SetGraphicsRootSignature",
    "SetComputeRootSignature",
    "SetDescriptorHeaps",
    "root descriptor tables",
    "root CBV/SRV/UAV",
    "root 32-bit constants",
    "IASetVertexBuffers",
    "IASetIndexBuffer",
    "IASetPrimitiveTopology",
    "OMSetRenderTargets",
    "RSSetViewports",
    "RSSetScissorRects",
    "OMSetBlendFactor",
    "OMSetStencilRef",
    "barriers",
    "draws",
    "dispatches",
    "ExecuteIndirect",
    "list Close",
    "ExecuteCommandLists",
];

/// One call in this many of each type is timed.
const SAMPLE: u64 = 64;

static ISSUED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static SKIPPED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static TICKS: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static TIMED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
/// Root parameters set for one draw, by count (the last bucket is "64 or
/// more"), for the mean and p90.
static ROOTS: [AtomicU64; 65] = [const { AtomicU64::new(0) }; 65];

fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn sampled(call: usize) -> bool {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<[u64; CALLS]> = const { Cell::new([0; CALLS]) };
    }
    N.with(|n| {
        let mut counts = n.get();
        counts[call] = counts[call].wrapping_add(1);
        n.set(counts);
        counts[call] % SAMPLE == 0
    })
}

/// The timer of one issued call: [`Call`]'s ticks at the scope's drop.
pub(crate) struct Timed(Option<(usize, u64)>);

impl Drop for Timed {
    fn drop(&mut self) {
        if let Some((call, at)) = self.0 {
            TICKS[call].fetch_add(tsc().wrapping_sub(at), Relaxed);
            TIMED[call].fetch_add(1, Relaxed);
        }
    }
}

/// Counts an issued call and times it if it is the sample.
#[inline]
pub(crate) fn issue(call: Call) -> Timed {
    if !on() {
        return Timed(None);
    }
    let call = call as usize;
    ISSUED[call].fetch_add(1, Relaxed);
    Timed(sampled(call).then(|| (call, tsc())))
}

/// Counts a call left out as redundant.
#[inline]
pub(crate) fn skip(call: Call) {
    if on() {
        SKIPPED[call as usize].fetch_add(1, Relaxed);
    }
}

/// Notes the root parameters set for one draw.
#[inline]
pub(crate) fn roots(n: u32) {
    if on() {
        ROOTS[(n as usize).min(64)].fetch_add(1, Relaxed);
    }
}

/// The `host calls:` line of the 5 s report. Nothing is printed with the
/// switch off.
pub(crate) fn report(seconds: f64, draws: f64) {
    if !on() || seconds <= 0.0 {
        return;
    }
    static HZ: OnceLock<f64> = OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let at = std::time::Instant::now();
        let before = tsc();
        while at.elapsed() < std::time::Duration::from_millis(50) {
            std::hint::spin_loop();
        }
        (tsc() - before) as f64 / at.elapsed().as_secs_f64()
    });
    let per_frame = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / seconds;
    let mut issued = Vec::with_capacity(CALLS);
    let mut skipped = Vec::with_capacity(CALLS);
    let mut us = Vec::with_capacity(CALLS);
    for call in 0..CALLS {
        issued.push(per_frame(&ISSUED[call]));
        skipped.push(per_frame(&SKIPPED[call]));
        let ticks = TICKS[call].swap(0, Relaxed) as f64;
        let n = TIMED[call].swap(0, Relaxed) as f64;
        us.push(if n > 0.0 { ticks / n * 1e6 / hz / seconds } else { 0.0 });
    }
    let total_us: f64 = us.iter().sum();
    let total_calls: f64 = issued.iter().sum();
    let text = (0..CALLS)
        .map(|call| {
            let share = if total_us > 0.0 { us[call] / total_us * 100.0 } else { 0.0 };
            let flag = if share > 30.0 { " *" } else { "" };
            format!(
                "{} {:.0} sent, {:.0} left out, {:.2} us ({share:.1}%{flag})",
                NAMES[call],
                issued[call],
                skipped[call],
                us[call]
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let roots: Vec<u64> = ROOTS.iter().map(|n| n.swap(0, Relaxed)).collect();
    let n: u64 = roots.iter().sum();
    let sum: u64 = roots.iter().enumerate().map(|(i, &c)| i as u64 * c).sum();
    let mean = if n > 0 { sum as f64 / n as f64 } else { 0.0 };
    let mut at = 0u64;
    let mut p90 = 0;
    for (i, &c) in roots.iter().enumerate() {
        at += c;
        if n > 0 && at as f64 >= n as f64 * 0.9 {
            p90 = i;
            break;
        }
    }
    tracing::info!(
        "host calls (LARP_TABLE_REUSE) per second (wall clock), the last {seconds:.1} s: {:.1} calls a draw; root \
         parameters set a draw: mean {mean:.1}, p90 {p90}; {text}",
        if draws > 0.0 { total_calls / draws } else { 0.0 }
    );
    thread_cpu();
}

/// The groups of the thread CPU census.
const CPU_GROUPS: [&str; 4] = ["NVIDIA driver", "ours (lanes/workers)", "title", "other"];

/// Once in five seconds: the CPU time of every thread of the process, by the
/// module its start address is in. GetThreadTimes is the time the OS charged
/// to the thread (100 ns); the delta since the last census is the window's.
pub(crate) fn thread_cpu() {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    static LAST: OnceLock<Mutex<Option<(Instant, [u64; CPU_GROUPS.len()])>>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(None));
    {
        let last = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, _)) = &*last
            && at.elapsed().as_secs_f64() < 5.0
        {
            return;
        }
    }
    let (total, threads) = thread_times();
    let mut last = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Some(before) = last.as_ref().map(|(_, t)| *t) else {
        // The first census has nothing to subtract: keep it as the base.
        *last = Some((Instant::now(), total));
        return;
    };
    *last = Some((Instant::now(), total));
    let text = (0..CPU_GROUPS.len())
        .map(|i| {
            format!(
                "{} {:.1} ms ({} threads)",
                CPU_GROUPS[i],
                total[i].saturating_sub(before[i]) as f64 / 1e4,
                threads[i]
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!("thread cpu (LARP_TABLE_REUSE), since the last census: {text}");
}

/// CPU time per [`CPU_GROUPS`] group (100 ns units) and the thread count of
/// each, from a snapshot of the process's threads.
fn thread_times() -> ([u64; CPU_GROUPS.len()], [u64; CPU_GROUPS.len()]) {
    use std::ffi::c_void;
    use std::mem::zeroed;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HMODULE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetThreadTimes, OpenThread, THREAD_QUERY_INFORMATION,
    };
    use windows_sys::Wdk::System::Threading::{NtQueryInformationThread, ThreadQuerySetWin32StartAddress};
    fn time(t: &FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }
    fn group(start: usize) -> usize {
        if start == 0 {
            return 3;
        }
        // SAFETY: a query of this process's memory at a thread's start.
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        if unsafe { VirtualQuery(start as *const c_void, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            return 3;
        }
        let mut name = [0u16; 260];
        // SAFETY: a module base of the process and room for 260 units.
        let n = unsafe { GetModuleFileNameW(mbi.AllocationBase as HMODULE, name.as_mut_ptr(), name.len() as u32) };
        let name = String::from_utf16_lossy(&name[..n as usize]).to_ascii_lowercase();
        if name.contains("nvwgf2um") || name.contains("nvgpucomp") || name.contains("nvldum") || name.contains("nvoglv") {
            0
        } else if name.contains("larp") {
            1
        } else if name.contains("ntdll")
            || name.contains("kernel32")
            || name.contains("kernelbase")
            || name.contains("win32u")
            || name.contains("ucrt")
            || name.contains("vcruntime")
            || name.contains("msvc")
        {
            3
        } else {
            2
        }
    }
    let mut cpu = [0u64; CPU_GROUPS.len()];
    let mut threads = [0u64; CPU_GROUPS.len()];
    // SAFETY: a snapshot of the process's threads.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return (cpu, threads);
    }
    // SAFETY: the struct is plain data, zeroed then sized as the API asks.
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    // SAFETY: the snapshot and a sized entry.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    let pid = unsafe { GetCurrentProcessId() };
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: a thread id of this process.
            let thread = unsafe { OpenThread(THREAD_QUERY_INFORMATION, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                // SAFETY: an open thread handle and plain out-parameters.
                unsafe {
                    let (mut made, mut gone, mut kernel, mut user): (FILETIME, FILETIME, FILETIME, FILETIME) =
                        (zeroed(), zeroed(), zeroed(), zeroed());
                    let mut start: usize = 0;
                    NtQueryInformationThread(
                        thread,
                        ThreadQuerySetWin32StartAddress,
                        &mut start as *mut usize as *mut c_void,
                        std::mem::size_of::<usize>() as u32,
                        std::ptr::null_mut(),
                    );
                    let g = group(start);
                    threads[g] += 1;
                    if GetThreadTimes(thread, &mut made, &mut gone, &mut kernel, &mut user) != 0 {
                        cpu[g] += time(&kernel) + time(&user);
                    }
                    CloseHandle(thread);
                }
            }
        }
        // SAFETY: the snapshot and a sized entry.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: the snapshot handle.
    unsafe { CloseHandle(snapshot) };
    (cpu, threads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_counter_is_per_call_type() {
        // Every type samples one call in SAMPLE on its own count, wherever
        // the other types' counts are.
        for call in 0..CALLS {
            let hits = (0..SAMPLE).filter(|_| sampled(call)).count();
            assert_eq!(hits, 1, "{call}");
        }
    }
}
