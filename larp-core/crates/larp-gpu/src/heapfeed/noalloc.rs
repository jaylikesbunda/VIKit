//! Opt-in fast whole-range handling, adapted from the soggybiscot fork
//! (GPL-3.0-or-later).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

fn parse(value: &str) -> Mode {
    match value.trim() {
        "report" => Mode::Report,
        "verify" => Mode::Verify,
        "1" | "on" => Mode::Live,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var("LARP_FEED_NOALLOC").unwrap_or_default();
        let mode = parse(&value);
        if mode != Mode::Off {
            tracing::info!(?mode, "feed no-allocation mode");
            crate::stall::on_exit(report);
            if let Err(error) = std::thread::Builder::new().name("larp-feed-noalloc-report".into()).spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                report();
            }) {
                tracing::warn!(%error, "feed no-allocation report thread unavailable");
            }
        }
        mode
    })
}

static CHECKS: AtomicU64 = AtomicU64::new(0);
static FAST: AtomicU64 = AtomicU64::new(0);
static DIFFERS: AtomicU64 = AtomicU64::new(0);

fn report() {
    tracing::info!(
        checks = CHECKS.load(Relaxed),
        fast = FAST.load(Relaxed),
        noalloc_differs = DIFFERS.load(Relaxed),
        "feed no-allocation summary"
    );
}

fn overlaps_none(from: usize, to: usize, skip: &[(usize, usize)]) -> bool {
    if skip.is_empty() || to <= skip[0].0 || from >= skip[skip.len() - 1].1 {
        return true;
    }
    let i = skip.partition_point(|&(_, b)| b <= from);
    skip.get(i).is_none_or(|&(a, _)| a >= to)
}

pub(super) enum Pieces {
    Whole(Option<(usize, usize)>),
    Outside(super::OutsideIntoIter),
}

impl Iterator for Pieces {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Whole(piece) => piece.take(),
            Self::Outside(pieces) => pieces.next(),
        }
    }
}

fn select(mode: Mode, from: usize, to: usize, skip: &[(usize, usize)], _small: bool) -> Pieces {
    if mode == Mode::Off {
        return Pieces::Outside(super::outside(from, to, skip).into_iter());
    }
    let fast = from < to && overlaps_none(from, to, skip);
    if matches!(mode, Mode::Report | Mode::Verify) {
        CHECKS.fetch_add(1, Relaxed);
        if fast {
            FAST.fetch_add(1, Relaxed);
        }
    }
    if fast && mode == Mode::Live {
        return Pieces::Whole(Some((from, to)));
    }
    let pieces = super::outside(from, to, skip);
    if mode == Mode::Verify
        && fast
        && !pieces.iter().copied().eq(std::iter::once((from, to)))
    {
        DIFFERS.fetch_add(1, Relaxed);
    }
    Pieces::Outside(pieces.into_iter())
}

#[inline]
pub(super) fn pieces(from: usize, to: usize, skip: &[(usize, usize)], small: bool) -> Pieces {
    select(mode(), from, to, skip, small)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_opt_in() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("0"), Mode::Off);
        assert_eq!(parse("invalid"), Mode::Off);
        assert_eq!(parse("report"), Mode::Report);
        assert_eq!(parse("verify"), Mode::Verify);
        assert_eq!(parse("1"), Mode::Live);
    }

    #[test]
    fn sorted_ranges_obey_half_open_boundaries() {
        let skip = [(10, 20), (30, 40), (50, 60)];
        for (from, to) in [(0, 10), (20, 30), (21, 29), (40, 50), (60, 70)] {
            assert!(overlaps_none(from, to, &skip), "{from}..{to}");
        }
        for (from, to) in [(9, 11), (10, 20), (12, 18), (19, 21), (29, 31), (20, 51), (59, 61)] {
            assert!(!overlaps_none(from, to, &skip), "{from}..{to}");
        }
        assert!(overlaps_none(1, 2, &[]));
    }

    #[test]
    fn selections_match_outside() {
        for skip in [
            vec![],
            vec![(5, 10)],
            vec![(1, 2), (4, 6), (8, 9), (12, 14), (16, 18)],
            (0..12).map(|i| (3 * i + 1, 3 * i + 2)).collect(),
        ] {
            for from in 0..40 {
                for to in from..40 {
                    let expected: Vec<_> = super::super::outside(from, to, &skip).into_iter().collect();
                    for mode in [Mode::Off, Mode::Report, Mode::Verify, Mode::Live] {
                        for small in [false, true] {
                            assert_eq!(select(mode, from, to, &skip, small).collect::<Vec<_>>(), expected);
                        }
                    }
                }
            }
        }
    }
}
