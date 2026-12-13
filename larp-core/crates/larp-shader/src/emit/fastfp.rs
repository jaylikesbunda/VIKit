//! Optional fast floating-point lowering, adapted from the DropItLikeItsHot
//! and vodka forks (GPL-3.0-or-later).

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::native::HwStage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastFp {
    Off,
    Report,
    Live,
}

impl FastFp {
    pub(crate) fn on(self) -> bool {
        self != Self::Off
    }
}

pub(super) fn lowering_mode(mode: FastFp, strict: bool) -> FastFp {
    if mode == FastFp::Live && strict { FastFp::Report } else { mode }
}

pub(super) fn nan_test(name: &str) -> bool {
    matches!(
        name,
        "v_cmp_class_f32" | "v_cmp_class_f16" | "v_cmpx_class_f32" | "v_cmpx_class_f16"
            | "v_cmp_o_f32" | "v_cmp_u_f32" | "v_cmpx_o_f32" | "v_cmpx_u_f32"
            | "v_cmp_o_f16" | "v_cmp_u_f16" | "v_cmpx_o_f16" | "v_cmpx_u_f16"
            | "v_cmp_class_f64" | "v_cmpx_class_f64"
            | "v_cmp_o_f64" | "v_cmp_u_f64" | "v_cmpx_o_f64" | "v_cmpx_u_f64"
    )
}

#[derive(Debug)]
struct Setting {
    mode: FastFp,
    only: Option<Vec<u64>>,
    skip: Vec<u64>,
    stages: u8,
}

fn mode_of(value: &str) -> FastFp {
    match value.trim() {
        "report" => FastFp::Report,
        "1" | "on" => FastFp::Live,
        _ => FastFp::Off,
    }
}

fn items(value: &str) -> impl Iterator<Item = &str> {
    value.split(|c: char| c == '+' || c == ',' || c == ';' || c.is_whitespace())
        .filter(|s| !s.is_empty())
}

fn hashes(value: &str) -> Vec<u64> {
    let mut hashes: Vec<_> = items(value)
        .filter_map(|item| {
            let item = item.strip_prefix("0x").unwrap_or(item);
            (item.len() == 16).then(|| u64::from_str_radix(item, 16).ok()).flatten()
        })
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    hashes
}

fn stage_bit(stage: HwStage) -> u8 {
    match stage {
        HwStage::Cs => 1,
        HwStage::Ms => 2,
        HwStage::Ps => 4,
        _ => 8,
    }
}

fn stages(value: Option<&str>) -> u8 {
    let Some(value) = value.filter(|s| items(s).next().is_some()) else { return 15 };
    items(value).fold(0, |mask, item| {
        mask | match item.to_ascii_lowercase().as_str() {
            "compute" | "cs" | "c" => 1,
            "mesh" | "ms" | "m" => 2,
            "pixel" | "ps" | "p" => 4,
            "other" | "vs" | "gs" | "hs" | "es" | "ls" | "o" => 8,
            "all" => 15,
            _ => 0,
        }
    })
}

fn setting() -> &'static Setting {
    static SETTING: OnceLock<Setting> = OnceLock::new();
    SETTING.get_or_init(|| {
        let mode = mode_of(&std::env::var("LARP_FAST_FP").unwrap_or_default());
        if mode == FastFp::Off {
            return Setting { mode, only: None, skip: Vec::new(), stages: 15 };
        }
        Setting {
            mode,
            only: std::env::var("LARP_FAST_FP_ONLY").ok().map(|v| hashes(&v)),
            skip: std::env::var("LARP_FAST_FP_SKIP").ok().map_or_else(Vec::new, |v| hashes(&v)),
            stages: stages(std::env::var("LARP_FAST_FP_STAGES").ok().as_deref()),
        }
    })
}

impl Setting {
    fn admits(&self, hash: u64, stage: HwStage) -> bool {
        self.stages & stage_bit(stage) != 0
            && self.only.as_ref().is_none_or(|list| list.binary_search(&hash).is_ok())
            && self.skip.binary_search(&hash).is_err()
    }

    fn key(&self) -> Vec<u8> {
        if self.mode != FastFp::Live {
            return Vec::new();
        }
        let mut key = b"LARP_FAST_FP=1#1\0".to_vec();
        key.push(self.stages);
        key.push(u8::from(self.only.is_some()));
        for list in [self.only.as_deref().unwrap_or(&[]), &self.skip] {
            key.extend((list.len() as u64).to_le_bytes());
            for value in list {
                key.extend(value.to_le_bytes());
            }
        }
        key
    }
}

pub fn key() -> Vec<u8> {
    setting().key()
}

thread_local! {
    static CURRENT: Cell<FastFp> = const { Cell::new(FastFp::Off) };
}

pub(super) struct Scope(FastFp);

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

pub(super) fn enter(hash: u64, stage: HwStage) -> Scope {
    let setting = setting();
    let mode = if setting.mode == FastFp::Live && !setting.admits(hash, stage) {
        FastFp::Report
    } else {
        setting.mode
    };
    Scope(CURRENT.replace(mode))
}

pub(crate) fn mode() -> FastFp {
    setting().mode
}

pub(crate) fn here() -> FastFp {
    CURRENT.get()
}

static CENSUS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static SITES: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub(crate) fn note_census(counts: [u64; 5]) {
    for (total, count) in CENSUS.iter().zip(counts) {
        total.fetch_add(count, Relaxed);
    }
}

pub(crate) fn note_site(site: usize) {
    SITES[site].fetch_add(1, Relaxed);
}

pub fn summary() -> Option<String> {
    (mode() != FastFp::Off).then(|| {
        let census = CENSUS.each_ref().map(|v| v.load(Relaxed));
        let sites = SITES.each_ref().map(|v| v.load(Relaxed));
        format!("fast fp: arithmetic={census:?}, lowering_sites={sites:?}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_and_report_add_no_key() {
        for mode in [FastFp::Off, FastFp::Report] {
            assert!(Setting { mode, only: None, skip: vec![], stages: 15 }.key().is_empty());
        }
        assert!(!Setting { mode: FastFp::Live, only: None, skip: vec![], stages: 15 }.key().is_empty());
        assert_eq!(mode_of(""), FastFp::Off);
        assert_eq!(mode_of("report"), FastFp::Report);
        assert_eq!(mode_of("1"), FastFp::Live);
    }

    #[test]
    fn strict_cones_disable_relaxed_lowering() {
        assert_eq!(lowering_mode(FastFp::Off, true), FastFp::Off);
        assert_eq!(lowering_mode(FastFp::Report, true), FastFp::Report);
        assert_eq!(lowering_mode(FastFp::Live, true), FastFp::Report);
        assert_eq!(lowering_mode(FastFp::Live, false), FastFp::Live);
        assert!(nan_test("v_cmp_class_f32"));
        assert!(nan_test("v_cmpx_u_f16"));
        assert!(nan_test("v_cmp_o_f32"));
        assert!(!nan_test("v_cmp_eq_f32"));
    }

    #[test]
    fn filters_are_scoped_and_skip_wins() {
        let setting = Setting { mode: FastFp::Live, only: Some(vec![1, 2]), skip: vec![2], stages: stages(Some("cs+ps")) };
        assert!(setting.admits(1, HwStage::Cs));
        assert!(!setting.admits(2, HwStage::Cs));
        assert!(!setting.admits(1, HwStage::Ms));
        assert!(!setting.admits(3, HwStage::Cs));
    }
}
