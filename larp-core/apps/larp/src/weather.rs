//! `LARP_WEATHER_FIX=off|report|classic` (off by default; read once at
//! start): the stuck weather of this game version.
//!
//! Credit: ported from the third-party larp source drop "cnf-source-2026-12-06e"
//! (larp-dilih 1.1, `apps/larp/src/weather.rs`, `LARP_WEATHER=classic`, GPL-3.0-or-later),
//! which writes ZiZc3's VI-Patch "Weather fix Classic" (github.com/ZiZc3/VI-Patch, made for the
//! PS5 game; VI-Patch's chapter-following weather fix is by ZiZc3, TaPiOn- and idarius) for the
//! Xbox title, with the type count read from the title. Rewritten here in our style with the
//! image-hash check, a report mode and the counters; the six byte sites are theirs, each one
//! checked against our exe and decoded again (7 Dec 2026, BUILD-WEATHER-FIX-7DEC.md).
//!
//! **What the title does [exe bytes, 7 Dec].** The weather manager's globals: `+0xAB46528`
//! the weather types (80 bytes each), `+0xAB46530` their count (u16), `+0xAB46538` the cycle
//! sets (24 bytes each, the cycles' address at +8), `+0xAB46540` the set count (u16),
//! `+0xAB46548` the state {set u32, cycle u32, entry u32}. A cycle (40 bytes) has its entries
//! (u32 type indices) at +8 and their count (u16) at +0x10.
//! - `+0x15812E0` (the only writer of an entry; called from `+0x15812C3` and `+0x2371D12`)
//!   turns the game clock `t` (a call made with 1970; unit not verified) into `entry = t % entries`, stores it at the
//!   state's +8 and jumps to `+0x15813A0`, which blends the entry's type with the previous
//!   entry's (`+0x2370F00`).
//! - `+0x5EAB520`, `+0x2371ED0`, `+0x2371F30` read the type of a state's entry
//!   (`entries[entry]`). A byte scan of every RIP-relative reference to the globals and of the
//!   `entries[i]` load pattern found no other reader of `entries[state.entry]`.
//! - Not patched (they read the cycle with their own index, always inside it):
//!   `+0x2370A59` (looks ahead through the cycle from the clock: a forecast), `+0x2370CE0` (a
//!   random pick from the cycle), the set/cycle setters `+0x5EAB440/+0x5EAB450` and
//!   `+0x23707D0`. Under `classic` these still answer for the cycle, not for the walk.
//!
//! **The fix (classic).** With `n` the type count (held to at most 181, VI-Patch's count), the
//! entry becomes `t * 67 % n` and is the type itself; the previous type is
//! `(entry + 67 n - 67) % n`, the entry of `t - 1`. Every reader of `entries[entry]` reads
//! `entry` instead. Seasons and story chapters are no longer followed. The six sites are all
//! or nothing. Code only: no picture path is touched, and with the switch unset nothing is
//! read or written.
//!
//! **Report.** `report` places nothing and starts the sampler only: once a second it reads
//! the state and counts the entry's changes, so a run shows whether the weather moves at all
//! (the premise); `classic` runs the same sampler.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

/// The build these sites are for (as `heap_events::view_guard`).
const KNOWN_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The weather manager's globals (image offsets).
const TYPE_COUNT: usize = 0xAB4_6530;
const STATE_SET: usize = 0xAB4_6548;
const STATE_CYCLE: usize = 0xAB4_654C;
const STATE_ENTRY: usize = 0xAB4_6550;

/// A same-length rewrite of whole instructions: where, what is there, what goes there.
struct Site {
    at: usize,
    old: &'static str,
    new: &'static str,
}

const SITES: [Site; 6] = [
    // In the clock-to-entry function (+0x15812E0), after `eax = t`:
    //   mov rdx,[sets] ; lea rcx,[rcx+rcx*2] ; mov r8d,[rdi+4] ; mov rcx,[rdx+rcx*8+8] ;
    //   lea rdx,[r8+r8*4] ; movzx ecx,word [rcx+rdx*8+10h]       (then xor edx,edx ; div ecx)
    // -> mov r8d,[rdi+4] (kept: the blend's flag reads r8d) ; imul eax,eax,67 ;
    //    movzx ecx,word [type count] ; cmp ecx,181 ; jbe +5 ; mov ecx,181 ; nop
    Site {
        at: 0x158_1320,
        old: "488b1511525c09488d0c49448b4704488b4cca084b8d14800fb74cd110",
        new: "448b47046bc0430fb70d02525c0981f9b50000007605b9b50000006690",
    },
    // In the blend (+0x15813A0): mov rax,[rax+rdx*8+8] ; mov eax,[rax+r8*4] -> mov eax,r8d ; nop
    Site {
        at: 0x158_13DD,
        old: "488b44d008428b0480",
        new: "4489c0660f1f440000",
    },
    // The previous entry's type (+0x2370F00, whole function): was `entries[(entry - 1) % count]`;
    // now mov eax,[rcx+8] ; movzx ecx,word [type count] ; cmp ecx,181 ; jbe +5 ; mov ecx,181 ;
    // imul edx,ecx,67 ; add eax,edx ; sub eax,67 ; xor edx,edx ; div ecx ; mov eax,edx ;
    // lea rax,[rax+rax*4] ; shl rax,4 ; add rax,[types] ; ret ; int3 padding
    Site {
        at: 0x237_0F00,
        old: "8b11488b052f567d08448b4104488d14524f8d0480488b54d0088b41084e8b4cc208420fb74cc210ffc831d2f7f1418b0491488d048048c1e004480305e7557d08c3",
        new: "8b41080fb70d26567d0881f9b50000007605b9b50000006bd14301d083e84331d2f7f189d0488d048048c1e004480305f4557d08c3cccccccccccccccccccccccccc",
    },
    // +0x5EAB520: mov r8d,[entry] ; mov rax,[rax+rdx*8+8] ; mov eax,[rax+r8*4] -> mov eax,[entry] ; nop
    Site {
        at: 0x5EA_B53A,
        old: "448b050fb0c904488b44d008428b0480",
        new: "8b0510b0c904662e0f1f840000000000",
    },
    // +0x2371ED0: mov rax,[rax+rdx*8+8] ; mov eax,[rax+rcx*4] -> mov eax,ecx ; nop
    Site {
        at: 0x237_1EEC,
        old: "488b44d0088b0488",
        new: "89c8660f1f440000",
    },
    // +0x2371F30: mov rax,[rax+rdx*8+8] ; mov ecx,[rax+rcx*4] -> mov ecx,ecx ; nop
    Site {
        at: 0x237_1F50,
        old: "488b44d0088b0c88",
        new: "89c9660f1f440000",
    },
];

const OFF: usize = 0;
const REPORT: usize = 1;
const CLASSIC: usize = 2;
static MODE: AtomicUsize = AtomicUsize::new(OFF);
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Since the start: sampler looks, entry changes seen, set/cycle changes
/// seen, and a bit per distinct entry seen (entries 0..255).
static LOOKS: AtomicU64 = AtomicU64::new(0);
static CHANGES: AtomicU64 = AtomicU64::new(0);
static CYCLE_CHANGES: AtomicU64 = AtomicU64::new(0);
static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static LAST_ENTRY: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_CYCLE: AtomicU64 = AtomicU64::new(u64::MAX);
static SITES_PLACED: AtomicU64 = AtomicU64::new(0);

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
        .collect()
}

/// Whether the image's bytes at `at` are `want` (inside the image's `size`).
fn matches(base: usize, size: usize, at: usize, want: &[u8]) -> bool {
    if at.checked_add(want.len()).map_or(true, |end| end > size) {
        return false;
    }
    // SAFETY: inside the mapped image (checked against its size).
    unsafe { std::slice::from_raw_parts((base + at) as *const u8, want.len()) == want }
}

/// A title global, which the title's threads may store meanwhile.
fn global<T: Copy>(at: usize) -> T {
    // SAFETY: `at` is one of the weather globals of the mapped image (its
    // `.data`, mapped for the whole run), aligned for a `T`.
    unsafe { ((BASE.load(Ordering::Relaxed) + at) as *const T).read_volatile() }
}

/// The byte ranges the classic weather rewrite may touch. They are reported
/// even when the switch is unset so v1 rows never overlap a site that a user
/// can enable in the same launch environment.
pub fn planned_sites() -> Vec<larp_loader::mod_plan::HookSite> {
    SITES
        .iter()
        .map(|site| larp_loader::mod_plan::HookSite {
            name: format!("weather_fix.{:#x}", site.at),
            rva: site.at,
            len: site.old.len() / 2,
        })
        .collect()
}

/// Places `LARP_WEATHER_FIX` (unset, empty, `0` or `off`: nothing at all).
///
/// # Safety
/// `base` is the mapped title image of `size` bytes and no title code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    let mode = match std::env::var("LARP_WEATHER_FIX")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        None | Some("") | Some("0") => return,
        Some(m) if m.eq_ignore_ascii_case("off") => return,
        Some(m) if m.eq_ignore_ascii_case("report") => REPORT,
        Some(m) if m.eq_ignore_ascii_case("classic") => CLASSIC,
        Some(other) => {
            tracing::warn!(
                "weather fix (LARP_WEATHER_FIX={other}): not off, report or classic; nothing placed"
            );
            return;
        }
    };
    let name = if mode == CLASSIC { "classic" } else { "report" };
    if !blake3_hex.eq_ignore_ascii_case(KNOWN_BLAKE3) {
        let text = format!(
            "weather fix (LARP_WEATHER_FIX={name}): refused: the image hash {blake3_hex} is not the known build's; \
             nothing placed"
        );
        eprintln!("{text}");
        tracing::error!("{text}");
        return;
    }
    if mode == CLASSIC {
        // All or nothing: the sites only work together.
        if let Some(site) = SITES
            .iter()
            .find(|s| !matches(base, size, s.at, &bytes(s.old)))
        {
            let text = format!(
                "weather fix (LARP_WEATHER_FIX=classic): refused: the bytes at title+{:#x} are not the expected ones; \
                 nothing placed",
                site.at
            );
            eprintln!("{text}");
            tracing::error!("{text}");
            return;
        }
        for site in &SITES {
            // SAFETY: whole instructions of the known image, all compared above, replaced by code
            // of the same length (see the module's notes); no title code runs yet.
            if let Err(e) =
                unsafe { larp_loader::patch(base + site.at, &bytes(site.old), &bytes(site.new)) }
            {
                // Cannot happen after the compare above but for a protection failure; the sites
                // placed so far are put back so that none stands alone.
                for done in SITES.iter().take_while(|s| s.at != site.at) {
                    // SAFETY: as above, our own bytes put back.
                    let _ = unsafe {
                        larp_loader::patch(base + done.at, &bytes(done.new), &bytes(done.old))
                    };
                }
                tracing::error!(
                    "weather fix (LARP_WEATHER_FIX=classic): title+{:#x} not patched: {e}; every site put back, \
                     nothing changed",
                    site.at
                );
                return;
            }
            SITES_PLACED.fetch_add(1, Ordering::Relaxed);
        }
    }
    BASE.store(base, Ordering::Relaxed);
    MODE.store(mode, Ordering::Relaxed);
    let started = std::thread::Builder::new()
        .name("larp-weather".into())
        .spawn(sample)
        .is_ok();
    let text = format!(
        "weather fix (LARP_WEATHER_FIX={name}): {}; sampler {} (one look a second at the weather state; a `weather \
         fix` line at each change, a summary at exit)",
        if mode == CLASSIC {
            "placed 6 of 6 sites (title+0x1581320, +0x15813dd, +0x2370f00, +0x5eab53a, +0x2371eec, +0x2371f50): the \
             weather walks every weather type on the game clock (t*67 mod n), not the stuck cycle"
        } else {
            "report only: nothing placed"
        },
        if started { "started" } else { "NOT started" },
    );
    println!("{text}");
    tracing::info!("{text}");
}

/// The sampler: once a second, the state; counts the entry's changes.
fn sample() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        LOOKS.fetch_add(1, Ordering::Relaxed);
        let (set, cycle, entry, types) = (
            global::<u32>(STATE_SET),
            global::<u32>(STATE_CYCLE),
            global::<u32>(STATE_ENTRY),
            global::<u16>(TYPE_COUNT),
        );
        if types == 0 {
            // The weather data is not loaded yet.
            continue;
        }
        if entry < 256 {
            SEEN[(entry / 64) as usize].fetch_or(1 << (entry % 64), Ordering::Relaxed);
        }
        let pair = u64::from(set) << 32 | u64::from(cycle);
        let before = LAST_CYCLE.swap(pair, Ordering::Relaxed);
        if before != u64::MAX && before != pair {
            CYCLE_CHANGES.fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                "weather fix: the title chose another weather cycle: set {set}, cycle {cycle}"
            );
        }
        let last = LAST_ENTRY.swap(entry, Ordering::Relaxed);
        if last == u32::MAX || last == entry {
            continue;
        }
        let n = CHANGES.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 32 || n.is_power_of_two() {
            tracing::info!(
                "weather fix: the weather entry changed {last} -> {entry} (set {set}, cycle {cycle}, {types} weather \
                 types; change {n} since the start)"
            );
        }
    }
}

/// The exit line; nothing when the switch is off.
pub fn exit_summary() {
    let mode = MODE.load(Ordering::Relaxed);
    if mode == OFF {
        return;
    }
    let distinct: u32 = SEEN
        .iter()
        .map(|w| w.load(Ordering::Relaxed).count_ones())
        .sum();
    let text = format!(
        "weather fix (LARP_WEATHER_FIX={}): at exit: {} looks; weather entry changes seen {}; distinct entries seen \
         {distinct}; set/cycle changes seen with them {}; sites placed {}; last entry {}",
        if mode == CLASSIC { "classic" } else { "report" },
        LOOKS.load(Ordering::Relaxed),
        CHANGES.load(Ordering::Relaxed),
        CYCLE_CHANGES.load(Ordering::Relaxed),
        SITES_PLACED.load(Ordering::Relaxed),
        match LAST_ENTRY.load(Ordering::Relaxed) {
            u32::MAX => "none (weather data never seen)".to_owned(),
            e => e.to_string(),
        },
    );
    println!("{text}");
    tracing::info!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_rewrite_is_as_long_as_what_it_replaces() {
        for s in &SITES {
            assert_eq!(s.old.len(), s.new.len(), "title+{:#x}", s.at);
            assert_eq!(bytes(s.old).len() * 2, s.old.len());
        }
    }

    #[test]
    fn the_rip_relative_operands_reach_the_weather_globals() {
        let rel = |site: usize, from: usize, next: usize| {
            let b = bytes(SITES[site].new);
            let d = i32::from_le_bytes(b[from..from + 4].try_into().unwrap());
            (SITES[site].at + next) as i64 + i64::from(d)
        };
        assert_eq!(rel(0, 10, 14), TYPE_COUNT as i64);
        assert_eq!(rel(2, 6, 10), TYPE_COUNT as i64);
        assert_eq!(rel(2, 0x30, 0x34), 0xAB4_6528);
        assert_eq!(rel(3, 2, 6), STATE_ENTRY as i64);
    }

    #[test]
    fn the_previous_entry_is_the_last_tick_s() {
        for n in [5u32, 100, 181] {
            for t in 1..2000u32 {
                let entry = t * 67 % n;
                assert_eq!((entry + 67 * n - 67) % n, (t - 1) * 67 % n);
            }
        }
    }

    #[test]
    fn other_bytes_are_left_alone() {
        let image = vec![0xccu8; 0x600_0000];
        let base = image.as_ptr() as usize;
        assert!(
            SITES
                .iter()
                .all(|s| !matches(base, image.len(), s.at, &bytes(s.old)))
        );
        assert!(!matches(base, 16, SITES[0].at, &bytes(SITES[0].old)));
    }
}
