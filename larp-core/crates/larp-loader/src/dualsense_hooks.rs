//! Where the DualSense hooks go and what the title's structures look like
//! (`VICTORY_DUALSENSE_HOOKS`).
//!
//! Nothing about the title is built in. The launcher passes a comma-separated
//! list of `key=value` pairs; numbers are hexadecimal (`0x` optional).
//!
//! Pad effects (all required for them):
//! - `pad_vtable_rva`: the pad class's table entry that handles the effect list;
//! - `pad_handler_rva` (optional): the handler that entry must hold, as a check;
//! - `effect_kind_slot`: index of the table entry of an effect object that returns its kind;
//! - `effect_fields_off`: offset of an effect object's 24 bytes of fields.
//!
//! Haptics (all required for them):
//! - `mixer_fn_rva`: the mixer's per-group output step;
//! - `mixer_prologue`: the hex bytes (no separators) found at its start, at
//!   least 14 and at most 64 of them, ending on an instruction boundary: they
//!   are checked, then copied to the trampoline, so they must be whole
//!   instructions and position independent;
//! - `haptics_group_rva`: the pointer to the mix group manager;
//! - `audio_engine_rva`: the haptics group's index (u16);
//! - `group_count_off`, `groups_off`, `group_size`: the manager's group count
//!   (u32), group array pointer and the size of one group;
//! - `group_buffers_off`, `group_channels_off`, `group_output_off`,
//!   `group_sends_off`: inside a group, its channel buffer pointers, channel
//!   count (u32), output object and send count (u32).
//!
//! Every RVA must lie inside the image.

/// The shortest prologue the hook's 14-byte jump can replace.
pub const MIN_PROLOGUE: usize = 14;
const MAX_PROLOGUE: usize = 64;

/// The parsed values; `None` where a key was not given.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Hooks {
    pub pad_vtable_rva: Option<usize>,
    pub pad_handler_rva: Option<usize>,
    pub effect_kind_slot: Option<usize>,
    pub effect_fields_off: Option<usize>,
    pub mixer_fn_rva: Option<usize>,
    pub mixer_prologue: Option<Vec<u8>>,
    pub haptics_group_rva: Option<usize>,
    pub audio_engine_rva: Option<usize>,
    pub group_count_off: Option<usize>,
    pub groups_off: Option<usize>,
    pub group_size: Option<usize>,
    pub group_buffers_off: Option<usize>,
    pub group_channels_off: Option<usize>,
    pub group_output_off: Option<usize>,
    pub group_sends_off: Option<usize>,
}

/// What the pad effects need, all checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadSites {
    pub slot: usize,
    pub handler: Option<usize>,
    pub kind_slot: usize,
    pub fields_off: usize,
}

/// What the haptics need, all checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HapticsSites {
    pub mixer: usize,
    pub prologue: Vec<u8>,
    pub manager: usize,
    pub id: usize,
    pub group_count_off: usize,
    pub groups_off: usize,
    pub group_size: usize,
    pub group_buffers_off: usize,
    pub group_channels_off: usize,
    pub group_output_off: usize,
    pub group_sends_off: usize,
}

fn need<T: Copy>(v: Option<T>, key: &str) -> Result<T, String> {
    v.ok_or_else(|| format!("{key} is not set"))
}

/// The pad effects' sites, when all are given and the addresses inside the image.
pub fn pad_sites(h: &Hooks, image_size: usize) -> Result<PadSites, String> {
    let slot = need(h.pad_vtable_rva, "pad_vtable_rva")?;
    let kind_slot = need(h.effect_kind_slot, "effect_kind_slot")?;
    let fields_off = need(h.effect_fields_off, "effect_fields_off")?;
    inside("pad_vtable_rva", slot, 8, image_size)?;
    if let Some(handler) = h.pad_handler_rva {
        inside("pad_handler_rva", handler, 1, image_size)?;
    }
    Ok(PadSites {
        slot,
        handler: h.pad_handler_rva,
        kind_slot,
        fields_off,
    })
}

/// The haptics' sites, when all are given and the addresses inside the image.
pub fn haptics_sites(h: &Hooks, image_size: usize) -> Result<HapticsSites, String> {
    let mixer = need(h.mixer_fn_rva, "mixer_fn_rva")?;
    let prologue = h
        .mixer_prologue
        .clone()
        .ok_or("mixer_prologue is not set")?;
    let manager = need(h.haptics_group_rva, "haptics_group_rva")?;
    let id = need(h.audio_engine_rva, "audio_engine_rva")?;
    let sites = HapticsSites {
        mixer,
        manager,
        id,
        group_count_off: need(h.group_count_off, "group_count_off")?,
        groups_off: need(h.groups_off, "groups_off")?,
        group_size: need(h.group_size, "group_size")?,
        group_buffers_off: need(h.group_buffers_off, "group_buffers_off")?,
        group_channels_off: need(h.group_channels_off, "group_channels_off")?,
        group_output_off: need(h.group_output_off, "group_output_off")?,
        group_sends_off: need(h.group_sends_off, "group_sends_off")?,
        prologue,
    };
    if sites.group_size == 0 {
        return Err("group_size is 0".into());
    }
    inside("mixer_fn_rva", mixer, sites.prologue.len(), image_size)?;
    inside("haptics_group_rva", manager, 8, image_size)?;
    inside("audio_engine_rva", id, 2, image_size)?;
    Ok(sites)
}

fn inside(key: &str, rva: usize, len: usize, image_size: usize) -> Result<(), String> {
    if rva == 0 || rva.checked_add(len).is_none_or(|end| end > image_size) {
        return Err(format!(
            "{key}={rva:#x} is outside the image ({image_size:#x} bytes)"
        ));
    }
    Ok(())
}

fn hex_number(key: &str, value: &str) -> Result<usize, String> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    usize::from_str_radix(digits, 16)
        .map_err(|_| format!("{key}: `{value}` is not a hexadecimal number"))
}

fn hex_bytes(key: &str, value: &str) -> Result<Vec<u8>, String> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    if digits.len() % 2 != 0 || !digits.is_ascii() {
        return Err(format!("{key}: `{value}` is not whole hexadecimal bytes"));
    }
    let bytes = (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|_| format!("{key}: `{value}` is not hexadecimal"))?;
    if !(MIN_PROLOGUE..=MAX_PROLOGUE).contains(&bytes.len()) {
        return Err(format!(
            "{key}: {} bytes, need {MIN_PROLOGUE} to {MAX_PROLOGUE} ending on an instruction boundary",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Parses the list. An empty list is valid (all `None`); an unknown key, a
/// repeated key or a malformed value is an error.
pub fn parse(spec: &str) -> Result<Hooks, String> {
    let mut h = Hooks::default();
    for pair in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("`{pair}` is not key=value"))?;
        let (key, value) = (key.trim(), value.trim());
        let slot = match key {
            "mixer_prologue" => {
                let bytes = hex_bytes(key, value)?;
                if h.mixer_prologue.replace(bytes).is_some() {
                    return Err(format!("{key} is given twice"));
                }
                continue;
            }
            "pad_vtable_rva" => &mut h.pad_vtable_rva,
            "pad_handler_rva" => &mut h.pad_handler_rva,
            "effect_kind_slot" => &mut h.effect_kind_slot,
            "effect_fields_off" => &mut h.effect_fields_off,
            "mixer_fn_rva" => &mut h.mixer_fn_rva,
            "haptics_group_rva" => &mut h.haptics_group_rva,
            "audio_engine_rva" => &mut h.audio_engine_rva,
            "group_count_off" => &mut h.group_count_off,
            "groups_off" => &mut h.groups_off,
            "group_size" => &mut h.group_size,
            "group_buffers_off" => &mut h.group_buffers_off,
            "group_channels_off" => &mut h.group_channels_off,
            "group_output_off" => &mut h.group_output_off,
            "group_sends_off" => &mut h.group_sends_off,
            _ => return Err(format!("unknown key `{key}`")),
        };
        if slot.replace(hex_number(key, value)?).is_some() {
            return Err(format!("{key} is given twice"));
        }
    }
    Ok(h)
}

static DEFAULT_SPEC: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Set the hook specification supplied by the active title pack.
pub fn set_default_spec(spec: String) {
    let _ = DEFAULT_SPEC.set(spec);
}

/// The hooks from the environment: `None` when `VICTORY_DUALSENSE` is not `1`.
/// One line is logged when the list is missing or malformed; the controller's
/// light bar and trigger defaults still run, only the title hooks do not.
pub fn from_env() -> Option<Hooks> {
    let enabled = std::env::var_os("LARP_DUALSENSE").is_some_and(|v| v == "1")
        || std::env::var_os("VICTORY_DUALSENSE").is_some_and(|v| v == "1");
    if !enabled {
        return None;
    }
    let spec = std::env::var("LARP_DUALSENSE_HOOKS")
        .or_else(|_| std::env::var("VICTORY_DUALSENSE_HOOKS"))
        .unwrap_or_else(|_| DEFAULT_SPEC.get().cloned().unwrap_or_default());
    if spec.trim().is_empty() {
        tracing::warn!(
            "DualSense: VICTORY_DUALSENSE_HOOKS is not set; no title hooks (light bar and trigger defaults only)"
        );
        return Some(Hooks::default());
    }
    match parse(&spec) {
        Ok(h) => Some(h),
        Err(e) => {
            tracing::warn!(error = %e, "DualSense: VICTORY_DUALSENSE_HOOKS is malformed; no title hooks (light bar and trigger defaults only)");
            Some(Hooks::default())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made-up values, not any title's.
    const PAD: &str = "pad_vtable_rva=0x100,effect_kind_slot=3,effect_fields_off=10";
    const MIX: &str = "mixer_fn_rva=0x200,mixer_prologue=0102030405060708090a0b0c0d0e,haptics_group_rva=300,audio_engine_rva=0X400,group_count_off=0x1,groups_off=0x2,group_size=0x30,group_buffers_off=0x4,group_channels_off=0x5,group_output_off=0x6,group_sends_off=0x7";

    fn all() -> String {
        format!("{PAD},{MIX}")
    }

    #[test]
    fn default_spec_is_parseable() {
        set_default_spec(all());
        let spec = DEFAULT_SPEC.get().expect("default spec");
        assert_eq!(parse(spec).unwrap(), parse(&all()).unwrap());
    }

    #[test]
    fn parses_all_keys() {
        let h = parse(&all()).unwrap();
        assert_eq!(h.pad_vtable_rva, Some(0x100));
        assert_eq!(h.effect_kind_slot, Some(3));
        assert_eq!(h.effect_fields_off, Some(0x10));
        assert_eq!(h.haptics_group_rva, Some(0x300));
        assert_eq!(h.audio_engine_rva, Some(0x400));
        assert_eq!(h.group_size, Some(0x30));
        assert_eq!(h.mixer_prologue.as_ref().unwrap().len(), 14);
        assert_eq!(h.pad_handler_rva, None);
        let p = pad_sites(&h, 0x1000).unwrap();
        assert_eq!((p.slot, p.kind_slot, p.fields_off), (0x100, 3, 0x10));
        let s = haptics_sites(&h, 0x1000).unwrap();
        assert_eq!(
            (s.mixer, s.manager, s.id, s.group_sends_off),
            (0x200, 0x300, 0x400, 7)
        );
        assert_eq!(s.prologue[13], 0x0e);
    }

    #[test]
    fn partial_and_empty() {
        assert_eq!(parse("").unwrap(), Hooks::default());
        let h = parse(PAD).unwrap();
        assert!(pad_sites(&h, 0x1000).is_ok());
        assert!(
            haptics_sites(&h, 0x1000)
                .unwrap_err()
                .contains("mixer_fn_rva")
        );
        let h = parse(MIX).unwrap();
        assert!(pad_sites(&h, 0x1000).is_err());
        assert!(haptics_sites(&h, 0x1000).is_ok());
        // Each haptics key is required.
        for key in [
            "group_count_off",
            "groups_off",
            "group_size",
            "group_buffers_off",
            "group_channels_off",
            "group_output_off",
            "group_sends_off",
            "mixer_prologue",
            "audio_engine_rva",
        ] {
            let spec: Vec<&str> = MIX.split(',').filter(|p| !p.starts_with(key)).collect();
            let h = parse(&spec.join(",")).unwrap();
            assert!(
                haptics_sites(&h, 0x1000).unwrap_err().contains(key),
                "{key}"
            );
        }
        // A missing pad key.
        let h = parse("pad_vtable_rva=0x10,effect_kind_slot=1").unwrap();
        assert!(
            pad_sites(&h, 0x1000)
                .unwrap_err()
                .contains("effect_fields_off")
        );
    }

    #[test]
    fn malformed() {
        assert!(parse("pad_vtable_rva").is_err());
        assert!(parse("pad_vtable_rva=zz").is_err());
        assert!(parse("pad_vtable_rva=").is_err());
        assert!(parse("nonsense=0x10").is_err());
        assert!(parse("mixer_fn_rva=0x1,mixer_fn_rva=0x2").is_err());
        // Prologue: odd digits, not hex, too short, too long.
        assert!(parse("mixer_prologue=010").is_err());
        assert!(parse("mixer_prologue=zz02030405060708090a0b0c0d0e").is_err());
        assert!(parse("mixer_prologue=0102030405060708090a0b0c0d").is_err());
        assert!(parse(&format!("mixer_prologue={}", "00".repeat(65))).is_err());
        assert!(parse(&format!("mixer_prologue={}", "00".repeat(14))).is_ok());
        let h = parse(&all().replace("group_size=0x30", "group_size=0")).unwrap();
        assert!(haptics_sites(&h, 0x1000).is_err());
    }

    #[test]
    fn out_of_image() {
        let h = parse(&all()).unwrap();
        assert!(haptics_sites(&h, 0x1000).is_ok());
        // The prologue would run past the end.
        assert!(haptics_sites(&h, 0x200 + 13).is_err());
        assert!(haptics_sites(&h, 0x300).is_err());
        assert!(pad_sites(&h, 0x104).is_err());
        assert!(pad_sites(&h, 0x108).is_ok());
        let zero = parse(&all().replace("pad_vtable_rva=0x100", "pad_vtable_rva=0")).unwrap();
        assert!(pad_sites(&zero, 0x1000).is_err());
        let huge =
            parse(&all().replace("pad_vtable_rva=0x100", "pad_vtable_rva=0xffffffffffffffff"))
                .unwrap();
        assert!(pad_sites(&huge, 0x1000).is_err());
    }
}
