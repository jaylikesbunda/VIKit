//! The external title pack: every build-specific table the rest of this
//! crate used to keep in code, in `profile.json` beside an
//! `early-pipelines.txt`.
//!
//! A pack is discovered once, at the first use ([`profile`]):
//!
//! 1. `LARP_TITLE_PACK`, a pack directory or its `profile.json`;
//! 2. `<game_dir>\title-pack\profile.json`, where `<game_dir>` is
//!    `LARP_GAME_DIR` (or the executable passed to [`discover_with`]'s
//!    directory);
//! 3. `%LOCALAPPDATA%\VIKitLauncher\packs\<exe-blake3>\profile.json`,
//!    where the hash comes from [`discover_with`] or `LARP_TITLE_BLAKE3`.
//!
//! The loader is deliberately forgiving: a missing, unreadable or malformed
//! pack makes every accessor return `None`, so callers fall back to the
//! constants still built into [`crate::hooks`], [`crate::mips`],
//! [`crate::settings`] and [`crate::sgd5`] exactly as before. None of those
//! built-in tables were removed: this phase externalizes them without
//! changing behavior when no pack is present.
//!
//! The `&'static` fields of the data structs are deserialized through the
//! helpers below, which leak each value once (a pack is loaded once per
//! process). That keeps the public structs borrowed and `Copy`, and it is
//! why a deserialized pack can be returned through the same API as the
//! constants.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Deserializer, Serialize};

use crate::hooks::Hooks;
use crate::mips::Mips;
use crate::settings::Setting;
use crate::subrender::Subrender;

/// The file a pack directory holds.
pub const PROFILE_FILE: &str = "profile.json";
/// The concatenation of the pack's `early_pipelines/*.txt` files.
pub const EARLY_PIPELINES_FILE: &str = "early-pipelines.txt";
/// The schema version written and accepted by this build.
pub const FORMAT_VERSION: u32 = 1;

/// `SGD5`'s file constants, which a pack may carry instead of the defaults
/// in [`crate::sgd5`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sgd5Data {
    pub magic: [u8; 4],
    pub marker: [u8; 4],
    pub max_unpacked: usize,
}

impl Sgd5Data {
    /// The values built into [`crate::sgd5`].
    fn hardcoded() -> Self {
        Self {
            magic: *crate::sgd5::MAGIC,
            marker: crate::sgd5::MARKER,
            max_unpacked: crate::sgd5::MAX_UNPACKED,
        }
    }
}

impl Default for Sgd5Data {
    fn default() -> Self {
        Self::hardcoded()
    }
}

/// The DualSense hook spec, optional in a pack. The field names match the
/// launcher's `VICTORY_DUALSENSE_HOOKS` keys (`larp-loader`
/// `dualsense_hooks`); `larp-game` only carries the data, it does not apply
/// it. `None` in a pack means the launcher's environment spec still rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualsenseHooks {
    #[serde(default)]
    pub pad_vtable_rva: Option<usize>,
    #[serde(default)]
    pub pad_handler_rva: Option<usize>,
    #[serde(default)]
    pub effect_kind_slot: Option<usize>,
    #[serde(default)]
    pub effect_fields_off: Option<usize>,
    #[serde(default)]
    pub mixer_fn_rva: Option<usize>,
    #[serde(default)]
    pub mixer_prologue: Option<Vec<u8>>,
    #[serde(default)]
    pub haptics_group_rva: Option<usize>,
    #[serde(default)]
    pub audio_engine_rva: Option<usize>,
    #[serde(default)]
    pub group_count_off: Option<usize>,
    #[serde(default)]
    pub groups_off: Option<usize>,
    #[serde(default)]
    pub group_size: Option<usize>,
    #[serde(default)]
    pub group_buffers_off: Option<usize>,
    #[serde(default)]
    pub group_channels_off: Option<usize>,
    #[serde(default)]
    pub group_output_off: Option<usize>,
    #[serde(default)]
    pub group_sends_off: Option<usize>,
}

/// One title pack: the same tables the crate builds in, in file form.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettingsPolicy {
    #[serde(default)]
    pub default_caps: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    pub min_values: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    pub motion_blur_least: Option<MotionBlurLeast>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotionBlurLeast {
    pub on: String,
    pub limit: String,
    pub scale: String,
    pub values: [f64; 3],
}

#[cfg(test)]
#[test]
fn settings_policy_is_optional_and_data_driven() {
    let empty: SettingsPolicy = serde_json::from_str("{}").unwrap();
    assert!(empty.default_caps.is_empty() && empty.min_values.is_empty() && empty.motion_blur_least.is_none());
    let policy: SettingsPolicy = serde_json::from_str(
        r#"{"default_caps":{"quality":0},"min_values":{"light":1},"motion_blur_least":{"on":"a","limit":"b","scale":"c","values":[1,1,0.1]}}"#,
    ).unwrap();
    assert_eq!(policy.default_caps["quality"], 0.0);
    assert_eq!(policy.min_values["light"], 1.0);
    assert_eq!(policy.motion_blur_least.unwrap().values, [1.0, 1.0, 0.1]);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    /// [`FORMAT_VERSION`].
    pub format: u32,
    /// A human label for the pack, if the exporter wrote one.
    #[serde(default)]
    pub title: Option<String>,
    pub hooks: Vec<Hooks>,
    pub mips: Vec<Mips>,
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub settings_policy: SettingsPolicy,
    #[serde(default)]
    pub sgd5: Sgd5Data,
    /// The build's [`Subrender`] table (also embedded in its [`Hooks`]).
    #[serde(default)]
    pub subrender: Option<Subrender>,
    #[serde(default)]
    pub dualsense_hooks: Option<DualsenseHooks>,
    /// The `early_pipelines/*.txt` files concatenated, in order.
    #[serde(default)]
    pub early_pipelines: Vec<String>,
}

impl Profile {
    /// The hooks of `blake3_hex` in this pack, if the pack has them.
    pub fn hook(&self, blake3_hex: &str) -> Option<&Hooks> {
        self.hooks.iter().find(|h| h.blake3.eq_ignore_ascii_case(blake3_hex))
    }

    /// The mip table of `blake3_hex` in this pack, if the pack has it.
    pub fn mips_for(&self, blake3_hex: &str) -> Option<&Mips> {
        self.mips.iter().find(|m| m.blake3.eq_ignore_ascii_case(blake3_hex))
    }
}

/// The pack loaded at the first call, or `None` when none was discovered or
/// the one found did not parse.
static PROFILE: OnceLock<Option<Profile>> = OnceLock::new();

struct EarlyPipelines {
    path: PathBuf,
    text: String,
}

static EARLY: OnceLock<Option<EarlyPipelines>> = OnceLock::new();

/// The discovered pack, loaded once.
pub fn profile() -> Option<&'static Profile> {
    PROFILE.get_or_init(|| load_from_dir(&discover()?)).as_ref()
}

/// The hooks a pack gives for `blake3_hex`; `None` if no pack, or the pack
/// has none for this build (the caller then uses its built-in table).
pub fn hooks_for(blake3_hex: &str) -> Option<&'static Hooks> {
    profile()?.hook(blake3_hex)
}

/// The mips a pack gives for `blake3_hex`.
pub fn mips_for(blake3_hex: &str) -> Option<&'static Mips> {
    profile()?.mips_for(blake3_hex)
}

/// The settings a pack gives, in file and menu order.
pub fn settings() -> Option<&'static [Setting]> {
    Some(&profile()?.settings)
}

/// The standalone subrender table a pack gives.
pub fn subrender() -> Option<&'static Subrender> {
    profile()?.subrender.as_ref()
}

/// The DualSense hook spec a pack carries.
pub fn dualsense_hooks() -> Option<&'static DualsenseHooks> {
    profile()?.dualsense_hooks.as_ref()
}

fn sgd5() -> Option<&'static Sgd5Data> {
    Some(&profile()?.sgd5)
}

/// The pack's SGD5 magic, if a pack is loaded.
pub fn sgd5_magic() -> Option<&'static [u8; 4]> {
    sgd5().map(|s| &s.magic)
}

/// The pack's SGD5 record marker, if a pack is loaded.
pub fn sgd5_marker() -> Option<&'static [u8; 4]> {
    sgd5().map(|s| &s.marker)
}

/// The pack's largest accepted SGD5 container, if a pack is loaded.
pub fn sgd5_max_unpacked() -> Option<usize> {
    sgd5().map(|s| s.max_unpacked)
}

/// The concatenated `early-pipelines.txt` of the discovered pack.
pub fn early_pipelines() -> Option<&'static str> {
    EARLY
        .get_or_init(|| {
            let dir = discover()?;
            let path = dir.join(EARLY_PIPELINES_FILE);
            let text = std::fs::read_to_string(&path).ok()?;
            Some(EarlyPipelines { path, text })
        })
        .as_ref()
        .map(|e| e.text.as_str())
}

/// Where the early-pipelines text came from, if a pack is loaded.
pub fn early_pipelines_path() -> Option<&'static Path> {
    let _ = early_pipelines()?;
    EARLY.get().and_then(|e| e.as_ref()).map(|e| e.path.as_path())
}

/// The pack directory the environment and the process point at, if any.
pub fn discover() -> Option<PathBuf> {
    discover_with(None, None)
}

/// Discovery for a known executable and/or its BLAKE3 hash. The launcher's
/// `LARP_TITLE_PACK`, the game directory's `title-pack` and
/// `%LOCALAPPDATA%\VIKitLauncher\packs\<hash>` are tried in that order.
pub fn discover_with(exe: Option<&Path>, blake3_hex: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("LARP_TITLE_PACK") {
        return Some(pack_dir(PathBuf::from(raw)));
    }
    if let Some(exe) = exe {
        if let Some(dir) = exe.parent() {
            let pack = dir.join("title-pack");
            if pack.join(PROFILE_FILE).is_file() {
                return Some(pack);
            }
        }
    }
    if let Some(game) = std::env::var_os("LARP_GAME_DIR") {
        let pack = PathBuf::from(game).join("title-pack");
        if pack.join(PROFILE_FILE).is_file() {
            return Some(pack);
        }
    }
    let hash = blake3_hex
        .map(str::to_owned)
        .or_else(|| std::env::var("LARP_TITLE_BLAKE3").ok());
    if let (Some(hash), Some(local)) = (hash, std::env::var_os("LOCALAPPDATA")) {
        let pack = PathBuf::from(local)
            .join("VIKitLauncher")
            .join("packs")
            .join(hash);
        if pack.join(PROFILE_FILE).is_file() {
            return Some(pack);
        }
    }
    None
}

/// A value of `LARP_TITLE_PACK` as a directory: the file itself or any
/// existing file's parent, else the path as given.
fn pack_dir(path: PathBuf) -> PathBuf {
    let named_profile = path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(PROFILE_FILE));
    if named_profile || path.is_file() {
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    } else {
        path
    }
}

/// Loads `<dir>/profile.json`; `None` when it is missing, unreadable,
/// malformed or of another [`FORMAT_VERSION`]. Errors are deliberately not
/// surfaced: callers must keep using their built-in tables.
pub fn load_from_dir(dir: &Path) -> Option<Profile> {
    let text = std::fs::read_to_string(dir.join(PROFILE_FILE)).ok()?;
    parse_profile_json(&text).ok()
}

/// Parses and validates one `profile.json` text.
pub fn parse_profile_json(text: &str) -> Result<Profile, String> {
    let profile: Profile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if profile.format != FORMAT_VERSION {
        return Err(format!(
            "profile format {} is not {FORMAT_VERSION}",
            profile.format
        ));
    }
    Ok(profile)
}

/// What [`write_pack`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSummary {
    pub dir: PathBuf,
    pub profile_bytes: usize,
    pub early_pipelines_bytes: usize,
    pub hooks: usize,
    pub mips: usize,
    pub settings: usize,
    pub early_pipelines: Vec<String>,
}

/// Writes the tables built into this crate to `dir` as `profile.json` and
/// `early-pipelines.txt`. One-shot: called by the exporter example and its
/// ignored test, never at runtime. The values serialized are the constants
/// themselves, so no offset is copied by hand.
pub fn write_pack(dir: &Path) -> io::Result<ExportSummary> {
    std::fs::create_dir_all(dir)?;

    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("early_pipelines");
    let mut names: Vec<String> = std::fs::read_dir(&source)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            name.ends_with(".txt").then_some(name)
        })
        .collect();
    names.sort();

    let mut early = String::new();
    for name in &names {
        let text = std::fs::read_to_string(source.join(name))?;
        if !early.is_empty() && !early.ends_with('\n') {
            early.push('\n');
        }
        early.push_str(&text);
        if !early.ends_with('\n') {
            early.push('\n');
        }
    }
    std::fs::write(dir.join(EARLY_PIPELINES_FILE), early.as_bytes())?;

    let title = crate::hooks::HOOKS
        .first()
        .map(|h| format!("{} (title pack, exported from built-in tables)", h.blake3));
    let profile = Profile {
        format: FORMAT_VERSION,
        title,
        hooks: crate::hooks::HOOKS.to_vec(),
        mips: crate::mips::MIPS.to_vec(),
        settings: crate::settings::HARDCODED_SETTINGS.to_vec(),
        settings_policy: SettingsPolicy::default(),
        sgd5: Sgd5Data::hardcoded(),
        subrender: Some(crate::subrender::SUBRENDER),
        dualsense_hooks: None,
        early_pipelines: names.clone(),
    };
    let json = serde_json::to_string_pretty(&profile).map_err(io::Error::other)?;
    std::fs::write(dir.join(PROFILE_FILE), json.as_bytes())?;

    Ok(ExportSummary {
        dir: dir.to_path_buf(),
        profile_bytes: json.len(),
        early_pipelines_bytes: early.len(),
        hooks: profile.hooks.len(),
        mips: profile.mips.len(),
        settings: profile.settings.len(),
        early_pipelines: names,
    })
}

// The structs that keep `&'static` fields cannot use serde's `Deserialize`
// derive: serde sees the `'static` lifetime and makes the whole impl borrow
// the input for `'static`. These manual impls read a `serde_json::Value`
// instead and leak each borrowed field once (a pack is read once per
// process). The rest of the graph, which contains only these structs and
// owned fields, keeps its derive.

fn object<'de, D: Deserializer<'de>>(deserializer: D) -> Result<serde_json::Value, D::Error> {
    serde_json::Value::deserialize(deserializer).map_err(serde::de::Error::custom)
}

macro_rules! field {
    ($object:ident, $key:literal) => {
        serde_json::from_value($object[$key].take()).map_err(serde::de::Error::custom)?
    };
}

macro_rules! leak_str {
    ($object:ident, $key:literal) => {{
        let text: String = field!($object, $key);
        Box::leak(text.into_boxed_str())
    }};
}

macro_rules! leak_opt_str {
    ($object:ident, $key:literal) => {{
        let text: Option<String> = field!($object, $key);
        text.map(|text| &*Box::leak(text.into_boxed_str()))
    }};
}

macro_rules! leak_bytes {
    ($object:ident, $key:literal) => {{
        let bytes: Vec<u8> = field!($object, $key);
        Box::leak(bytes.into_boxed_slice())
    }};
}

macro_rules! leak_slice {
    ($object:ident, $key:literal) => {{
        let values: Vec<_> = field!($object, $key);
        Box::leak(values.into_boxed_slice())
    }};
}

macro_rules! leak_names {
    ($object:ident, $key:literal) => {{
        let values: Vec<(u32, String)> = field!($object, $key);
        let names: Vec<(u32, &'static str)> = values
            .into_iter()
            .map(|(number, name)| (number, &*Box::leak(name.into_boxed_str())))
            .collect();
        Box::leak(names.into_boxed_slice())
    }};
}

macro_rules! leak_subrender {
    ($object:ident, $key:literal) => {{
        let value: Option<Subrender> = field!($object, $key);
        value.map(|subrender| &*Box::leak(Box::new(subrender)))
    }};
}

impl<'de> Deserialize<'de> for crate::hooks::Function {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            rva: field!(o, "rva"),
            entry: leak_bytes!(o, "entry"),
            rip_relative: leak_slice!(o, "rip_relative"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::Load {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            rva: field!(o, "rva"),
            old: leak_bytes!(o, "old"),
            new: leak_bytes!(o, "new"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::Pieces {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            create: field!(o, "create"),
            lock: field!(o, "lock"),
            graphics_root_view: field!(o, "graphics_root_view"),
            compute_root_view: field!(o, "compute_root_view"),
            bvh_geometry: field!(o, "bvh_geometry"),
            uav_alias: field!(o, "uav_alias"),
            loads: leak_slice!(o, "loads"),
            calls: field!(o, "calls"),
            globals: field!(o, "globals"),
            graphics_address_at: field!(o, "graphics_address_at"),
            graphics_size_at: field!(o, "graphics_size_at"),
            graphics_dirty_at: field!(o, "graphics_dirty_at"),
            graphics_page_at: field!(o, "graphics_page_at"),
            compute_address_at: field!(o, "compute_address_at"),
            compute_size_at: field!(o, "compute_size_at"),
            compute_dirty_at: field!(o, "compute_dirty_at"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::WatchedRings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            rings: leak_slice!(o, "rings"),
            thread_flags: field!(o, "thread_flags"),
            thread_mask: field!(o, "thread_mask"),
            live_counter: field!(o, "live_counter"),
            snapshot_counter: field!(o, "snapshot_counter"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::CopyBack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            view_init: field!(o, "view_init"),
            views_setup: field!(o, "views_setup"),
            target_create: field!(o, "target_create"),
            targets_a_clear: field!(o, "targets_a_clear"),
            copy_from_texture: field!(o, "copy_from_texture"),
            free_copy_dest: field!(o, "free_copy_dest"),
            query_item_create: field!(o, "query_item_create"),
            query_read: field!(o, "query_read"),
            calls: field!(o, "calls"),
            globals: field!(o, "globals"),
            region_sample: field!(o, "region_sample"),
            set_b_sample: field!(o, "set_b_sample"),
            set_b: field!(o, "set_b"),
            set_a_sample: field!(o, "set_a_sample"),
            set_a_pointers: leak_slice!(o, "set_a_pointers"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::RenderPhases {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            invoke: field!(o, "invoke"),
            id: field!(o, "id"),
            names: leak_names!(o, "names"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::hooks::Hooks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            blake3: leak_str!(o, "blake3"),
            pieces: field!(o, "pieces"),
            streamed: field!(o, "streamed"),
            stream_pager: field!(o, "stream_pager"),
            render_phases: field!(o, "render_phases"),
            render_phases_create: field!(o, "render_phases_create"),
            ingame_tick: field!(o, "ingame_tick"),
            post_frame_token: field!(o, "post_frame_token"),
            global_tables: field!(o, "global_tables"),
            descriptor_tables: field!(o, "descriptor_tables"),
            wcheap: field!(o, "wcheap"),
            upscaler_mode: field!(o, "upscaler_mode"),
            capacities: field!(o, "capacities"),
            subrender: leak_subrender!(o, "subrender"),
            viewports: field!(o, "viewports"),
            bvh_alloc: field!(o, "bvh_alloc"),
            bvh_free: field!(o, "bvh_free"),
            bvh_arena: field!(o, "bvh_arena"),
            bvh_alloc_fail: field!(o, "bvh_alloc_fail"),
            view_pool_free: field!(o, "view_pool_free"),
            stream_band: field!(o, "stream_band"),
            settings: field!(o, "settings"),
            copy_back: field!(o, "copy_back"),
            mip_counts: field!(o, "mip_counts"),
            video_planes: field!(o, "video_planes"),
            heap_events: field!(o, "heap_events"),
            rain_height_range: field!(o, "rain_height_range"),
            speech: field!(o, "speech"),
            constant_alignments: leak_slice!(o, "constant_alignments"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::mips::Mips {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            blake3: leak_str!(o, "blake3"),
            residency_update: field!(o, "residency_update"),
            release_levels: field!(o, "release_levels"),
            release_ready: field!(o, "release_ready"),
            drop_ready: field!(o, "drop_ready"),
            swap_in: field!(o, "swap_in"),
            slot_free_memory: field!(o, "slot_free_memory"),
            gpu_address: field!(o, "gpu_address"),
            write_view: field!(o, "write_view"),
            rewrite_view: field!(o, "rewrite_view"),
            readback_once: field!(o, "readback_once"),
            init_loaded: field!(o, "init_loaded"),
            release: field!(o, "release"),
            fills: field!(o, "fills"),
            bc_level0: field!(o, "bc_level0"),
            wind_levels: field!(o, "wind_levels"),
            rows_from_memory: field!(o, "rows_from_memory"),
            ramp_address: field!(o, "ramp_address"),
            ramp_layout: field!(o, "ramp_layout"),
            calls: field!(o, "calls"),
            globals: field!(o, "globals"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::subrender::Table {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            rva: field!(o, "rva"),
            len: field!(o, "len"),
            stride: field!(o, "stride"),
            rows: leak_slice!(o, "rows"),
            by: field!(o, "by"),
            fill: field!(o, "fill"),
            sites: field!(o, "sites"),
            extra: leak_slice!(o, "extra"),
            fields: leak_slice!(o, "fields"),
            fix: leak_slice!(o, "fix"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::subrender::Site {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self { rva: field!(o, "rva"), old: leak_bytes!(o, "old") })
    }
}

impl<'de> Deserialize<'de> for crate::subrender::Built {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            call: field!(o, "call"),
            stride: field!(o, "stride"),
            by: field!(o, "by"),
            act: field!(o, "act"),
            rows: leak_slice!(o, "rows"),
            into: field!(o, "into"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::subrender::Particles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            alloc: field!(o, "alloc"),
            free: field!(o, "free"),
            size: field!(o, "size"),
            constructor: field!(o, "constructor"),
            arrays: field!(o, "arrays"),
            uses: leak_slice!(o, "uses"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::subrender::Subrender {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            tables: leak_slice!(o, "tables"),
            wait_semaphores: field!(o, "wait_semaphores"),
            semaphore_create: field!(o, "semaphore_create"),
            replay: leak_slice!(o, "replay"),
            dirty_words: field!(o, "dirty_words"),
            run_phases: field!(o, "run_phases"),
            count: field!(o, "count"),
            index_store: field!(o, "index_store"),
            tag_index: field!(o, "tag_index"),
            rank_bounds: field!(o, "rank_bounds"),
            async_compute: field!(o, "async_compute"),
            async_queue: field!(o, "async_queue"),
            context_slots: field!(o, "context_slots"),
            track_slots: field!(o, "track_slots"),
            shadow_views: field!(o, "shadow_views"),
            track_made: field!(o, "track_made"),
            built: leak_slice!(o, "built"),
            slot_viewports: field!(o, "slot_viewports"),
            grown: leak_slice!(o, "grown"),
            reset: field!(o, "reset"),
            particles: field!(o, "particles"),
            flag_at: field!(o, "flag_at"),
            index_at: field!(o, "index_at"),
            added: leak_slice!(o, "added"),
        })
    }
}

impl<'de> Deserialize<'de> for crate::settings::Choice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self { text: leak_str!(o, "text"), value: field!(o, "value") })
    }
}

impl<'de> Deserialize<'de> for crate::settings::Setting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut o = object(deserializer)?;
        Ok(Self {
            key: leak_str!(o, "key"),
            page: field!(o, "page"),
            label: leak_str!(o, "label"),
            about: leak_str!(o, "about"),
            target: field!(o, "target"),
            choices: leak_slice!(o, "choices"),
            when: field!(o, "when"),
            env: leak_opt_str!(o, "env"),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;
    use serde::Serialize;

    use super::*;
    use crate::mips::Mips;
    use crate::settings::{HARDCODED_SETTINGS, Setting};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "larp-title-pack-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn json<T: Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).expect("serialize")
    }

    fn round_trip<T: Serialize + DeserializeOwned>(value: &T) {
        let text = serde_json::to_string(value).expect("serialize");
        let back: T = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(
            json(value),
            json(&back),
            "deserialized value differs field for field"
        );
    }

    #[test]
    fn pack_structs_round_trip_field_for_field() {
        round_trip(&crate::hooks::HOOKS.to_vec());
        round_trip(&crate::mips::MIPS.to_vec());
        round_trip(&HARDCODED_SETTINGS.to_vec());
        round_trip(&crate::subrender::SUBRENDER);
        round_trip(&Sgd5Data::hardcoded());
    }

    #[test]
    fn exported_pack_loads_and_matches_the_constants() {
        let dir = temp_dir("export");
        let summary = write_pack(&dir).expect("export the pack");
        assert_eq!(summary.hooks, crate::hooks::HOOKS.len());
        assert_eq!(summary.mips, crate::mips::MIPS.len());
        assert_eq!(summary.settings, HARDCODED_SETTINGS.len());
        assert!(summary.profile_bytes > 0);
        assert!(dir.join(PROFILE_FILE).is_file());
        assert!(dir.join(EARLY_PIPELINES_FILE).is_file());

        let profile = load_from_dir(&dir).expect("the exported pack loads");
        assert_eq!(profile.format, FORMAT_VERSION);
        assert_eq!(
            json(&profile.hooks),
            json(&crate::hooks::HOOKS.to_vec()),
            "hooks differ from the built-in table"
        );
        assert_eq!(
            json(&profile.mips),
            json(&crate::mips::MIPS.to_vec()),
            "mips differ from the built-in table"
        );
        assert_eq!(
            json(&profile.settings),
            json(&HARDCODED_SETTINGS.to_vec()),
            "settings differ from the built-in table"
        );
        assert_eq!(
            json(&profile.subrender),
            json(&Some(crate::subrender::SUBRENDER)),
            "subrender differs from the built-in table"
        );
        assert_eq!(profile.sgd5, Sgd5Data::hardcoded());

        let known = crate::hooks::HOOKS[0].blake3;
        assert_eq!(profile.hook(known).expect("hook for the build").blake3, known);
        assert_eq!(
            profile.mips_for(known).expect("mips for the build").blake3,
            known
        );

        let early = std::fs::read_to_string(dir.join(EARLY_PIPELINES_FILE)).unwrap();
        assert!(early.contains("Title pipelines a first run"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_finds_the_game_directory_pack() {
        if std::env::var_os("LARP_TITLE_PACK").is_some() {
            // The explicit environment override wins by design.
            return;
        }
        let root = temp_dir("discovery");
        let game = root.join("game");
        let pack = game.join("title-pack");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join(PROFILE_FILE), "{}").unwrap();
        let exe = game.join("Game.exe");
        assert_eq!(discover_with(Some(&exe), None), Some(pack));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_or_malformed_pack_is_none() {
        let dir = temp_dir("missing");
        assert!(load_from_dir(&dir).is_none(), "an empty directory is no pack");

        std::fs::write(dir.join(PROFILE_FILE), "{ not json").unwrap();
        assert!(load_from_dir(&dir).is_none(), "malformed JSON is no pack");

        std::fs::write(dir.join(PROFILE_FILE), r#"{ "format": 999, "hooks": [], "mips": [], "settings": [] }"#)
            .unwrap();
        assert!(load_from_dir(&dir).is_none(), "another format is no pack");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_api_uses_the_built_in_table_without_a_pack() {
        // A pack installed in the test environment must not turn this into a
        // false failure; the important half is the no-pack case.
        if profile().is_none() {
            assert_eq!(
                json(&*crate::settings::SETTINGS),
                json(&HARDCODED_SETTINGS.to_vec()),
                "without a pack the settings API must be the built-in table"
            );
        } else {
            assert!(!crate::settings::SETTINGS.is_empty());
        }
    }

    #[test]
    fn types_are_borrowed_and_copy() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<Hooks>();
        assert_copy::<Mips>();
        assert_copy::<Setting>();
        assert_copy::<Subrender>();
    }
}
