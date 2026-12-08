//! `LARP_HOOK_CATCH=report|1` (off by default): a panic inside the Rust body
//! of a hook in the title's code is caught where it happens, named, and
//! counted, instead of running into the `extern` boundary of the hook
//! (which ends the process with "panic in a function that cannot unwind").
//!
//! The wrappers ([`guard`], [`guard_or`], [`guard_replaced`]) sit around
//! OUR part of a hook only, never around a call into title code: the hook
//! calls the title's function outside them, so no unwind ever crosses a
//! title frame.
//!
//! What happens on a caught panic, by mode:
//! - unset: the panic goes on (`resume_unwind`) and ends the process at
//!   the hook's boundary exactly as before; one line names the hook first.
//! - `report`: the same, and the line says `report`.
//! - `1`: one line per hook (the first time), the count, and the hook
//!   falls back to the title's own behaviour (the fallback each wrapper is
//!   given: our part skipped, the title's function still called). A
//!   function we REPLACE whole has no title behaviour to fall back to: its
//!   wrapper ([`guard_replaced`]) names and counts it, then goes on with
//!   the panic in every mode.
//!
//! Cost on the path that does not panic: none measurable [code]. The
//! wrappers are `#[inline(always)]` around `std::panic::catch_unwind`,
//! which on x86-64 Windows is table-driven unwinding: the body runs as a
//! plain call with a landing pad recorded in the unwind tables, no
//! instruction is added on the normal path besides the call itself (and
//! that is inlined when the optimiser sees through it). The mode is read
//! only on the panic path ([`caught`], `#[cold]`, never inlined); no
//! atomic, thread-local, lock or allocation is touched before a panic.
//!
//! Must be zero in a healthy run: `hook_panics_caught` (the `hook guard:`
//! summary line, every 60 s while the switch is set, at exit, and in crash
//! reports). Non-zero is a bug to fix, not to hide.

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Report,
    Act,
}

pub(crate) fn parse(v: Option<&str>) -> Mode {
    match v.map(str::trim).unwrap_or("") {
        "report" => Mode::Report,
        "1" | "on" => Mode::Act,
        _ => Mode::Off,
    }
}

/// `LARP_HOOK_CATCH`, read once.
pub fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse(std::env::var("LARP_HOOK_CATCH").ok().as_deref()))
}

/// Panics caught in hook bodies (all modes).
static CAUGHT: AtomicU64 = AtomicU64::new(0);
/// Of them, those that fell back to the title's behaviour (mode `1`).
static FELL_BACK: AtomicU64 = AtomicU64::new(0);
/// Per hook: its name and its count (only touched on the panic path).
static BY_HOOK: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());

/// Runs our part `f` of the hook `name`; on a panic, `R::default()` stands
/// for it (mode `1`) or the panic goes on (otherwise). See the module.
#[inline(always)]
pub fn guard<R: Default>(name: &'static str, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            caught(name, p, true);
            R::default()
        }
    }
}

/// As [`guard`], with `fallback` standing for our part on a panic.
#[inline(always)]
pub fn guard_or<R>(name: &'static str, fallback: impl FnOnce() -> R, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            caught(name, p, true);
            fallback()
        }
    }
}

/// The body of a function we replace whole (no title behaviour to fall
/// back to): a panic is named and counted, then goes on in every mode.
#[inline(always)]
pub fn guard_replaced<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            caught(name, p, false);
            // `caught` returns only when it may fall back, which it may not here.
            std::panic::resume_unwind(Box::new("hook guard: unreachable"))
        }
    }
}

fn message(p: &(dyn Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "(not a text)".to_owned()
    }
}

/// The panic path: counts, names the hook once, and returns only when the
/// hook may fall back (mode `1` and `can_fall_back`); otherwise the panic
/// goes on.
#[cold]
#[inline(never)]
fn caught(name: &'static str, p: Box<dyn Any + Send>, can_fall_back: bool) {
    let n = CAUGHT.fetch_add(1, Relaxed) + 1;
    let first = {
        let mut by = BY_HOOK.lock().unwrap_or_else(|e| e.into_inner());
        match by.iter_mut().find(|(h, _)| *h == name) {
            Some((_, c)) => {
                *c += 1;
                false
            }
            None => {
                by.push((name, 1));
                true
            }
        }
    };
    let mode = mode();
    let falls_back = mode == Mode::Act && can_fall_back;
    if first || !falls_back {
        let what = match (mode, can_fall_back) {
            (Mode::Act, true) => "LARP_HOOK_CATCH=1: our part skipped, the title's own behaviour goes on (said once per hook)",
            (_, false) => "a function replaced whole has no title behaviour to fall back to: the panic goes on and ends the process",
            (Mode::Report, true) => "LARP_HOOK_CATCH=report: the panic goes on and ends the process (as without the switch)",
            (Mode::Off, true) => "LARP_HOOK_CATCH unset: the panic goes on and ends the process",
        };
        let text = format!("hook guard: hook_panics_caught {n}: a panic in hook `{name}`: {}; {what}", message(&*p));
        eprintln!("{text}");
        tracing::error!("{text}");
    }
    if falls_back {
        FELL_BACK.fetch_add(1, Relaxed);
        return;
    }
    std::panic::resume_unwind(p);
}

/// Panics caught so far (must be 0).
pub fn caught_count() -> u64 {
    CAUGHT.load(Relaxed)
}

fn by_hook_text() -> String {
    let by = match BY_HOOK.try_lock() {
        Ok(by) => by.clone(),
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().clone(),
        Err(std::sync::TryLockError::WouldBlock) => return "(busy)".into(),
    };
    if by.is_empty() {
        return "-".into();
    }
    by.iter().map(|(h, c)| format!("{h} {c}")).collect::<Vec<_>>().join(", ")
}

/// The line's text (without its prefix).
pub fn text() -> String {
    format!(
        "MUST BE 0: hook_panics_caught {} (fell back {}; by hook: {}); after-call routines' panics {}, unpaired after-call returns {} (larp-loader after.rs) | LARP_HOOK_CATCH={}",
        CAUGHT.load(Relaxed),
        FELL_BACK.load(Relaxed),
        by_hook_text(),
        larp_loader::after_routine_panics(),
        larp_loader::after_unpaired(),
        match mode() {
            Mode::Off => "unset",
            Mode::Report => "report",
            Mode::Act => "1",
        }
    )
}

/// Starts the summary lines (each 60 s while `LARP_HOOK_CATCH` is set, at
/// a CRT exit) and says the mode. Call once before title code runs.
pub fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mode = mode();
        if mode != Mode::Off {
            tracing::info!(
                "hook guard (LARP_HOOK_CATCH={}): panics in hook bodies are caught, named and counted{}; a `hook guard:` line every 60 s and at exit",
                if mode == Mode::Act { "1" } else { "report" },
                if mode == Mode::Act { ", and the hook falls back to the title's own behaviour" } else { " (report: then they end the process as before)" }
            );
            let _ = std::thread::Builder::new().name("larp-hook-guard".into()).spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    tracing::info!("hook guard: {}", text());
                }
            });
        }
        // A CRT exit (the title's `exit`) runs these; a TerminateProcess
        // end does not (see `exit_summary`).
        unsafe extern "C" {
            fn atexit(f: extern "C" fn()) -> i32;
        }
        extern "C" fn at_crt_exit() {
            let _ = std::panic::catch_unwind(exit_summary);
        }
        // SAFETY: registers a function of ours with the C runtime.
        unsafe { atexit(at_crt_exit) };
        // This one is registered before the loader's exit function (which
        // ends every other thread first), so it runs after it; the graphics
        // crate registers one at the first frame, which runs before it, and
        // runs this whole summary.
        larp_gpu::exit_summary_from(exit_summary);
    });
}

/// Every end-of-run summary line of this crate's guards (hook guard, record
/// set guard and check, the stall feed) and of the graphics crate (card
/// waits, frame CSV: `larp_gpu::exit_summaries`), once. Called at a CRT
/// exit, when the title's main returns, and at the lifecycle end (a closed
/// window, `LARP_EXIT_AFTER` / `LARP_EXIT_WHEN`).
pub fn exit_summary() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, Relaxed) {
        return;
    }
    tracing::info!("hook guard: summary at exit: {}", text());
    crate::recguard::at_exit();
    crate::recset::at_exit();
    crate::stallfeed::at_exit();
    crate::graphnodes::at_exit();
    crate::joinwake::at_exit();
    crate::rangelock::at_exit();
    larp_gpu::exit_summaries();
}

/// Lines for a crash report (`larp_loader::crash_lines_from`).
pub fn crash_lines(line: &mut dyn FnMut(String)) {
    line(format!("  hook guard: {}", text()));
    crate::recguard::crash_line(line);
    crate::recset::crash_lines(line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        assert_eq!(parse(None), Mode::Off);
        assert_eq!(parse(Some("0")), Mode::Off);
        assert_eq!(parse(Some("report")), Mode::Report);
        assert_eq!(parse(Some(" 1 ")), Mode::Act);
    }

    #[test]
    fn no_panic_passes_through() {
        assert_eq!(guard("t", || 5u32), 5);
        assert_eq!(guard_or("t", || 1u32, || 2u32), 2);
        assert_eq!(guard_replaced("t", || 3u32), 3);
    }
}
