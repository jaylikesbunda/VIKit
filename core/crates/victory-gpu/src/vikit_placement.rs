//! VIKit patch 0003: memory-placement policy engine (docs/memory-placement.md, P3).
//!
//! Decides placement tier (T0/T1/T2/T3/M/R) at allocation and shadow creation time
//! from `placement.json` (plus `placement.demotions.json` and console protection priors),
//! and enforces runtime promise checks with automatic demotion logging.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    T0,
    T1,
    T2,
    T3,
    M,
    R,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::T0 => "T0",
            Tier::T1 => "T1",
            Tier::T2 => "T2",
            Tier::T3 => "T3",
            Tier::M => "M",
            Tier::R => "R",
        }
    }

    fn parse(s: &str) -> Option<Tier> {
        match s.trim() {
            "T0" => Some(Tier::T0),
            "T1" => Some(Tier::T1),
            "T2" => Some(Tier::T2),
            "T3" => Some(Tier::T3),
            "M" => Some(Tier::M),
            "R" => Some(Tier::R),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Rule {
    protect: u32,
    flags: Option<u64>,
    caller_rva: Option<u64>,
    tier: Tier,
    min_kb: u64,
}

struct Policy {
    rules: Vec<Rule>,
    demotions_path: Option<PathBuf>,
}

/// Master switch: VIKIT_PLACEMENT=0 disables P3 policy actions (keeps P2 census).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_PLACEMENT").is_none_or(|v| v != "0"))
}

/// T0 (CPU-only skip write-watch): default ON (proven by P2). VIKIT_PLACE_T0=0 disables.
pub fn t0_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_PLACE_T0").is_none_or(|v| v != "0"))
}

/// T1 (guarded BAR for write-combined >= min_kb): opt-in via VIKIT_PLACE_T1=1.
pub fn t1_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_PLACE_T1").is_some_and(|v| v == "1"))
}

/// T3 (coherent heaps in-place via OpenExistingHeapFromAddress1): default ON (VIKIT_PLACE_T3=0 disables).
pub fn t3_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_PLACE_T3").is_none_or(|v| v != "0"))
}

/// P5a.1: skip copy-back & redundant refreshes for D3D12_HEAP_TYPE_DEFAULT committed buffers
/// (default ON; VIKIT_DEFAULT_NO_BACK=0 disables).
pub fn default_no_back_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_DEFAULT_NO_BACK").is_none_or(|v| v != "0"))
}

/// P4.1: lossless RAM working-set release (VirtualUnlock) for uploaded T2 texture pages
/// + faster idle staging trim (default ON; VIKIT_P4_RAM_RELEASE=0 disables).
pub fn p4_ram_release_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_P4_RAM_RELEASE").is_none_or(|v| v != "0"))
}

/// P4.3: VRAM budget arbitration — sweep unmapped idle render targets and lower residency
/// priority on cold textures (default ON; VIKIT_P4_VRAM_EVICT=0 disables).
pub fn p4_vram_evict_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_P4_VRAM_EVICT").is_none_or(|v| v != "0"))
}

/// P5a.1b: opt-in in-place placement for `< min_kb` T1 buffers via cached 16 MiB chunk heaps.
/// Default OFF on discrete GPUs (snooped L0 PCIe reads stall shaders); opt-in via VIKIT_PLACE_T1_SMALL_INPLACE=1.
pub fn t1_small_inplace_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_PLACE_T1_SMALL_INPLACE").is_some_and(|v| v == "1"))
}

/// P5a.2: cap mip 0 on >= 1024 px streaming textures under >= 85% VRAM pressure
/// (default ON; VIKIT_P5_TOP_MIP_CAP=0 disables).
pub fn p5_top_mip_cap_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_P5_TOP_MIP_CAP").is_none_or(|v| v != "0"))
}

/// P5b: automatic zero-copy in-place placement on CacheCoherentUMA adapters (APUs/handhelds)
/// (default ON when CacheCoherentUMA=true; VIKIT_UMA_INPLACE=0 disables).
pub fn uma_inplace_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_UMA_INPLACE").is_none_or(|v| v != "0"))
}

/// Patch 0010: unpin bindless descriptor slots whose backing title texture memory was unmapped
/// (default ON; VIKIT_UNPIN_UNMAPPED=0 disables).
pub fn unpin_unmapped_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_UNPIN_UNMAPPED").is_none_or(|v| v != "0"))
}

/// Patch 0010: unmap dropped mip tiles in `tiles.rs` via UpdateTileMappings(NULL) + retire
/// (default ON; VIKIT_TILES_RECLAIM=0 disables).
pub fn tiles_reclaim_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_TILES_RECLAIM").is_none_or(|v| v != "0"))
}

/// Patch 0011: auto-learn and promote ONLY the tiny `< 1 MB` T1 buffers that actually
/// trigger `land_card` copy-back to `inplace::place_cached`.
/// Default OFF on discrete GPUs (snooped L0 PCIe reads stalled shaders from 9 ms to 105 ms);
/// opt-in via VIKIT_PROMOTE_BACK_INPLACE=1.
pub fn promote_back_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_PROMOTE_BACK_INPLACE").is_some_and(|v| v == "1"))
}

/// Patch 0011: opt-in lossless working-set flush (`SetProcessWorkingSetSizeEx(-1, -1)`) when free
/// physical RAM drops below 6 GiB (opt-in via VIKIT_P4_WS_TRIM=1).
pub fn ws_trim_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    p4_ram_release_enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_P4_WS_TRIM").is_some_and(|v| v == "1"))
}

/// Strict T1 demotion: VIKIT_PLACE_T1_STRICT=1 demotes a T1 region on first gpu_writes hit.
fn t1_strict() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_PLACE_T1_STRICT").is_some_and(|v| v == "1"))
}

fn t1_min_kb_override() -> Option<u64> {
    static MIN: OnceLock<Option<u64>> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("VIKIT_PLACE_T1_MIN_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
    })
}

fn default_policy_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("VIKIT_PLACEMENT_FILE") {
        let p = p.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("placement.json")))
}

fn demotions_path_for(policy: &Path) -> PathBuf {
    let mut name = policy
        .file_stem()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "placement".into());
    name.push(".demotions.json");
    policy.with_file_name(name)
}

fn parse_u64_field(s: &str) -> Option<u64> {
    let s = s.trim().trim_matches('"');
    if s == "*" || s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

/// Extracts `"key": <val>` from a flat JSON object slice (zero external deps).
fn json_field<'a>(obj: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let rest = &obj[pos + needle.len()..];
    let colon = rest.find(':')?;
    let val = rest[colon + 1..].trim_start();
    if let Some(after) = val.strip_prefix('"') {
        let end = after.find('"')?;
        Some(&after[..end])
    } else {
        let end = val
            .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
            .unwrap_or(val.len());
        Some(&val[..end])
    }
}

fn parse_rules_json(text: &str) -> Vec<Rule> {
    let mut out = Vec::new();
    let mut rest = text;
    if let Some(ix) = rest.find("\"rules\"") {
        rest = &rest[ix..];
    }
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let obj = &after[..close];
        rest = &after[close + 1..];
        let Some(p_str) = json_field(obj, "protect") else { continue };
        let Some(protect) = parse_u64_field(p_str) else { continue };
        let Some(t_str) = json_field(obj, "tier") else { continue };
        let Some(tier) = Tier::parse(t_str) else { continue };
        let flags = json_field(obj, "flags").and_then(parse_u64_field);
        let caller_rva = json_field(obj, "caller_rva").and_then(parse_u64_field);
        let min_kb = json_field(obj, "min_kb").and_then(parse_u64_field).unwrap_or(0);
        out.push(Rule {
            protect: protect as u32,
            flags,
            caller_rva,
            tier,
            min_kb,
        });
    }
    out
}

fn policy_lock() -> &'static RwLock<Policy> {
    static POLICY: OnceLock<RwLock<Policy>> = OnceLock::new();
    POLICY.get_or_init(|| {
        let path = default_policy_path();
        let mut rules = Vec::new();
        let mut demotions_path = None;
        if let Some(p) = &path {
            if let Ok(text) = fs::read_to_string(p) {
                rules = parse_rules_json(&text);
                tracing::info!(
                    path = %p.display(),
                    rules = rules.len(),
                    t0 = t0_enabled(),
                    t1 = t1_enabled(),
                    "vikit placement policy loaded"
                );
            } else {
                tracing::info!(
                    path = %p.display(),
                    t0 = t0_enabled(),
                    t1 = t1_enabled(),
                    "vikit placement: no placement.json found, using built-in attribute priors"
                );
            }
            let dp = demotions_path_for(p);
            if let Ok(text) = fs::read_to_string(&dp) {
                let dem = parse_rules_json(&text);
                if !dem.is_empty() {
                    tracing::info!(path = %dp.display(), demotions = dem.len(), "vikit placement demotions loaded");
                    // Prepend demotions so they override earlier rules.
                    let mut merged = dem;
                    merged.extend(rules);
                    rules = merged;
                }
            }
            demotions_path = Some(dp);
        }
        RwLock::new(Policy { rules, demotions_path })
    })
}

/// Opt-in bandwidth-tier routing (`VIKIT_BW_TIER=1`): keep GPU-optimal
/// high-bandwidth allocations (`flags & 0x380 == 0x280 | 0x380`) in VRAM-backed
/// `Tier::T2` instead of snooped L0 `Tier::T3` when no explicit rule overrides them.
pub fn bw_tier_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled() && *ON.get_or_init(|| std::env::var_os("VIKIT_BW_TIER").is_some_and(|v| v == "1"))
}

/// Built-in prior from console page protection bits and allocation flags.
fn attribute_prior(protect: u32, flags: u64, bw_tier: bool) -> (Tier, u64) {
    let cpu = protect & 0xFF;
    let gfx = protect & 0x7F800;
    let has_gpu = gfx != 0 && gfx != 0x800; // 0x800 is gpu-noaccess
    let has_cpu = cpu != 0 && cpu != 0x01; // 0x01 is PAGE_NOACCESS
    if !has_cpu && !has_gpu {
        return (Tier::R, 0);
    }
    if !has_gpu {
        return (Tier::T0, 0);
    }
    if protect & 0x600 != 0 {
        // Write-combined (0x400) or uncached (0x200) + GPU access.
        return (Tier::T1, 1024);
    }
    if protect & 0x20000 != 0 {
        // gpu-coherent: with bandwidth-tier routing enabled, GPU-optimal tier
        // allocations (0x280 / 0x380) stay VRAM-backed (T2) to avoid PCIe read
        // stalls, while standard-bandwidth (0x80 / 0x180) use coherent T3.
        if bw_tier && matches!(flags & 0x380, 0x280 | 0x380) {
            return (Tier::T2, 0);
        }
        return (Tier::T3, 0);
    }
    (Tier::T2, 0)
}

/// Resolves `(tier, min_bytes)` for an allocation.
pub fn decide(protect: u32, flags: u64, caller_rva: u64) -> (Tier, u64) {
    let pol = policy_lock().read().unwrap_or_else(|e| e.into_inner());
    let mut best: Option<(u8, Tier, u64)> = None;
    for r in &pol.rules {
        if r.protect != protect {
            continue;
        }
        if let Some(rf) = r.flags
            && rf != flags
        {
            continue;
        }
        if let Some(rc) = r.caller_rva
            && rc != caller_rva
        {
            continue;
        }
        // Specificity: demotions (Tier::M) at the front beat earlier tiers if equal specificity.
        let spec = 1u8
            + u8::from(r.flags.is_some())
            + u8::from(r.caller_rva.is_some()) * 2
            + if r.tier == Tier::M { 4 } else { 0 };
        if best.is_none_or(|(b, _, _)| spec > b) {
            best = Some((spec, r.tier, r.min_kb));
        }
    }
    let (tier, min_kb) = match best {
        Some((_, t, kb)) => (t, kb),
        None => attribute_prior(protect, flags, bw_tier_enabled()),
    };
    let min_kb = if tier == Tier::T1 {
        t1_min_kb_override().unwrap_or(min_kb)
    } else {
        min_kb
    };
    (tier, min_kb << 10)
}

static T0_ALLOCS: AtomicU64 = AtomicU64::new(0);
static T0_BYTES: AtomicU64 = AtomicU64::new(0);
static T0_VIOLATIONS: AtomicU64 = AtomicU64::new(0);
static T1_PLACED: AtomicU64 = AtomicU64::new(0);
static T1_BYTES: AtomicU64 = AtomicU64::new(0);
static T1_GPUW_HITS: AtomicU64 = AtomicU64::new(0);
static T1_GPUW_BYTES: AtomicU64 = AtomicU64::new(0);
static DEMOTIONS: AtomicU64 = AtomicU64::new(0);
static T3_PLACED: AtomicU64 = AtomicU64::new(0);
static T3_BYTES: AtomicU64 = AtomicU64::new(0);
static DEFAULT_SKIP_BACK: AtomicU64 = AtomicU64::new(0);
static DEFAULT_SKIP_REF: AtomicU64 = AtomicU64::new(0);
static DEFAULT_DEMOTES: AtomicU64 = AtomicU64::new(0);
static P4_RAM_SPANS: AtomicU64 = AtomicU64::new(0);
static P4_RAM_BYTES: AtomicU64 = AtomicU64::new(0);
static P4_RT_SWEPT: AtomicU64 = AtomicU64::new(0);
static P4_RT_BYTES: AtomicU64 = AtomicU64::new(0);
static P4_TEX_LOW_PRIO: AtomicU64 = AtomicU64::new(0);
static T1_SMALL_PLACED: AtomicU64 = AtomicU64::new(0);
static T1_SMALL_BYTES: AtomicU64 = AtomicU64::new(0);
static UMA_PLACED: AtomicU64 = AtomicU64::new(0);
static UMA_BYTES: AtomicU64 = AtomicU64::new(0);
static P5_TOP_MIP_CAPPED: AtomicU64 = AtomicU64::new(0);
static UNPINNED_SLOTS: AtomicU64 = AtomicU64::new(0);
static TILES_RECLAIMED_BYTES: AtomicU64 = AtomicU64::new(0);
static BACK_HOT_PLACED: AtomicU64 = AtomicU64::new(0);
static BACK_HOT_BYTES: AtomicU64 = AtomicU64::new(0);
static BACK_HOT_SEEN: AtomicU64 = AtomicU64::new(0);
static WS_TRIMS: AtomicU64 = AtomicU64::new(0);

fn back_hot_path() -> Option<PathBuf> {
    default_policy_path().map(|p| {
        let mut name = p.file_stem().map(|s| s.to_os_string()).unwrap_or_else(|| "placement".into());
        name.push(".back.json");
        p.with_file_name(name)
    })
}

fn back_hot_set() -> &'static RwLock<std::collections::HashSet<(u64, u64)>> {
    static SET: OnceLock<RwLock<std::collections::HashSet<(u64, u64)>>> = OnceLock::new();
    SET.get_or_init(|| {
        let mut set = std::collections::HashSet::new();
        if let Some(path) = back_hot_path()
            && let Ok(text) = fs::read_to_string(&path)
        {
            let mut rest = text.as_str();
            while let Some(open) = rest.find('{') {
                let after = &rest[open + 1..];
                let Some(close) = after.find('}') else { break };
                let obj = &after[..close];
                rest = &after[close + 1..];
                if let Some(s) = json_field(obj, "start").and_then(parse_u64_field)
                    && let Some(l) = json_field(obj, "len").and_then(parse_u64_field)
                    && l > 0
                    && l < (1 << 20)
                {
                    set.insert((s, l));
                }
            }
            if !set.is_empty() {
                tracing::info!(path = %path.display(), count = set.len(), "vikit P5a.1: loaded selective copy-back hot set");
            }
        }
        RwLock::new(set)
    })
}

pub(crate) fn note_back_hot(start: u64, len: u64) {
    if !promote_back_enabled() || len == 0 || len >= (1 << 20) {
        return;
    }
    let Some((tier, min_bytes, demoted)) = crate::vikit_regions::region_policy(start) else {
        return;
    };
    if demoted || tier != Tier::T1 || (min_bytes > 0 && len >= min_bytes) {
        return;
    }
    let set = back_hot_set();
    if set.read().unwrap_or_else(|e| e.into_inner()).contains(&(start, len)) {
        return;
    }
    let mut w = set.write().unwrap_or_else(|e| e.into_inner());
    if w.len() >= 512 || !w.insert((start, len)) {
        return;
    }
    let count = w.len();
    BACK_HOT_SEEN.store(count as u64, Relaxed);
    let snapshot: Vec<(u64, u64)> = w.iter().copied().collect();
    drop(w);
    if let Some(path) = back_hot_path() {
        static SAVE_LOCK: Mutex<()> = Mutex::new(());
        let _g = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::from("{\n  \"buffers\": [\n");
        for (i, (s, l)) in snapshot.iter().enumerate() {
            let comma = if i + 1 < snapshot.len() { "," } else { "" };
            out.push_str(&format!("    {{\"start\": \"{s:#x}\", \"len\": {l}}}{comma}\n"));
        }
        out.push_str("  ]\n}\n");
        let _ = fs::write(&path, out);
    }
}

pub(crate) fn want_back_hot_inplace(start: u64, len: u64) -> bool {
    if !promote_back_enabled() || len == 0 || len >= (1 << 20) {
        return false;
    }
    back_hot_set().read().unwrap_or_else(|e| e.into_inner()).contains(&(start, len))
}

pub(crate) fn note_back_hot_placed(len: u64) {
    BACK_HOT_PLACED.fetch_add(1, Relaxed);
    BACK_HOT_BYTES.fetch_add(len, Relaxed);
}

/// Patch 0011: lossless working-set flush when available physical RAM falls below 6 GiB.
pub(crate) fn maybe_trim_working_set() {
    if !ws_trim_enabled() {
        return;
    }
    let Some(avail) = crate::host::available_physical_ram() else {
        return;
    };
    if avail >= (6u64 << 30) {
        return;
    }
    static LAST_TRIM: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST_TRIM.load(Relaxed);
    if now < last.saturating_add(30_000)
        || LAST_TRIM.compare_exchange(last, now, Relaxed, Relaxed).is_err()
    {
        return;
    }
    // SAFETY: SetProcessWorkingSetSize(-1, -1) is documented by Windows to losslessly move
    // unused pages from the process working set to the standby/modified list.
    unsafe {
        let proc = windows_sys::Win32::System::Threading::GetCurrentProcess();
        windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx(proc, usize::MAX, usize::MAX, 0);
    }
    WS_TRIMS.fetch_add(1, Relaxed);
}

pub(crate) fn note_unpinned_slot() {
    UNPINNED_SLOTS.fetch_add(1, Relaxed);
}

pub(crate) fn note_tiles_reclaimed(bytes: u64) {
    TILES_RECLAIMED_BYTES.fetch_add(bytes, Relaxed);
}
static VRAM_HIGH: AtomicBool = AtomicBool::new(false);
static HOST_UMA: AtomicBool = AtomicBool::new(false);
static HOST_COHERENT_UMA: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_uma(uma: bool, coherent_uma: bool) {
    HOST_UMA.store(uma, Relaxed);
    HOST_COHERENT_UMA.store(coherent_uma, Relaxed);
}

pub(crate) fn update_vram_pressure(memory: Option<[u64; 4]>) {
    let high = matches!(memory, Some([budget, used, ..]) if budget > 0 && u128::from(used) * 100 >= u128::from(budget) * 85);
    VRAM_HIGH.store(high, Relaxed);
}

pub(crate) fn cap_top_mip() -> bool {
    p5_top_mip_cap_enabled() && VRAM_HIGH.load(Relaxed)
}

pub(crate) fn note_p5_top_mip_capped() {
    P5_TOP_MIP_CAPPED.fetch_add(1, Relaxed);
}

/// P5a.1b: small (< min_bytes) write-combined T1 buffers placed in-place via cached 16 MiB chunk heaps.
pub(crate) fn want_t1_small_inplace(start: u64, len: u64) -> bool {
    if !t1_small_inplace_enabled() || len == 0 {
        return false;
    }
    let Some((tier, min_bytes, demoted)) = crate::vikit_regions::region_policy(start) else {
        return false;
    };
    tier == Tier::T1 && !demoted && min_bytes > 0 && len < min_bytes
}

pub(crate) fn note_t1_small_placed(len: u64) {
    T1_SMALL_PLACED.fetch_add(1, Relaxed);
    T1_SMALL_BYTES.fetch_add(len, Relaxed);
}

/// P5b: on CacheCoherentUMA adapters, route non-T0 private buffers/windows directly in-place.
pub(crate) fn want_uma_inplace(start: u64, len: u64) -> bool {
    if !HOST_COHERENT_UMA.load(Relaxed) || !uma_inplace_enabled() || len == 0 {
        return false;
    }
    match crate::vikit_regions::region_policy(start) {
        Some((Tier::T0, _, _)) => false,
        _ => true,
    }
}

pub(crate) fn note_uma_placed(len: u64) {
    UMA_PLACED.fetch_add(1, Relaxed);
    UMA_BYTES.fetch_add(len, Relaxed);
}

/// P4.1: losslessly removes T2 uploaded texture pages from the physical RAM working set.
/// Only acts on regions confirmed `back == 0` (T2 or 0x801 GPU VA arena) and >= 64 KiB.
pub(crate) fn release_t2_ram(at: usize, len: usize) {
    if !p4_ram_release_enabled() || at == 0 || len < (64 << 10) {
        return;
    }
    let Some((tier, _, demoted)) = crate::vikit_regions::region_policy(at as u64) else {
        return;
    };
    // Only T2 or R (0x500000000 GPU VA arena where physical texture pages live; back == 0).
    if demoted || !matches!(tier, Tier::T2 | Tier::R) {
        return;
    }
    // Trim strictly interior 4 KiB pages so neighboring allocations on shared edges stay hot.
    let start = (at + 4095) & !4095;
    let end = (at + len) & !4095;
    if end <= start {
        return;
    }
    let bytes = end - start;
    // SAFETY: VirtualUnlock on unlocked pages is documented by Windows to remove them from
    // the process working set without discarding or altering their contents.
    unsafe {
        windows_sys::Win32::System::Memory::VirtualUnlock(start as *const _, bytes);
    }
    P4_RAM_SPANS.fetch_add(1, Relaxed);
    P4_RAM_BYTES.fetch_add(bytes as u64, Relaxed);
}

pub(crate) fn note_p4_rt_swept(bytes: u64) {
    P4_RT_SWEPT.fetch_add(1, Relaxed);
    P4_RT_BYTES.fetch_add(bytes, Relaxed);
}

pub(crate) fn note_p4_low_prio() {
    P4_TEX_LOW_PRIO.fetch_add(1, Relaxed);
}

struct GpuOnly {
    start: u64,
    end: u64,
    epoch: AtomicU64,
    demoted: std::sync::atomic::AtomicBool,
}

static GPU_ONLY: RwLock<Vec<GpuOnly>> = RwLock::new(Vec::new());

pub(crate) fn note_default_committed(start: u64, len: u64) {
    if start == 0 || len == 0 {
        return;
    }
    let end = start.saturating_add(len);
    let mut g = GPU_ONLY.write().unwrap_or_else(|e| e.into_inner());
    g.retain(|x| x.end <= start || x.start >= end);
    g.push(GpuOnly {
        start,
        end,
        epoch: AtomicU64::new(1),
        demoted: std::sync::atomic::AtomicBool::new(false),
    });
    if len >= (1 << 20) {
        tracing::info!(start = format_args!("{start:#x}"), len, "vikit P5a.1: registered DEFAULT-heap GPU-only committed buffer");
    }
}

pub(crate) fn forget_default_committed(start: u64) {
    let mut g = GPU_ONLY.write().unwrap_or_else(|e| e.into_inner());
    g.retain(|x| x.start != start);
}

pub(crate) fn default_committed_bump_gen(dst: u64, len: u64) {
    if len == 0 {
        return;
    }
    let end = dst.saturating_add(len);
    let g = GPU_ONLY.read().unwrap_or_else(|e| e.into_inner());
    for x in g.iter() {
        if x.start < end && dst < x.end {
            x.epoch.fetch_add(1, Relaxed);
        }
    }
}

pub(crate) fn default_committed_demote(at: u64, len: u64, why: &str) {
    let end = at.saturating_add(len.max(1));
    let g = GPU_ONLY.read().unwrap_or_else(|e| e.into_inner());
    for x in g.iter() {
        if x.start < end && at < x.end && !x.demoted.swap(true, Relaxed) {
            DEFAULT_DEMOTES.fetch_add(1, Relaxed);
            tracing::warn!(
                start = format_args!("{:#x}", x.start),
                len = x.end - x.start,
                at = format_args!("{at:#x}"),
                why,
                "VIKIT P5a.1 promise guard: CPU accessed DEFAULT-heap committed buffer -> demoting to M"
            );
        }
    }
}

pub(crate) fn default_epoch(start: u64, len: u64) -> Option<u64> {
    if !default_no_back_enabled() || len == 0 {
        return None;
    }
    let end = start.saturating_add(len);
    let g = GPU_ONLY.read().unwrap_or_else(|e| e.into_inner());
    g.iter()
        .find(|x| x.start <= start && end <= x.end && !x.demoted.load(Relaxed))
        .map(|x| x.epoch.load(Relaxed))
}

pub(crate) fn default_no_back(start: u64, len: u64) -> bool {
    if default_epoch(start, len).is_some() {
        DEFAULT_SKIP_BACK.fetch_add(len, Relaxed);
        true
    } else {
        false
    }
}

pub(crate) fn note_default_skip_refresh(len: u64) {
    DEFAULT_SKIP_REF.fetch_add(len, Relaxed);
}

pub(crate) fn want_t3_inplace(start: u64, len: u64) -> bool {
    if !t3_enabled() || len == 0 {
        return false;
    }
    let Some((tier, _, demoted)) = crate::vikit_regions::region_policy(start) else {
        return false;
    };
    tier == Tier::T3 && !demoted
}

pub(crate) fn note_t3_placed(len: u64) {
    T3_PLACED.fetch_add(1, Relaxed);
    T3_BYTES.fetch_add(len, Relaxed);
}

/// Whether `XMemVirtualAlloc` should skip `MEM_WRITE_WATCH` and `title_memory_allocated`
/// because the allocation is proven CPU-only (T0).
pub fn vikit_skip_watch_for_alloc(protect: u32, _kind: u32, flags: u64, caller_rva: u64) -> bool {
    if !t0_enabled() {
        return false;
    }
    let (tier, _) = decide(protect, flags, caller_rva);
    tier == Tier::T0
}

pub fn vikit_note_t0_skipped(size: u64) {
    T0_ALLOCS.fetch_add(1, Relaxed);
    T0_BYTES.fetch_add(size, Relaxed);
}

/// Whether a title buffer `[start, start + len)` should be placed in GPU_UPLOAD BAR memory (T1).
pub(crate) fn want_t1_bar(start: u64, len: u64) -> bool {
    if !t1_enabled() || len == 0 {
        return false;
    }
    let Some((tier, min_bytes, demoted)) = crate::vikit_regions::region_policy(start) else {
        return false;
    };
    tier == Tier::T1 && !demoted && len >= min_bytes
}

pub(crate) fn note_t1_placed(len: u64) {
    T1_PLACED.fetch_add(1, Relaxed);
    T1_BYTES.fetch_add(len, Relaxed);
}

fn persist_demotion(protect: u32, flags: u64, caller_rva: u64, reason: &str) {
    static FILE_LOCK: Mutex<()> = Mutex::new(());
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut pol = policy_lock().write().unwrap_or_else(|e| e.into_inner());
    pol.rules.insert(
        0,
        Rule {
            protect,
            flags: Some(flags),
            caller_rva: None,
            tier: Tier::M,
            min_kb: 0,
        },
    );
    DEMOTIONS.fetch_add(1, Relaxed);
    let Some(path) = pol.demotions_path.clone() else { return };
    drop(pol);
    let mut existing = fs::read_to_string(&path).unwrap_or_default();
    let entry = format!(
        "  {{\"protect\": \"{protect:#x}\", \"flags\": \"{flags:#x}\", \"caller_rva\": \"{caller_rva:#x}\", \"tier\": \"M\", \"min_kb\": 0, \"reason\": \"{reason}\"}}"
    );
    if existing.contains(&format!("\"protect\": \"{protect:#x}\", \"flags\": \"{flags:#x}\"")) {
        return;
    }
    let content = if let Some(ix) = existing.rfind(']') {
        let prefix = existing[..ix].trim_end();
        let sep = if prefix.ends_with('[') { "\n" } else { ",\n" };
        format!("{prefix}{sep}{entry}\n]\n}}\n")
    } else {
        existing.clear();
        format!("{{\n \"rules\": [\n{entry}\n]\n}}\n")
    };
    if let Ok(mut f) = OpenOptions::new().create(true).write(true).truncate(true).open(&path) {
        let _ = f.write_all(content.as_bytes());
    }
}

pub(crate) fn note_t0_violation(
    start: usize,
    size: usize,
    protect: u32,
    flags: u64,
    caller_rva: u64,
    kind: usize,
) {
    T0_VIOLATIONS.fetch_add(1, Relaxed);
    tracing::warn!(
        start = format_args!("{start:#x}"),
        size = format_args!("{size:#x}"),
        protect = format_args!("{protect:#x}"),
        flags = format_args!("{flags:#x}"),
        caller_rva = format_args!("{caller_rva:#x}"),
        kind,
        "VIKIT PROMISE VIOLATION: GPU touched T0 region -> demoting to M"
    );
    persist_demotion(protect, flags, caller_rva, "runtime GPU access in T0");
}

pub(crate) fn note_t1_gpuw(start: u64, len: u64) {
    let n = T1_GPUW_HITS.fetch_add(1, Relaxed) + 1;
    T1_GPUW_BYTES.fetch_add(len, Relaxed);
    if n <= 8 || n.is_power_of_two() {
        let info = crate::vikit_regions::region_meta(start);
        tracing::warn!(
            start = format_args!("{start:#x}"),
            len,
            hits = n,
            region = ?info,
            "VIKIT T1 promise check: shader declared write into BAR-mapped buffer"
        );
        if t1_strict()
            && let Some((protect, flags, caller_rva)) = info
            && crate::vikit_regions::mark_demoted(start)
        {
            persist_demotion(protect, flags, caller_rva, "strict T1 gpu_writes violation");
        }
    }
}

pub(crate) fn report_summary() {
    let mb = |v: u64| v as f64 / 1048576.0;
    #[cfg(windows)]
    let (dbar_n, dbar_bytes, dbar_bound) = crate::vikit_bar::stats();
    #[cfg(not(windows))]
    let (dbar_n, dbar_bytes, dbar_bound) = (0u64, 0u64, 0u64);
    tracing::info!(
        "vikit placement: T0 skipped {} allocs ({:.1} MB, violations {}); T1 BAR {} ({:.1} MB, gpuw {}/{:.1} MB), T1-small inplace {} ({:.1} MB), back-hot inplace {}/{} ({:.1} MB), direct-BAR {} ({:.1} MB, {} bufs); T3 inplace {} ({:.1} MB); UMA inplace {} ({:.1} MB, coherent={}); P5a.1 DEFAULT skip back {:.1} MB / ref {:.1} MB (demotes {}); P4 RAM unlocked {:.1} MB ({} spans, ws-trims {}), RTs swept {} ({:.1} MB), low-prio {}; P5 top-mip capped {}, unpinned slots {}, tiles reclaimed {:.1} MB; demotions {}",
        T0_ALLOCS.load(Relaxed),
        mb(T0_BYTES.load(Relaxed)),
        T0_VIOLATIONS.load(Relaxed),
        T1_PLACED.load(Relaxed),
        mb(T1_BYTES.load(Relaxed)),
        T1_GPUW_HITS.load(Relaxed),
        mb(T1_GPUW_BYTES.load(Relaxed)),
        T1_SMALL_PLACED.load(Relaxed),
        mb(T1_SMALL_BYTES.load(Relaxed)),
        BACK_HOT_PLACED.load(Relaxed),
        BACK_HOT_SEEN.load(Relaxed),
        mb(BACK_HOT_BYTES.load(Relaxed)),
        dbar_n,
        mb(dbar_bytes),
        dbar_bound,
        T3_PLACED.load(Relaxed),
        mb(T3_BYTES.load(Relaxed)),
        UMA_PLACED.load(Relaxed),
        mb(UMA_BYTES.load(Relaxed)),
        HOST_COHERENT_UMA.load(Relaxed),
        mb(DEFAULT_SKIP_BACK.load(Relaxed)),
        mb(DEFAULT_SKIP_REF.load(Relaxed)),
        DEFAULT_DEMOTES.load(Relaxed),
        mb(P4_RAM_BYTES.load(Relaxed)),
        P4_RAM_SPANS.load(Relaxed),
        WS_TRIMS.load(Relaxed),
        P4_RT_SWEPT.load(Relaxed),
        mb(P4_RT_BYTES.load(Relaxed)),
        P4_TEX_LOW_PRIO.load(Relaxed),
        P5_TOP_MIP_CAPPED.load(Relaxed),
        UNPINNED_SLOTS.load(Relaxed),
        mb(TILES_RECLAIMED_BYTES.load(Relaxed)),
        DEMOTIONS.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rules_and_priors() {
        let json = r#"{
          "version": 1,
          "rules": [
            {"protect": "0x4", "flags": "0x21", "caller_rva": "*", "tier": "T0", "min_kb": 0},
            {"protect": "0x2404", "flags": "0x283", "caller_rva": "0x1e1d4db", "tier": "T1", "min_kb": 1024}
          ]
        }"#;
        let rules = parse_rules_json(json);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].protect, 0x4);
        assert_eq!(rules[0].flags, Some(0x21));
        assert_eq!(rules[0].caller_rva, None);
        assert_eq!(rules[0].tier, Tier::T0);
        assert_eq!(rules[1].protect, 0x2404);
        assert_eq!(rules[1].caller_rva, Some(0x1e1d4db));
        assert_eq!(rules[1].min_kb, 1024);
        assert_eq!(attribute_prior(0x4, 0, false), (Tier::T0, 0));
        assert_eq!(attribute_prior(0x801, 0, false), (Tier::R, 0));
        assert_eq!(attribute_prior(0x2404, 0x283, false), (Tier::T1, 1024));
        assert_eq!(attribute_prior(0x22004, 0x183, false), (Tier::T3, 0));
        assert_eq!(attribute_prior(0x2004, 0x23, false), (Tier::T2, 0));
        // Bandwidth-tier routing (VIKIT_BW_TIER=1): GPU-optimal coherent
        // allocations (0x280/0x380) stay VRAM-backed (T2), while standard
        // bandwidth (0x80/0x180) use coherent T3.
        assert_eq!(attribute_prior(0x22004, 0x283, true), (Tier::T2, 0));
        assert_eq!(attribute_prior(0x22004, 0x383, true), (Tier::T2, 0));
        assert_eq!(attribute_prior(0x22004, 0x183, true), (Tier::T3, 0));
        assert_eq!(attribute_prior(0x22004, 0x083, true), (Tier::T3, 0));
        assert_eq!(attribute_prior(0x22004, 0x283, false), (Tier::T3, 0));
    }
}
