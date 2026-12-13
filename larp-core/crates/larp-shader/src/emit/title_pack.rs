//! The title shader rules as data at runtime (`title-pack/shader-rules.json`).
//!
//! Every table the translator keeps by title hash used to be a Rust source
//! file under [`super::by_hash`] and [`super::sites`]. This module loads a
//! JSON transcription of exactly those tables once, on first use, and the
//! translator reads it through the same lookups it read the constants with.
//! Without a rules file the constants stay in force, so a build with no pack
//! behaves as before; with one, the file wins.
//!
//! Discovery, in order:
//! 1. `LARP_TITLE_PACK`: a file, or a directory holding `shader-rules.json`.
//! 2. `LARP_GAME_DIR/title-pack/shader-rules.json`.
//! 3. `%LOCALAPPDATA%/VIKitLauncher/packs/<exe-blake3>/shader-rules.json`,
//!    where `<exe-blake3>` is the lowercase hex BLAKE3 of the running
//!    executable's bytes.
//!
//! Parsing happens once ([`active`]); every lookup is then a hash-map or a
//! slice index. A missing or invalid file warns and falls back to the
//! hardcoded tables. The file's BLAKE3 is [`digest`], which
//! [`super::by_hash::rules_for`] mixes into each program's translation key,
//! so editing the file invalidates cached translations.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::ir::Reg;

use super::by_hash::{
    ALIKE, BATCHED_LANE_READS, BOUNDED_SCALAR_READS, CHOSEN_SAMPLERS, CODE, COUNTED_VIEWS, EXCHANGED_ADDS,
    HALF_WAVE_LDS, IDLE_LDS_READS, NO_VIGNETTE, NO_VIGNETTE_NAMES, ORDERED_VIEWS, OWN_BARRIERS, Rules,
    STRIPPED_GONE, TABLE, Unread, WHOLE, Code, Rule,
};
use super::sites::{Body, Commit, Entry, Field, Meaning, Site, Tmin, TABLE as SITE_TABLE};

/// The rules file's schema number.
pub(super) const SCHEMA: u64 = 1;

/// The BLAKE3 of the loaded rules file; `None` when the constants are used.
pub(super) fn digest() -> Option<[u8; 32]> {
    active().digest
}

/// The tables every lookup goes through: the loaded file's, or the
/// constants'. Built once.
pub(super) struct Active {
    pub code: &'static [Code],
    /// Code rules by `(len, fnv)`, in table order (a program may have
    /// several stretches).
    pub code_index: HashMap<(usize, u64), Vec<usize>>,
    pub no_vignette: &'static [Code],
    pub no_vignette_index: HashMap<(usize, u64), Vec<usize>>,
    pub names: &'static [(&'static str, &'static str)],
    pub rules: &'static [(u64, &'static str, Rules)],
    pub rules_index: HashMap<u64, usize>,
    /// Read by the tests that compare the file with the constants; production
    /// lookups use `whole_index`.
    #[allow(dead_code)]
    pub whole: &'static [(u64, Rule)],
    pub whole_index: HashMap<u64, Rule>,
    pub alike: HashSet<u64>,
    pub half_wave_lds: HashSet<u64>,
    pub batched_lane_reads: HashSet<u64>,
    pub batch_slots_opt_out: HashSet<u64>,
    pub f16_strict_emulation: HashSet<u64>,
    pub lane_pairs_lds_opt_out: HashSet<u64>,
    pub alike_opt_out: HashSet<u64>,
    pub static_samplers: &'static [[u32; 10]],
    pub uint_buffer: HashMap<u64, (u8, u32)>,
    pub counted_views: HashSet<u64>,
    pub chosen_samplers: HashSet<u64>,
    pub own_barriers: HashMap<u64, u32>,
    pub ordered_views: HashSet<u64>,
    pub exchanged_adds: HashSet<u64>,
    pub bounded_scalar_reads: HashSet<u64>,
    pub idle_lds_reads: HashSet<u64>,
    pub stripped_gone: HashSet<u64>,
    pub tiled_shadow_pairs: HashSet<u64>,
    pub tiled_shadow_pairs_keep_stripped: HashSet<u64>,
    pub tiled_shadows_default_pairs: bool,
    pub sites: &'static [Entry],
    pub sites_index: HashMap<u64, usize>,
    /// Every site in table order.
    pub site_at: &'static [&'static Site],
    /// Each site's structure-view slot ([`super::sites::view_slot`]).
    pub site_view: &'static [u32],
    /// The ordinal of each program's first site.
    pub sites_first: HashMap<u64, u32>,
    pub digest: Option<[u8; 32]>,
}

static ACTIVE: OnceLock<Active> = OnceLock::new();

/// The tables in force: the rules file's when one loads, else the constants.
pub(super) fn active() -> &'static Active {
    ACTIVE.get_or_init(|| {
        let pack = load();
        Active::new(pack)
    })
}

impl Active {
    fn new(pack: Option<&'static Pack>) -> Active {
        let code = pack.map_or(CODE, |p| p.code);
        let no_vignette = pack.map_or(NO_VIGNETTE, |p| p.no_vignette);
        let names = pack.map_or(NO_VIGNETTE_NAMES.as_slice(), |p| p.names);
        let rules = pack.map_or(TABLE, |p| p.rules);
        let whole = pack.map_or(WHOLE, |p| p.whole);
        let alike = pack.map_or(ALIKE, |p| p.alike);
        let half_wave_lds = pack.map_or(HALF_WAVE_LDS, |p| p.half_wave_lds);
        let batched_lane_reads = pack.map_or(BATCHED_LANE_READS, |p| p.batched_lane_reads);
        let counted_views = pack.map_or(COUNTED_VIEWS, |p| p.counted_views);
        let chosen_samplers = pack.map_or(CHOSEN_SAMPLERS, |p| p.chosen_samplers);
        let own_barriers = pack.map_or(OWN_BARRIERS, |p| p.own_barriers);
        let ordered_views = pack.map_or(ORDERED_VIEWS, |p| p.ordered_views);
        let exchanged_adds = pack.map_or(EXCHANGED_ADDS, |p| p.exchanged_adds);
        let bounded_scalar_reads = pack.map_or(BOUNDED_SCALAR_READS, |p| p.bounded_scalar_reads);
        let idle_lds_reads = pack.map_or(IDLE_LDS_READS, |p| p.idle_lds_reads);
        let stripped_gone = pack.map_or(STRIPPED_GONE, |p| p.stripped_gone);
        let sites = pack.map_or(SITE_TABLE, |p| p.sites);

        let mut code_index: HashMap<(usize, u64), Vec<usize>> = HashMap::new();
        for (i, r) in code.iter().enumerate() {
            code_index.entry((r.len, r.fnv)).or_default().push(i);
        }
        let mut no_vignette_index: HashMap<(usize, u64), Vec<usize>> = HashMap::new();
        for (i, r) in no_vignette.iter().enumerate() {
            no_vignette_index.entry((r.len, r.fnv)).or_default().push(i);
        }
        let mut rules_index = HashMap::new();
        for (i, (h, _, _)) in rules.iter().enumerate() {
            rules_index.entry(*h).or_insert(i);
        }
        let mut whole_index = HashMap::new();
        for &(h, r) in whole {
            whole_index.entry(h).or_insert(r);
        }
        let mut own_barriers_index = HashMap::new();
        for &(h, n) in own_barriers {
            own_barriers_index.entry(h).or_insert(n);
        }
        let mut sites_index = HashMap::new();
        for (i, e) in sites.iter().enumerate() {
            sites_index.entry(e.hash).or_insert(i);
        }
        let mut site_at: Vec<&'static Site> = Vec::new();
        let mut site_view: Vec<u32> = Vec::new();
        let mut sites_first = HashMap::new();
        let mut first: u32 = 0;
        for e in sites {
            sites_first.entry(e.hash).or_insert(first);
            let mut views: Vec<usize> = Vec::new();
            for s in e.sites {
                if !views.contains(&s.view) {
                    views.push(s.view);
                }
                site_view.push(views.iter().position(|&v| v == s.view).expect("just pushed") as u32);
                site_at.push(s);
            }
            first = first.wrapping_add(e.sites.len() as u32);
        }

        Active {
            code,
            code_index,
            no_vignette,
            no_vignette_index,
            names,
            rules,
            rules_index,
            whole,
            whole_index,
            alike: alike.iter().copied().collect(),
            half_wave_lds: half_wave_lds.iter().copied().collect(),
            batched_lane_reads: batched_lane_reads.iter().copied().collect(),
            batch_slots_opt_out: pack.map_or(&[][..], |p| p.batch_slots_opt_out).iter().copied().collect(),
            f16_strict_emulation: pack.map_or(&[][..], |p| p.f16_strict_emulation).iter().copied().collect(),
            lane_pairs_lds_opt_out: pack.map_or(&[][..], |p| p.lane_pairs_lds_opt_out).iter().copied().collect(),
            alike_opt_out: pack.map_or(&[][..], |p| p.alike_opt_out).iter().copied().collect(),
            static_samplers: pack.map_or(&[][..], |p| p.static_samplers),
            uint_buffer: pack.map_or(&[][..], |p| p.uint_buffer).iter().copied().collect(),
            counted_views: counted_views.iter().copied().collect(),
            chosen_samplers: chosen_samplers.iter().copied().collect(),
            own_barriers: own_barriers_index,
            ordered_views: ordered_views.iter().copied().collect(),
            exchanged_adds: exchanged_adds.iter().copied().collect(),
            bounded_scalar_reads: bounded_scalar_reads.iter().copied().collect(),
            idle_lds_reads: idle_lds_reads.iter().copied().collect(),
            stripped_gone: stripped_gone.iter().copied().collect(),
            tiled_shadow_pairs: pack.map_or_else(HashSet::new, |p| p.tiled_shadow_pairs.iter().copied().collect()),
            tiled_shadow_pairs_keep_stripped: pack.map_or_else(HashSet::new, |p| p.tiled_shadow_pairs_keep_stripped.iter().copied().collect()),
            tiled_shadows_default_pairs: pack.is_some_and(|p| p.tiled_shadows_default_pairs),
            sites,
            sites_index,
            site_at: Box::leak(site_at.into_boxed_slice()),
            site_view: Box::leak(site_view.into_boxed_slice()),
            sites_first,
            digest: pack.map(|p| p.digest),
        }
    }

    #[cfg(test)]
    pub(super) fn defaults_for_test() -> Active {
        Active::new(None)
    }
}

/// A parsed rules file. Every slice is leaked: the pack is built once and
/// lives for the process.
struct Pack {
    code: &'static [Code],
    no_vignette: &'static [Code],
    names: &'static [(&'static str, &'static str)],
    rules: &'static [(u64, &'static str, Rules)],
    whole: &'static [(u64, Rule)],
    alike: &'static [u64],
    half_wave_lds: &'static [u64],
    batched_lane_reads: &'static [u64],
    batch_slots_opt_out: &'static [u64],
    f16_strict_emulation: &'static [u64],
    lane_pairs_lds_opt_out: &'static [u64],
    alike_opt_out: &'static [u64],
    static_samplers: &'static [[u32; 10]],
    uint_buffer: &'static [(u64, (u8, u32))],
    counted_views: &'static [u64],
    chosen_samplers: &'static [u64],
    own_barriers: &'static [(u64, u32)],
    ordered_views: &'static [u64],
    exchanged_adds: &'static [u64],
    bounded_scalar_reads: &'static [u64],
    idle_lds_reads: &'static [u64],
    stripped_gone: &'static [u64],
    tiled_shadow_pairs: &'static [u64],
    tiled_shadow_pairs_keep_stripped: &'static [u64],
    tiled_shadows_default_pairs: bool,
    sites: &'static [Entry],
    digest: [u8; 32],
}

/// Reads the first rules file discovery finds.
fn load() -> Option<&'static Pack> {
    let path = discover()?;
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("larp-shader: title pack {}: {e}; keeping the hardcoded rules", path.display());
            return None;
        }
    };
    match parse(&bytes) {
        Ok(pack) => Some(Box::leak(Box::new(pack))),
        Err(e) => {
            eprintln!("larp-shader: title pack {}: {e}; keeping the hardcoded rules", path.display());
            None
        }
    }
}

/// The first rules file that exists, per the module's discovery order.
fn discover() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("LARP_TITLE_PACK") {
        let p = PathBuf::from(v);
        let p = if p.is_dir() { p.join("shader-rules.json") } else { p };
        if p.is_file() {
            return Some(p);
        }
        eprintln!("larp-shader: title pack: LARP_TITLE_PACK names no file: {}", p.display());
    }
    if let Some(v) = std::env::var_os("LARP_GAME_DIR") {
        let p = PathBuf::from(v).join("title-pack").join("shader-rules.json");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        if let Some(exe) = exe_digest() {
            let p = PathBuf::from(base).join("VIKitLauncher").join("packs").join(exe).join("shader-rules.json");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// The lowercase hex BLAKE3 of the running executable's bytes.
fn exe_digest() -> Option<String> {
    use std::io::Read;
    let path = std::env::current_exe().ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize().to_hex().to_string())
}

fn parse(bytes: &[u8]) -> Result<Pack, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))?;
    let root = parse_json(text)?;
    let o = object(&root)?;
    let schema = u64_of(o, "schema")?;
    if schema != SCHEMA {
        return Err(format!("schema {schema}, expected {SCHEMA}"));
    }
    let code = parse_codes(arr(o, "code")?)?;
    let no_vignette = parse_codes(arr(o, "no_vignette")?)?;
    let names = parse_names(arr(o, "no_vignette_names")?)?;
    let rules = parse_rules(arr(o, "rules")?)?;
    let whole = parse_whole(arr(o, "whole")?)?;
    let alike = parse_u64_list(arr(o, "alike")?)?;
    let half_wave_lds = parse_u64_list(arr(o, "half_wave_lds")?)?;
    let batched_lane_reads = parse_u64_list(arr(o, "batched_lane_reads")?)?;
    let counted_views = parse_u64_list(arr(o, "counted_views")?)?;
    let chosen_samplers = parse_u64_list(arr(o, "chosen_samplers")?)?;
    let ordered_views = parse_u64_list(arr(o, "ordered_views")?)?;
    let exchanged_adds = parse_u64_list(arr(o, "exchanged_adds")?)?;
    let idle_lds_reads = parse_u64_list(arr(o, "idle_lds_reads")?)?;
    let stripped_gone = parse_u64_list(arr(o, "stripped_gone")?)?;
    let optional_list = |key| -> Result<Vec<u64>, String> {
        if o.iter().any(|(name, _)| name == key) {
            parse_u64_list(arr(o, key)?)
        } else {
            Ok(Vec::new())
        }
    };
    let tiled_shadow_pairs = optional_list("tiled_shadow_pairs")?;
    let batch_slots_opt_out = optional_list("batch_slots_opt_out")?;
    let f16_strict_emulation = optional_list("f16_strict_emulation")?;
    let lane_pairs_lds_opt_out = optional_list("lane_pairs_lds_opt_out")?;
    let alike_opt_out = optional_list("alike_opt_out")?;
    let bounded_scalar_reads = if o.iter().any(|(name, _)| name == "bounded_scalar_reads") {
        parse_u64_list(arr(o, "bounded_scalar_reads")?)?
    } else {
        BOUNDED_SCALAR_READS.to_vec()
    };
    let static_samplers = if o.iter().any(|(name, _)| name == "static_samplers") {
        parse_static_samplers(arr(o, "static_samplers")?)?
    } else {
        Vec::new()
    };
    let uint_buffer = if o.iter().any(|(name, _)| name == "uint_buffer") {
        parse_uint_buffer(arr(o, "uint_buffer")?)?
    } else {
        Vec::new()
    };
    let tiled_shadow_pairs_keep_stripped = optional_list("tiled_shadow_pairs_keep_stripped")?;
    let tiled_shadows_default_pairs = if o.iter().any(|(name, _)| name == "tiled_shadows_default") {
        match str_of(o, "tiled_shadows_default")? {
            "stripped" => false,
            "pairs" => true,
            other => return Err(format!("tiled_shadows_default: unknown value {other:?}")),
        }
    } else {
        false
    };
    let own_barriers = parse_own_barriers(arr(o, "own_barriers")?)?;
    let sites = parse_entries(arr(o, "sites")?)?;
    // `larp-gpu` sizes its per-program table by the constants' count
    // (`sites::PROGRAMS`); a file with more programs is refused here so a
    // translation can never index past it.
    if sites.len() > SITE_TABLE.len() {
        return Err(format!("{} site programs, at most {} supported", sites.len(), SITE_TABLE.len()));
    }
    Ok(Pack {
        code: leak_slice(code),
        no_vignette: leak_slice(no_vignette),
        names: leak_slice(names),
        rules: leak_slice(rules),
        whole: leak_slice(whole),
        alike: leak_slice(alike),
        half_wave_lds: leak_slice(half_wave_lds),
        batched_lane_reads: leak_slice(batched_lane_reads),
        batch_slots_opt_out: leak_slice(batch_slots_opt_out),
        f16_strict_emulation: leak_slice(f16_strict_emulation),
        lane_pairs_lds_opt_out: leak_slice(lane_pairs_lds_opt_out),
        alike_opt_out: leak_slice(alike_opt_out),
        static_samplers: leak_slice(static_samplers),
        uint_buffer: leak_slice(uint_buffer),
        counted_views: leak_slice(counted_views),
        chosen_samplers: leak_slice(chosen_samplers),
        own_barriers: leak_slice(own_barriers),
        ordered_views: leak_slice(ordered_views),
        exchanged_adds: leak_slice(exchanged_adds),
        bounded_scalar_reads: leak_slice(bounded_scalar_reads),
        idle_lds_reads: leak_slice(idle_lds_reads),
        stripped_gone: leak_slice(stripped_gone),
        tiled_shadow_pairs: leak_slice(tiled_shadow_pairs),
        tiled_shadow_pairs_keep_stripped: leak_slice(tiled_shadow_pairs_keep_stripped),
        tiled_shadows_default_pairs,
        sites: leak_slice(sites),
        digest: *blake3::hash(bytes).as_bytes(),
    })
}

fn leak_slice<T>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

// ---------------------------------------------------------------------------
// JSON -> tables

fn object(j: &Json) -> Result<&[(String, Json)], String> {
    match j {
        Json::Obj(o) => Ok(o),
        _ => Err("expected an object".into()),
    }
}

fn get<'a>(o: &'a [(String, Json)], key: &str) -> Result<&'a Json, String> {
    o.iter().find(|(k, _)| k.as_str() == key).map(|(_, v)| v).ok_or_else(|| format!("missing {key}"))
}

fn u64_of(o: &[(String, Json)], key: &str) -> Result<u64, String> {
    as_u64(get(o, key)?).map_err(|e| format!("{key}: {e}"))
}

fn usize_of(o: &[(String, Json)], key: &str) -> Result<usize, String> {
    u64_of(o, key)?.try_into().map_err(|_| format!("{key}: does not fit a usize"))
}

fn u8_of(o: &[(String, Json)], key: &str) -> Result<u8, String> {
    u64_of(o, key)?.try_into().map_err(|_| format!("{key}: does not fit a byte"))
}

fn u32_of(o: &[(String, Json)], key: &str) -> Result<u32, String> {
    u64_of(o, key)?.try_into().map_err(|_| format!("{key}: does not fit 32 bits"))
}

fn bool_of(o: &[(String, Json)], key: &str) -> Result<bool, String> {
    match get(o, key)? {
        Json::Bool(b) => Ok(*b),
        _ => Err(format!("{key}: expected a boolean")),
    }
}

fn str_of<'a>(o: &'a [(String, Json)], key: &str) -> Result<&'a str, String> {
    match get(o, key)? {
        Json::Str(s) => Ok(s),
        _ => Err(format!("{key}: expected a string")),
    }
}

fn arr<'a>(o: &'a [(String, Json)], key: &str) -> Result<&'a [Json], String> {
    match get(o, key)? {
        Json::Arr(a) => Ok(a),
        _ => Err(format!("{key}: expected an array")),
    }
}

fn as_u64(j: &Json) -> Result<u64, String> {
    match j {
        Json::U64(n) => Ok(*n),
        _ => Err("expected an unsigned integer".into()),
    }
}

fn parse_static_samplers(items: &[Json]) -> Result<Vec<[u32; 10]>, String> {
    items.iter().map(|item| {
        let Json::Arr(words) = item else { return Err("static sampler: expected an array".into()) };
        let values: Vec<u32> = words.iter()
            .map(|word| as_u64(word)?.try_into().map_err(|_| "static sampler word does not fit 32 bits".to_owned()))
            .collect::<Result<_, _>>()?;
        values.try_into().map_err(|_| "static sampler: expected 10 words".to_owned())
    }).collect()
}

fn parse_uint_buffer(items: &[Json]) -> Result<Vec<(u64, (u8, u32))>, String> {
    items.iter().map(|item| {
        match item {
            Json::Obj(o) => Ok((hash_of(o, "hash")?, (u8_of(o, "user_data")?, u32_of(o, "dword")?))),
            Json::Arr(values) if values.len() == 3 => {
                let user_data = as_u64(&values[1])?.try_into().map_err(|_| "user_data does not fit a byte")?;
                let dword = as_u64(&values[2])?.try_into().map_err(|_| "dword does not fit 32 bits")?;
                Ok((parse_hash(&values[0])?, (user_data, dword)))
            }
            _ => Err("uint_buffer: expected an object or three-element array".into()),
        }
    }).collect()
}

fn parse_u64_list(items: &[Json]) -> Result<Vec<u64>, String> {
    items.iter().map(parse_hash).collect()
}

/// A 64-bit hash: a hex string (`0xâ€¦`; the schema's form) or a number (accepted
/// for hand-written files).
fn parse_hash(j: &Json) -> Result<u64, String> {
    match j {
        Json::U64(n) => Ok(*n),
        Json::Str(s) => {
            let digits = s.strip_prefix("0x").unwrap_or(s);
            u64::from_str_radix(digits, 16).map_err(|e| format!("hash {s:?}: {e}"))
        }
        _ => Err("expected a hex hash string".into()),
    }
}

fn hash_of(o: &[(String, Json)], key: &str) -> Result<u64, String> {
    parse_hash(get(o, key)?).map_err(|e| format!("{key}: {e}"))
}

#[cfg(test)]
fn hash_json(v: u64) -> Json {
    Json::Str(format!("0x{v:016x}"))
}

fn parse_codes(items: &[Json]) -> Result<Vec<Code>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        let words: Vec<u32> = arr(o, "words")?
            .iter()
            .map(|w| as_u64(w)?.try_into().map_err(|_| "word does not fit 32 bits".to_string()))
            .collect::<Result<_, _>>()?;
        let (len, from, to) = (usize_of(o, "len")?, usize_of(o, "from")?, usize_of(o, "to")?);
        if from > to || to > len || from % 4 != 0 || to % 4 != 0 {
            return Err(format!("code stretch {from:#x}..{to:#x} outside {len:#x} or not word-aligned"));
        }
        out.push(Code {
            len,
            fnv: hash_of(o, "fnv")?,
            from,
            to,
            every_host: bool_of(o, "every_host")?,
            words: leak_slice(words),
        });
    }
    Ok(out)
}

fn parse_names(items: &[Json]) -> Result<Vec<(&'static str, &'static str)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((leak_str(str_of(o, "name")?.to_string()), leak_str(str_of(o, "hash")?.to_string())));
    }
    Ok(out)
}

fn parse_regs(items: &[Json]) -> Result<Vec<Reg>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        let n = u8_of(o, "n")?;
        out.push(match str_of(o, "reg")? {
            "s" => Reg::S(n),
            "v" => Reg::V(n),
            "scc" => Reg::Scc,
            other => return Err(format!("unknown register {other}")),
        });
    }
    Ok(out)
}

fn parse_unreads(items: &[Json]) -> Result<Vec<Unread>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push(Unread {
            join: usize_of(o, "join")?,
            from: usize_of(o, "from")?,
            regs: leak_slice(parse_regs(arr(o, "regs")?)?),
        });
    }
    Ok(out)
}

fn parse_rules(items: &[Json]) -> Result<Vec<(u64, &'static str, Rules)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((
            hash_of(o, "key")?,
            leak_str(str_of(o, "name")?.to_string()),
            Rules {
                swizzle_exec: bool_of(o, "swizzle_exec")?,
                unread: leak_slice(parse_unreads(arr(o, "unread")?)?),
            },
        ));
    }
    Ok(out)
}

fn parse_rule_name(s: &str) -> Result<Rule, String> {
    Ok(match s {
        "wave_wide" => Rule::WaveWide,
        "lane_pairs" => Rule::LanePairs,
        "console_branches" => Rule::ConsoleBranches,
        "wave_wide_made" => Rule::WaveWideMade,
        "local_waves" => Rule::LocalWaves,
        other => return Err(format!("unknown whole rule {other}")),
    })
}

fn parse_whole(items: &[Json]) -> Result<Vec<(u64, Rule)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((hash_of(o, "key")?, parse_rule_name(str_of(o, "rule")?)?));
    }
    Ok(out)
}

fn parse_own_barriers(items: &[Json]) -> Result<Vec<(u64, u32)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((hash_of(o, "key")?, u32_of(o, "dwords")?));
    }
    Ok(out)
}

fn parse_meaning(s: &str) -> Result<Meaning, String> {
    Ok(match s {
        "hit" => Meaning::Hit,
        "instance" => Meaning::Instance,
        "zero" => Meaning::Zero,
        "committed_t_or_entry" => Meaning::CommittedTOrEntry,
        "t" => Meaning::T,
        "hit_kind" => Meaning::HitKind,
        "bary_i" => Meaning::BaryI,
        "bary_j" => Meaning::BaryJ,
        other => return Err(format!("unknown meaning {other}")),
    })
}

fn parse_field(s: &str) -> Result<Field, String> {
    Ok(match s {
        "instance_id" => Field::InstanceId,
        "contribution" => Field::Contribution,
        "base" => Field::Base,
        "instance_index" => Field::InstanceIndex,
        "geometry" => Field::Geometry,
        "primitive" => Field::Primitive,
        other => return Err(format!("unknown field {other}")),
    })
}

fn parse_reg_meanings(items: &[Json]) -> Result<Vec<(u8, Meaning)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((u8_of(o, "reg")?, parse_meaning(str_of(o, "meaning")?)?));
    }
    Ok(out)
}

fn parse_at_fields(items: &[Json]) -> Result<Vec<(usize, Field)>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        out.push((usize_of(o, "at")?, parse_field(str_of(o, "field")?)?));
    }
    Ok(out)
}

fn opt_usize(o: &[(String, Json)], key: &str) -> Result<Option<usize>, String> {
    match get(o, key)? {
        Json::Null => Ok(None),
        j => Ok(Some(as_u64(j)?.try_into().map_err(|_| format!("{key}: does not fit a usize"))?)),
    }
}

fn parse_tmin(j: &Json) -> Result<Tmin, String> {
    let o = object(j)?;
    Ok(match str_of(o, "kind")? {
        "const" => Tmin::Const(f32::from_bits(u32_of(o, "bits")?)),
        "reg" => Tmin::Reg { reg: u8_of(o, "reg")?, test: usize_of(o, "test")? },
        other => return Err(format!("unknown tmin {other}")),
    })
}

fn parse_commit(j: &Json) -> Result<Commit, String> {
    let o = object(j)?;
    match str_of(o, "kind")? {
        "eq" => Ok(Commit::Eq(u32_of(o, "value")?)),
        "ne" => Ok(Commit::Ne(u32_of(o, "value")?)),
        other => Err(format!("unknown commit {other}")),
    }
}

fn parse_body(j: &Json) -> Result<Body, String> {
    let o = object(j)?;
    Ok(Body {
        c: usize_of(o, "c")?,
        j: usize_of(o, "j")?,
        decision: u8_of(o, "decision")?,
        commit: parse_commit(get(o, "commit")?)?,
        candidates: leak_slice(parse_reg_meanings(arr(o, "candidates")?)?),
        loads: leak_slice(parse_at_fields(arr(o, "loads")?)?),
    })
}

fn parse_site(j: &Json) -> Result<Site, String> {
    let o = object(j)?;
    let ray_items = arr(o, "ray")?;
    if ray_items.len() != 7 {
        return Err(format!("ray has {} registers, expected 7", ray_items.len()));
    }
    let mut ray = [0u8; 7];
    for (dst, item) in ray.iter_mut().zip(ray_items) {
        *dst = as_u64(item)?.try_into().map_err(|_| "ray register does not fit a byte".to_string())?;
    }
    let bottom = opt_usize(o, "bottom")?;
    let pair = opt_usize(o, "pair")?;
    let body = match get(o, "body")? {
        Json::Null => None,
        j => Some(parse_body(j)?),
    };
    Ok(Site {
        entry: usize_of(o, "entry")?,
        exit: usize_of(o, "exit")?,
        test: usize_of(o, "test")?,
        bottom,
        ray,
        view: usize_of(o, "view")?,
        roots: leak_slice(
            arr(o, "roots")?
                .iter()
                .map(|r| as_u64(r)?.try_into().map_err(|_| "root does not fit a usize".to_string()))
                .collect::<Result<Vec<usize>, _>>()?,
        ),
        flags: u32_of(o, "flags")?,
        mask: u32_of(o, "mask")?,
        tmin: parse_tmin(get(o, "tmin")?)?,
        outputs: leak_slice(parse_reg_meanings(arr(o, "outputs")?)?),
        loads: leak_slice(parse_at_fields(arr(o, "loads")?)?),
        body,
        pair,
    })
}

fn parse_entries(items: &[Json]) -> Result<Vec<Entry>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let o = object(item)?;
        let mut sites = Vec::with_capacity(arr(o, "sites")?.len());
        for s in arr(o, "sites")? {
            sites.push(parse_site(s)?);
        }
        out.push(Entry { hash: hash_of(o, "hash")?, sites: leak_slice(sites) });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tables -> JSON (the exporter and the round-trip tests)

/// The hardcoded tables as the rules file schema.
#[cfg(test)]
pub(super) fn current_tables_json() -> String {
    let mut root = Vec::new();
    root.push(("schema", Json::U64(SCHEMA)));
    root.push(("generator", Json::str("larp-shader hardcoded title tables")));
    root.push(("code", codes_json(CODE)));
    root.push(("no_vignette", codes_json(NO_VIGNETTE)));
    root.push(("no_vignette_names", names_json(&NO_VIGNETTE_NAMES)));
    root.push(("rules", rules_json(TABLE)));
    root.push(("whole", whole_json(WHOLE)));
    root.push(("alike", u64s_json(ALIKE)));
    root.push(("half_wave_lds", u64s_json(HALF_WAVE_LDS)));
    root.push(("batched_lane_reads", u64s_json(BATCHED_LANE_READS)));
    root.push(("counted_views", u64s_json(COUNTED_VIEWS)));
    root.push(("chosen_samplers", u64s_json(CHOSEN_SAMPLERS)));
    root.push(("own_barriers", own_barriers_json(OWN_BARRIERS)));
    root.push(("ordered_views", u64s_json(ORDERED_VIEWS)));
    root.push(("exchanged_adds", u64s_json(EXCHANGED_ADDS)));
    root.push(("bounded_scalar_reads", u64s_json(BOUNDED_SCALAR_READS)));
    root.push(("idle_lds_reads", u64s_json(IDLE_LDS_READS)));
    root.push(("stripped_gone", u64s_json(STRIPPED_GONE)));
    root.push(("sites", sites_json(SITE_TABLE)));
    let mut out = String::new();
    write_json(&obj(root), 0, &mut out);
    out.push('\n');
    out
}

#[cfg(test)]
fn obj(entries: Vec<(&str, Json)>) -> Json {
    Json::Obj(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

#[cfg(test)]
fn code_json(c: &Code) -> Json {
    obj(vec![
        ("len", Json::U64(c.len as u64)),
        ("fnv", hash_json(c.fnv)),
        ("from", Json::U64(c.from as u64)),
        ("to", Json::U64(c.to as u64)),
        ("every_host", Json::Bool(c.every_host)),
        ("words", Json::Arr(c.words.iter().map(|&w| Json::U64(u64::from(w))).collect())),
    ])
}

#[cfg(test)]
fn codes_json(codes: &[Code]) -> Json {
    Json::Arr(codes.iter().map(code_json).collect())
}

#[cfg(test)]
fn names_json(names: &[(&str, &str)]) -> Json {
    Json::Arr(
        names
            .iter()
            .map(|&(name, hash)| obj(vec![("name", Json::str(name)), ("hash", Json::str(hash))]))
            .collect(),
    )
}

#[cfg(test)]
fn reg_json(r: Reg) -> Json {
    match r {
        Reg::S(n) => obj(vec![("reg", Json::str("s")), ("n", Json::U64(u64::from(n)))]),
        Reg::V(n) => obj(vec![("reg", Json::str("v")), ("n", Json::U64(u64::from(n)))]),
        Reg::Scc => obj(vec![("reg", Json::str("scc")), ("n", Json::U64(0))]),
    }
}

#[cfg(test)]
fn meaning_name(m: Meaning) -> &'static str {
    match m {
        Meaning::Hit => "hit",
        Meaning::Instance => "instance",
        Meaning::Zero => "zero",
        Meaning::CommittedTOrEntry => "committed_t_or_entry",
        Meaning::T => "t",
        Meaning::HitKind => "hit_kind",
        Meaning::BaryI => "bary_i",
        Meaning::BaryJ => "bary_j",
    }
}

#[cfg(test)]
fn field_name(f: Field) -> &'static str {
    match f {
        Field::InstanceId => "instance_id",
        Field::Contribution => "contribution",
        Field::Base => "base",
        Field::InstanceIndex => "instance_index",
        Field::Geometry => "geometry",
        Field::Primitive => "primitive",
    }
}

#[cfg(test)]
fn rule_name(r: Rule) -> &'static str {
    match r {
        Rule::WaveWide => "wave_wide",
        Rule::LanePairs => "lane_pairs",
        Rule::ConsoleBranches => "console_branches",
        Rule::WaveWideMade => "wave_wide_made",
        Rule::LocalWaves => "local_waves",
    }
}

#[cfg(test)]
fn unreads_json(unread: &[Unread]) -> Json {
    Json::Arr(
        unread
            .iter()
            .map(|u| {
                obj(vec![
                    ("join", Json::U64(u.join as u64)),
                    ("from", Json::U64(u.from as u64)),
                    ("regs", Json::Arr(u.regs.iter().map(|&r| reg_json(r)).collect())),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
fn rules_json(rules: &[(u64, &str, Rules)]) -> Json {
    Json::Arr(
        rules
            .iter()
            .map(|&(key, name, Rules { swizzle_exec, unread })| {
                obj(vec![
                    ("key", hash_json(key)),
                    ("name", Json::str(name)),
                    ("swizzle_exec", Json::Bool(swizzle_exec)),
                    ("unread", unreads_json(unread)),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
fn whole_json(whole: &[(u64, Rule)]) -> Json {
    Json::Arr(whole.iter().map(|&(key, rule)| obj(vec![("key", hash_json(key)), ("rule", Json::str(rule_name(rule)))])).collect())
}

#[cfg(test)]
fn u64s_json(list: &[u64]) -> Json {
    Json::Arr(list.iter().map(|&v| hash_json(v)).collect())
}

#[cfg(test)]
fn own_barriers_json(list: &[(u64, u32)]) -> Json {
    Json::Arr(
        list.iter()
            .map(|&(key, dwords)| obj(vec![("key", hash_json(key)), ("dwords", Json::U64(u64::from(dwords)))]))
            .collect(),
    )
}

#[cfg(test)]
fn reg_meanings_json(items: &[(u8, Meaning)]) -> Json {
    Json::Arr(
        items
            .iter()
            .map(|&(reg, m)| obj(vec![("reg", Json::U64(u64::from(reg))), ("meaning", Json::str(meaning_name(m)))]))
            .collect(),
    )
}

#[cfg(test)]
fn at_fields_json(items: &[(usize, Field)]) -> Json {
    Json::Arr(
        items
            .iter()
            .map(|&(at, f)| obj(vec![("at", Json::U64(at as u64)), ("field", Json::str(field_name(f)))]))
            .collect(),
    )
}

#[cfg(test)]
fn tmin_json(t: Tmin) -> Json {
    match t {
        Tmin::Const(v) => obj(vec![("kind", Json::str("const")), ("bits", Json::U64(u64::from(v.to_bits())))]),
        Tmin::Reg { reg, test } => obj(vec![
            ("kind", Json::str("reg")),
            ("reg", Json::U64(u64::from(reg))),
            ("test", Json::U64(test as u64)),
        ]),
    }
}

#[cfg(test)]
fn body_json(body: &Body) -> Json {
    obj(vec![
        ("c", Json::U64(body.c as u64)),
        ("j", Json::U64(body.j as u64)),
        ("decision", Json::U64(u64::from(body.decision))),
        (
            "commit",
            match body.commit {
                Commit::Eq(v) => obj(vec![("kind", Json::str("eq")), ("value", Json::U64(u64::from(v)))]),
                Commit::Ne(v) => obj(vec![("kind", Json::str("ne")), ("value", Json::U64(u64::from(v)))]),
            },
        ),
        ("candidates", reg_meanings_json(body.candidates)),
        ("loads", at_fields_json(body.loads)),
    ])
}

#[cfg(test)]
fn site_json(s: &Site) -> Json {
    obj(vec![
        ("entry", Json::U64(s.entry as u64)),
        ("exit", Json::U64(s.exit as u64)),
        ("test", Json::U64(s.test as u64)),
        ("bottom", s.bottom.map_or(Json::Null, |v| Json::U64(v as u64))),
        ("ray", Json::Arr(s.ray.iter().map(|&r| Json::U64(u64::from(r))).collect())),
        ("view", Json::U64(s.view as u64)),
        ("roots", Json::Arr(s.roots.iter().map(|&r| Json::U64(r as u64)).collect())),
        ("flags", Json::U64(u64::from(s.flags))),
        ("mask", Json::U64(u64::from(s.mask))),
        ("tmin", tmin_json(s.tmin)),
        ("outputs", reg_meanings_json(s.outputs)),
        ("loads", at_fields_json(s.loads)),
        ("body", s.body.as_ref().map_or(Json::Null, body_json)),
        ("pair", s.pair.map_or(Json::Null, |v| Json::U64(v as u64))),
    ])
}

#[cfg(test)]
fn sites_json(entries: &[Entry]) -> Json {
    Json::Arr(
        entries
            .iter()
            .map(|e| obj(vec![("hash", hash_json(e.hash)), ("sites", Json::Arr(e.sites.iter().map(site_json).collect()))]))
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// A small JSON reader/writer. The schema holds only objects, arrays, strings,
// booleans, null and unsigned integers; floats (t min is stored as bits) and
// negatives are rejected rather than silently converted.

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Json {
    Null,
    Bool(bool),
    U64(u64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    #[cfg(test)]
    fn str(s: &str) -> Json {
        Json::Str(s.to_string())
    }
}

pub(super) fn parse_json(text: &str) -> Result<Json, String> {
    let mut p = Parser { b: text.as_bytes(), i: 0 };
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("trailing bytes at {}", p.i));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.peek() == Some(byte) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected {:?} at {}", byte as char, self.i))
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => {
                self.literal("true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.literal("false")?;
                Ok(Json::Bool(false))
            }
            Some(b'n') => {
                self.literal("null")?;
                Ok(Json::Null)
            }
            Some(b'0'..=b'9') => self.number(),
            Some(c) => Err(format!("unexpected {:?} at {}", c as char, self.i)),
            None => Err("unexpected end".into()),
        }
    }

    fn literal(&mut self, s: &str) -> Result<(), String> {
        if self.b[self.i..].starts_with(s.as_bytes()) {
            self.i += s.len();
            Ok(())
        } else {
            Err(format!("expected {s} at {}", self.i))
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Json::Obj(out));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            self.expect(b':')?;
            let value = self.value()?;
            out.push((key, value));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Json::Obj(out));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.i)),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Json::Arr(out));
        }
        loop {
            out.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Json::Arr(out));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.i)),
            }
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        let digits = std::str::from_utf8(&self.b[start..self.i]).expect("digits");
        let value = digits.parse::<u64>().map_err(|e| format!("number at {start}: {e}"))?;
        Ok(Json::U64(value))
    }

    fn string(&mut self) -> Result<String, String> {
        self.ws();
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err("unterminated string".into());
            };
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(e) = self.peek() else {
                        return Err("unterminated escape".into());
                    };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xD800..0xDC00).contains(&hi) {
                                self.expect(b'\\')?;
                                self.expect(b'u')?;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err("bad surrogate".into());
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            out.push(char::from_u32(cp).ok_or_else(|| "bad code point".to_string())?);
                        }
                        other => return Err(format!("bad escape {other:?}")),
                    }
                }
                c if c < 0x20 => return Err("control byte in string".into()),
                c if c < 0x80 => out.push(c as char),
                _ => {
                    // UTF-8 sequence: step back and copy it.
                    self.i -= 1;
                    let rest = std::str::from_utf8(&self.b[self.i..]).map_err(|e| e.to_string())?;
                    let ch = rest.chars().next().ok_or_else(|| "bad UTF-8".to_string())?;
                    out.push(ch);
                    self.i += ch.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..4 {
            let Some(c) = self.peek() else {
                return Err("short \\u escape".into());
            };
            self.i += 1;
            let d = (c as char).to_digit(16).ok_or_else(|| "bad \\u digit".to_string())?;
            v = v * 16 + d;
        }
        Ok(v)
    }
}

/// Writes `j` pretty-printed with two spaces a level.
#[cfg(test)]
pub(super) fn write_json(j: &Json, indent: usize, out: &mut String) {
    match j {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::U64(n) => out.push_str(&n.to_string()),
        Json::Str(s) => write_string(s, out),
        Json::Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                pad(indent + 1, out);
                write_json(item, indent + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push(']');
        }
        Json::Obj(items) => {
            if items.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (i, (k, v)) in items.iter().enumerate() {
                pad(indent + 1, out);
                write_string(k, out);
                out.push_str(": ");
                write_json(v, indent + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push('}');
        }
    }
}

#[cfg(test)]
fn pad(indent: usize, out: &mut String) {
    for _ in 0..indent {
        out.push_str("  ");
    }
}

#[cfg(test)]
fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------------
// Tests and the one-shot exporter

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_sampler_words_are_checked() {
        let json = parse_json("[[0,1,2,3,4,5,6,7,8,4294967295]]").unwrap();
        let Json::Arr(items) = json else { panic!("array expected") };
        assert_eq!(parse_static_samplers(&items).unwrap(), vec![[0, 1, 2, 3, 4, 5, 6, 7, 8, u32::MAX]]);
        let Json::Arr(short) = parse_json("[[1,2]]").unwrap() else { panic!("array expected") };
        assert!(parse_static_samplers(&short).is_err());
        let Json::Arr(overflow) = parse_json("[[0,0,0,0,0,0,0,0,0,4294967296]]").unwrap() else { panic!("array expected") };
        assert!(parse_static_samplers(&overflow).is_err());
    }

    #[test]
    fn optional_tiled_shadow_settings() {
        let text = current_tables_json();
        let old = parse(text.as_bytes()).unwrap();
        assert!(old.tiled_shadow_pairs.is_empty());
        assert!(old.tiled_shadow_pairs_keep_stripped.is_empty());
        assert!(!old.tiled_shadows_default_pairs);
        let text = format!("{},\"tiled_shadow_pairs\":[\"0x1\",\"0x2\"],\"tiled_shadow_pairs_keep_stripped\":[\"0x2\"],\"tiled_shadows_default\":\"pairs\"}}", text.trim_end().trim_end_matches('}'));
        let pack = parse(text.as_bytes()).unwrap();
        assert_eq!(pack.tiled_shadow_pairs, &[1, 2]);
        assert_eq!(pack.tiled_shadow_pairs_keep_stripped, &[2]);
        assert!(pack.tiled_shadows_default_pairs);
        let active = Active::new(Some(Box::leak(Box::new(pack))));
        assert!(active.tiled_shadow_pairs.contains(&1));
        assert!(active.tiled_shadow_pairs_keep_stripped.contains(&2));
    }

    #[test]
    fn duplicate_code_keys_keep_all_entries() {
        let mut pack = parse(current_tables_json().as_bytes()).unwrap();
        let mut entries = pack.code.to_vec();
        let duplicate = entries[0];
        let last = entries.len();
        entries.push(duplicate);
        pack.code = leak_slice(entries);
        let active = Active::new(Some(Box::leak(Box::new(pack))));
        let indexes = &active.code_index[&(duplicate.len, duplicate.fnv)];
        assert!(indexes.contains(&0) && indexes.contains(&last));
    }

    #[test]
    fn batch_slots_opt_out_is_optional() {
        let text = current_tables_json();
        let pack = parse(text.as_bytes()).unwrap();
        assert!(pack.batch_slots_opt_out.is_empty());
        let text = text.replacen("\"schema\": 1", "\"batch_slots_opt_out\": [17, 19], \"schema\": 1", 1);
        let pack = parse(text.as_bytes()).unwrap();
        assert_eq!(pack.batch_slots_opt_out, &[17, 19]);
        let active = Active::new(Some(Box::leak(Box::new(pack))));
        assert!(active.batch_slots_opt_out.contains(&17));
    }

    #[test]
    fn f16_strict_emulation_is_optional() {
        let text = current_tables_json();
        let pack = parse(text.as_bytes()).unwrap();
        assert!(pack.f16_strict_emulation.is_empty());
        let text = text.replacen("\"schema\": 1", "\"f16_strict_emulation\": [17, 19], \"schema\": 1", 1);
        let pack = parse(text.as_bytes()).unwrap();
        assert_eq!(pack.f16_strict_emulation, &[17, 19]);
        let active = Active::new(Some(Box::leak(Box::new(pack))));
        assert!(active.f16_strict_emulation.contains(&17));
        assert!(!active.f16_strict_emulation.contains(&18));
        let strict = super::super::by_hash::lowering_from(17, &active);
        let ordinary = super::super::by_hash::lowering_from(18, &active);
        assert!(strict.f16_strict);
        assert!(!ordinary.f16_strict);
        let entered = super::super::by_hash::enter_lowering(strict);
        assert!(super::super::by_hash::current_lowering().f16_strict);
        drop(entered);
        assert!(!super::super::by_hash::current_lowering().f16_strict);
    }

    #[test]
    fn optional_pairing_and_alike_opt_outs() {
        let text = current_tables_json();
        let pack = parse(text.as_bytes()).unwrap();
        assert!(pack.lane_pairs_lds_opt_out.is_empty());
        assert!(pack.alike_opt_out.is_empty());
        let text = text.replacen("\"schema\": 1",
            "\"lane_pairs_lds_opt_out\": [17], \"alike_opt_out\": [19], \"schema\": 1", 1);
        let pack = parse(text.as_bytes()).unwrap();
        let active = Active::new(Some(Box::leak(Box::new(pack))));
        let pair = super::super::by_hash::lowering_from(17, &active);
        let alike = super::super::by_hash::lowering_from(19, &active);
        assert!(pair.lane_pairs_lds_opt_out && !pair.alike_opt_out);
        assert!(alike.alike_opt_out && !alike.lane_pairs_lds_opt_out);
    }

    #[test]
    #[ignore = "requires a title pack"]
    fn loaded_pack_parses_from_environment() {
        let a = active();
        assert!(a.digest.is_some(), "title pack did not load");
        assert!(!a.tiled_shadow_pairs.is_empty());
        assert!(a.code_index.values().any(|entries| entries.len() > 1));
        println!("pack loaded: pairs={}, duplicate code keys={}", a.tiled_shadow_pairs.len(),
            a.code_index.values().filter(|entries| entries.len() > 1).count());
    }

    /// Every table is data: serializing the constants and parsing them back
    /// yields the same values (and leaks only in the test process).
    #[test]
    fn json_round_trip_matches_constants() {
        let text = current_tables_json();
        let pack = parse(text.as_bytes()).expect("exported tables parse");
        assert_eq!(pack.code, CODE);
        assert_eq!(pack.no_vignette, NO_VIGNETTE);
        assert_eq!(pack.names, NO_VIGNETTE_NAMES.as_slice());
        assert_eq!(pack.rules, TABLE);
        assert_eq!(pack.whole, WHOLE);
        assert_eq!(pack.alike, ALIKE);
        assert_eq!(pack.half_wave_lds, HALF_WAVE_LDS);
        assert_eq!(pack.batched_lane_reads, BATCHED_LANE_READS);
        assert_eq!(pack.counted_views, COUNTED_VIEWS);
        assert_eq!(pack.chosen_samplers, CHOSEN_SAMPLERS);
        assert_eq!(pack.own_barriers, OWN_BARRIERS);
        assert_eq!(pack.ordered_views, ORDERED_VIEWS);
        assert_eq!(pack.exchanged_adds, EXCHANGED_ADDS);
        assert_eq!(pack.idle_lds_reads, IDLE_LDS_READS);
        assert_eq!(pack.stripped_gone, STRIPPED_GONE);
        assert_eq!(pack.sites, SITE_TABLE);
    }

    /// The bytes actually written to a file load back to the constants.
    #[test]
    fn exported_file_round_trip_matches_constants() {
        let dir = std::env::temp_dir().join(format!("larp-title-pack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("shader-rules.json");
        let text = current_tables_json();
        std::fs::write(&path, &text).expect("write rules");
        let bytes = std::fs::read(&path).expect("read rules");
        let pack = parse(&bytes).expect("file parses");
        assert_eq!(pack.code, CODE);
        assert_eq!(pack.rules, TABLE);
        assert_eq!(pack.sites, SITE_TABLE);
        assert_eq!(pack.digest, *blake3::hash(&bytes).as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no file, the active tables and every indexed lookup are the
    /// constants' values (the same linear search, only hashed).
    #[test]
    fn absent_pack_falls_back_identically() {
        let a = Active::new(None);
        assert_eq!(a.code, CODE);
        assert_eq!(a.no_vignette, NO_VIGNETTE);
        assert_eq!(a.names, NO_VIGNETTE_NAMES.as_slice());
        assert_eq!(a.rules, TABLE);
        assert_eq!(a.whole, WHOLE);
        assert_eq!(a.sites, SITE_TABLE);
        assert_eq!(a.digest, None);
        for (i, r) in CODE.iter().enumerate() {
            let at = a.code_index.get(&(r.len, r.fnv)).expect("indexed");
            let first = CODE.iter().position(|x| (x.len, x.fnv) == (r.len, r.fnv)).unwrap();
            assert_eq!(first, at[0]);
            assert!(at.contains(&i));
        }
        for (i, (h, _, _)) in TABLE.iter().enumerate() {
            assert_eq!(a.rules_index.get(h), Some(&i));
        }
        for &(h, rule) in WHOLE {
            assert_eq!(a.whole_index.get(&h), Some(&rule));
        }
        for (i, e) in SITE_TABLE.iter().enumerate() {
            assert_eq!(a.sites_index.get(&e.hash), Some(&i));
        }
        assert_eq!(a.site_at.len(), SITE_TABLE.iter().map(|e| e.sites.len()).sum::<usize>());
        let mut expected_view = Vec::new();
        for e in SITE_TABLE {
            let mut views: Vec<usize> = Vec::new();
            for s in e.sites {
                if !views.contains(&s.view) {
                    views.push(s.view);
                }
                expected_view.push(views.iter().position(|&v| v == s.view).unwrap() as u32);
            }
        }
        assert_eq!(a.site_view, expected_view.as_slice());
        let mut first = 0u32;
        for e in SITE_TABLE {
            assert_eq!(a.sites_first.get(&e.hash), Some(&first));
            first += e.sites.len() as u32;
        }
    }

    /// Run with `LARP_TITLE_PACK=<exported file>`: the file wins, loads,
    /// and every table equals the constants it was exported from.
    #[test]
    #[ignore = "needs LARP_TITLE_PACK pointing at an exported shader-rules.json"]
    fn loaded_pack_matches_constants() {
        let a = active();
        assert!(a.digest.is_some(), "LARP_TITLE_PACK did not load a rules file");
        assert_eq!(a.code, CODE);
        assert_eq!(a.no_vignette, NO_VIGNETTE);
        assert_eq!(a.names, NO_VIGNETTE_NAMES.as_slice());
        assert_eq!(a.rules, TABLE);
        assert_eq!(a.whole, WHOLE);
        assert_eq!(a.alike, ALIKE.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.half_wave_lds, HALF_WAVE_LDS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.batched_lane_reads, BATCHED_LANE_READS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.counted_views, COUNTED_VIEWS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.chosen_samplers, CHOSEN_SAMPLERS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.own_barriers, OWN_BARRIERS.iter().copied().collect::<HashMap<_, _>>());
        assert_eq!(a.ordered_views, ORDERED_VIEWS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.exchanged_adds, EXCHANGED_ADDS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.idle_lds_reads, IDLE_LDS_READS.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.stripped_gone, STRIPPED_GONE.iter().copied().collect::<HashSet<_>>());
        assert_eq!(a.sites, SITE_TABLE);
        assert_eq!(a.digest, digest());
    }

    /// Run with `LARP_PINNED_CONTAINER=<saved .bin>`; prints the emitted
    /// DXIL's size and BLAKE3, so two runs (with and without
    /// `LARP_TITLE_PACK`) can be compared byte for byte.
    #[test]
    #[ignore = "needs LARP_PINNED_CONTAINER"]
    fn pinned_container_dxil_digest() {
        let path = std::env::var_os("LARP_PINNED_CONTAINER").expect("set LARP_PINNED_CONTAINER to a saved shader container");
        let bytes = std::fs::read(&path).expect("read container");
        match crate::emit::translate(&bytes) {
            Ok(s) => eprintln!(
                "pinned {}: dxil {} bytes blake3 {} (title pack: {})",
                std::path::Path::new(&path).display(),
                s.dxil.len(),
                blake3::hash(&s.dxil).to_hex(),
                if digest().is_some() { "file" } else { "constants" }
            ),
            Err(e) => panic!("pinned container does not translate: {e}"),
        }
    }

    /// Writes the current hardcoded tables to `LARP_TITLE_PACK_EXPORT`.
    /// One-shot: run with `--ignored`.
    #[test]
    #[ignore = "writes shader-rules.json to LARP_TITLE_PACK_EXPORT"]
    fn export_title_pack() {
        let path = std::env::var_os("LARP_TITLE_PACK_EXPORT").expect("set LARP_TITLE_PACK_EXPORT to the output shader-rules.json");
        let path = PathBuf::from(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("create output directory");
        }
        let text = current_tables_json();
        std::fs::write(&path, &text).expect("write rules");
        eprintln!("title pack: wrote {} bytes to {}", text.len(), path.display());
    }
}
