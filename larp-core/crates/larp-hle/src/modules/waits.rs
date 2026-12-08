//! The title's `Sleep`, passed to the host with the call's place in the
//! title noted for the frame's waits (`larp_gpu::framewaits`): its
//! polls sleep where its render thread ends a frame and where one of its
//! pools has run out, and only the place tells those apart.
//!
//! With `LARP_SUBMIT_SPLIT=report` also the title's blocking waits by place
//! (`larp_gpu::framewaits::title_wait`): `WaitForSingleObject(Ex)`,
//! `WaitForMultipleObjects`, and `EnterCriticalSection` /
//! `AcquireSRWLockExclusive` where the lock is held by another thread (a
//! free one is taken by the host's try call, untimed). Unset, each is the
//! host's call behind one cached load.
#![allow(non_snake_case)]

use core::ffi::c_void;

use larp_gpu::framewaits::{self, TitleWait};
use larp_gpu::stallstacks;
use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::Threading as host;

use crate::{HleModule, hle_export, runtime};

/// `Sleep(ms)`: the return address is the place, and it is on the stack
/// only here, before any frame of ours.
#[unsafe(naked)]
extern "system" fn Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from)
}

/// The offset of `caller` in the title's image (0: below it). An offset
/// past the image's end is a caller above the title, and reads as one.
fn place(caller: usize) -> usize {
    runtime::main_image().and_then(|base| caller.checked_sub(base)).unwrap_or(0)
}

/// `Sleep(ms)` called from `caller`.
extern "system" fn sleep_from(ms: u32, caller: usize) {
    let _noted = stallstacks::title_wait(stallstacks::Wait::Sleep, 0, u64::from(ms), caller); // `LARP_STALL_STACKS`
    // SAFETY: plain wait.
    framewaits::title_sleep(place(caller), ms, || unsafe { windows_sys::Win32::System::Threading::Sleep(ms) });
}

/// `wait`, counted by its place (`LARP_SUBMIT_SPLIT`), with the host's
/// last error as the wait left it.
fn counted<R>(caller: usize, kind: TitleWait, wait: impl FnOnce() -> R) -> R {
    let mut error = 0;
    let result = framewaits::title_wait(place(caller), kind, || {
        let result = wait();
        // SAFETY: plain call.
        error = unsafe { GetLastError() };
        result
    });
    // SAFETY: plain call.
    unsafe { SetLastError(error) };
    result
}

/// `WaitForSingleObject(handle, ms)`; the return address goes third.
#[unsafe(naked)]
extern "system" fn WaitForSingleObject(_handle: *mut c_void, _ms: u32) -> u32 {
    core::arch::naked_asm!("mov r8, [rsp]", "jmp {from}", from = sym wait_one_from)
}

extern "system" fn wait_one_from(handle: *mut c_void, ms: u32, caller: usize) -> u32 {
    let _noted = stallstacks::title_wait(stallstacks::Wait::Single, handle as usize, u64::from(ms), caller); // `LARP_STALL_STACKS`
    // SAFETY: the title's arguments, passed on.
    let wait = || unsafe { host::WaitForSingleObject(handle, ms) };
    if !framewaits::waits_counted() {
        return wait();
    }
    counted(caller, TitleWait::Single, wait)
}

/// `WaitForSingleObjectEx(handle, ms, alertable)`; the return address
/// goes fourth.
#[unsafe(naked)]
extern "system" fn WaitForSingleObjectEx(_handle: *mut c_void, _ms: u32, _alertable: i32) -> u32 {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {from}", from = sym wait_one_ex_from)
}

extern "system" fn wait_one_ex_from(handle: *mut c_void, ms: u32, alertable: i32, caller: usize) -> u32 {
    let _noted = stallstacks::title_wait(stallstacks::Wait::Single, handle as usize, u64::from(ms), caller); // `LARP_STALL_STACKS`
    // SAFETY: the title's arguments, passed on.
    let wait = || unsafe { host::WaitForSingleObjectEx(handle, ms, alertable) };
    if !framewaits::waits_counted() {
        return wait();
    }
    counted(caller, TitleWait::SingleEx, wait)
}

/// `WaitForMultipleObjects(count, handles, all, ms)`: four arguments, so
/// the return address goes fifth, on the stack: a frame of 0x38 bytes
/// (shadow space, the fifth argument, alignment) around the call.
#[unsafe(naked)]
extern "system" fn WaitForMultipleObjects(_count: u32, _handles: *const *mut c_void, _all: i32, _ms: u32) -> u32 {
    core::arch::naked_asm!(
        "sub rsp, 0x38",
        "mov rax, [rsp + 0x38]",
        "mov [rsp + 0x20], rax",
        "call {from}",
        "add rsp, 0x38",
        "ret",
        from = sym wait_many_from
    )
}

extern "system" fn wait_many_from(count: u32, handles: *const *mut c_void, all: i32, ms: u32, caller: usize) -> u32 {
    let _noted = stallstacks::title_wait(stallstacks::Wait::Multiple, handles as usize, u64::from(count) | u64::from(all != 0) << 32, caller); // `LARP_STALL_STACKS`
    // SAFETY: the title's arguments, passed on.
    let wait = || unsafe { host::WaitForMultipleObjects(count, handles, all, ms) };
    if !framewaits::waits_counted() {
        return wait();
    }
    counted(caller, TitleWait::Multiple, wait)
}

/// `EnterCriticalSection(section)`; the return address goes second.
#[unsafe(naked)]
extern "system" fn EnterCriticalSection(_section: *mut host::CRITICAL_SECTION) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym enter_from)
}

extern "system" fn enter_from(section: *mut host::CRITICAL_SECTION, caller: usize) {
    // SAFETY: the title's section, passed on.
    if !framewaits::waits_counted() && !stallstacks::on() {
        return unsafe { host::EnterCriticalSection(section) };
    }
    // A free section is taken at once, untimed.
    // SAFETY: as above.
    if unsafe { host::TryEnterCriticalSection(section) } != 0 {
        return;
    }
    let _noted = stallstacks::title_wait(stallstacks::Wait::CriticalSection, section as usize, 0, caller); // `LARP_STALL_STACKS`
    if !framewaits::waits_counted() {
        // SAFETY: as above.
        return unsafe { host::EnterCriticalSection(section) };
    }
    // SAFETY: as above.
    counted(caller, TitleWait::CriticalSection, || unsafe { host::EnterCriticalSection(section) })
}

/// `AcquireSRWLockExclusive(lock)`; the return address goes second.
#[unsafe(naked)]
extern "system" fn AcquireSRWLockExclusive(_lock: *mut host::SRWLOCK) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym acquire_from)
}

extern "system" fn acquire_from(lock: *mut host::SRWLOCK, caller: usize) {
    // SAFETY: the title's lock, passed on.
    if !framewaits::waits_counted() && !stallstacks::on() {
        return unsafe { host::AcquireSRWLockExclusive(lock) };
    }
    // A free lock is taken at once, untimed.
    // SAFETY: as above.
    if unsafe { host::TryAcquireSRWLockExclusive(lock) } {
        return;
    }
    let _noted = stallstacks::title_wait(stallstacks::Wait::SrwExclusive, lock as usize, 0, caller); // `LARP_STALL_STACKS`
    if !framewaits::waits_counted() {
        // SAFETY: as above.
        return unsafe { host::AcquireSRWLockExclusive(lock) };
    }
    // SAFETY: as above.
    counted(caller, TitleWait::SrwExclusive, || unsafe { host::AcquireSRWLockExclusive(lock) })
}

/// `SetEvent(handle)`: with `LARP_STALL_STACKS` its last signaller is
/// kept for the stall report; the return address goes second.
#[unsafe(naked)]
extern "system" fn SetEvent(_handle: *mut c_void) -> i32 {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym set_event_from)
}

extern "system" fn set_event_from(handle: *mut c_void, caller: usize) -> i32 {
    stallstacks::signalled(handle as usize, caller);
    // SAFETY: the title's handle, passed on.
    unsafe { host::SetEvent(handle) }
}

/// `ReleaseSemaphore(handle, count, previous)`, as [`SetEvent`]; the
/// return address goes fourth.
#[unsafe(naked)]
extern "system" fn ReleaseSemaphore(_handle: *mut c_void, _count: i32, _previous: *mut i32) -> i32 {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {from}", from = sym release_from)
}

extern "system" fn release_from(handle: *mut c_void, count: i32, previous: *mut i32, caller: usize) -> i32 {
    stallstacks::signalled(handle as usize, caller);
    // SAFETY: the title's arguments, passed on.
    unsafe { host::ReleaseSemaphore(handle, count, previous) }
}

/// Every hook's entry and name, to name the layer's frames in a stall
/// report (`larp_gpu::stallstacks::names_from`).
pub fn hook_names() -> Vec<(usize, &'static str)> {
    crate::registry::registry().iter().flat_map(|m| m.exports.iter().map(|e| (e.address, e.name))).collect()
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "waits",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-synch-*"],
        exports: vec![
            hle_export!(Sleep),
            hle_export!(WaitForSingleObject),
            hle_export!(WaitForSingleObjectEx),
            hle_export!(WaitForMultipleObjects),
            hle_export!(EnterCriticalSection),
            hle_export!(AcquireSRWLockExclusive),
            hle_export!(SetEvent),
            hle_export!(ReleaseSemaphore),
        ],
    }
}
