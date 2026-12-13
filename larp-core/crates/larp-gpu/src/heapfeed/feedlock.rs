//! Optional staged-feed lock modes, adapted from the soggybiscot fork
//! (GPL-3.0-or-later).

use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::core::Interface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Report,
    Lean,
    Split,
    Verify,
}

fn parse(value: &str) -> Mode {
    match value.trim() {
        "report" => Mode::Report,
        "lean" => Mode::Lean,
        "1" | "on" => Mode::Split,
        "verify" => Mode::Verify,
        _ => Mode::Off,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse(&std::env::var("LARP_FEED_LOCK").unwrap_or_default());
        if mode != Mode::Off {
            tracing::info!(?mode, outside_max = outside_max(), "staged feed lock mode");
            crate::stall::on_exit(report);
            if let Err(error) = std::thread::Builder::new().name("larp-feed-lock-report".into()).spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                report();
            }) {
                tracing::warn!(%error, "feed lock report thread unavailable");
            }
        }
        mode
    })
}

pub(super) fn outside_max() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("LARP_FEED_LOCK_OUTSIDE_MAX_KB")
            .ok().and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|kb| kb.checked_mul(1024))
            .unwrap_or(256 * 1024)
    })
}

impl Mode {
    pub(super) fn lean(self) -> bool {
        matches!(self, Self::Lean | Self::Split | Self::Verify)
    }

    pub(super) fn split(self, len: usize) -> bool {
        matches!(self, Self::Split | Self::Verify) && len <= outside_max()
    }
}

static SECTIONS: AtomicU64 = AtomicU64::new(0);
static OUTSIDE: AtomicU64 = AtomicU64::new(0);
static ORDER_BAD: AtomicU64 = AtomicU64::new(0);
static SENT_UNDONE: AtomicU64 = AtomicU64::new(0);
static DIFFER_UNCOVERED_BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) fn section(mode: Mode, outside: usize) {
    if matches!(mode, Mode::Report | Mode::Verify) {
        SECTIONS.fetch_add(1, Relaxed);
        OUTSIDE.fetch_add(outside as u64, Relaxed);
    }
}

struct Ticket {
    number: u64,
    from: usize,
    at: u64,
    offset: u64,
    buffer: usize,
    expected: Vec<u8>,
    actual: Option<Vec<u8>>,
}

#[derive(Default)]
struct Ledger {
    next: u64,
    tickets: Vec<Ticket>,
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger { next: 0, tickets: Vec::new() });

pub(super) fn reserved(from: usize, start: usize, piece: &super::Piece, expected: Vec<u8>) -> u64 {
    let mut ledger = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    let number = ledger.next;
    ledger.next = ledger.next.wrapping_add(1);
    ledger.tickets.push(Ticket {
        number,
        from,
        at: (from - start) as u64,
        offset: piece.offset,
        buffer: piece.buffer.as_raw() as usize,
        expected,
        actual: None,
    });
    number
}

pub(super) fn completed(number: u64, actual: Vec<u8>) {
    let mut ledger = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ticket) = ledger.tickets.iter_mut().find(|ticket| ticket.number == number) {
        ticket.actual = Some(actual);
    } else {
        ORDER_BAD.fetch_add(1, Relaxed);
    }
}

fn uncovered(tickets: &[Ticket]) -> u64 {
    let mut count = 0;
    for (i, ticket) in tickets.iter().enumerate() {
        let Some(actual) = &ticket.actual else { continue };
        for (offset, (&expected, &value)) in ticket.expected.iter().zip(actual).enumerate() {
            if expected == value {
                continue;
            }
            let address = ticket.from + offset;
            let later = tickets[i + 1..].iter().rev().find_map(|next| {
                let offset = address.checked_sub(next.from)?;
                next.actual.as_ref()?.get(offset).copied()
            });
            if later != Some(expected) {
                count += 1;
            }
        }
    }
    count
}

fn order_differences(tickets: &[Ticket], queue: &[(u64, u64, u64, usize)]) -> u64 {
    let mut queue_at = 0;
    let mut last_at = 0;
    let mut bad = 0;
    for ticket in tickets {
        let found = queue.iter().enumerate().skip(queue_at).find(|&(index, q)| {
            let Some(relative) = ticket.at.checked_sub(q.0) else { return false };
            let len = ticket.expected.len() as u64;
            (index > queue_at || ticket.at >= last_at)
                && relative.checked_add(len).is_some_and(|end| end <= q.1)
                && q.2.checked_add(relative) == Some(ticket.offset)
                && q.3 == ticket.buffer
        });
        if let Some((index, _)) = found {
            queue_at = index;
            last_at = ticket.at;
        } else {
            bad += 1;
        }
    }
    bad
}

pub(super) fn sent(queue: &[super::Queued]) {
    let mut ledger = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    let queued: Vec<_> = queue.iter()
        .map(|q| (q.at, q.len, q.offset, q.buffer.as_raw() as usize))
        .collect();
    ORDER_BAD.fetch_add(order_differences(&ledger.tickets, &queued), Relaxed);
    SENT_UNDONE.fetch_add(ledger.tickets.iter().filter(|ticket| ticket.actual.is_none()).count() as u64, Relaxed);
    DIFFER_UNCOVERED_BYTES.fetch_add(uncovered(&ledger.tickets), Relaxed);
    ledger.tickets.clear();
}

fn report() {
    tracing::info!(
        sections = SECTIONS.load(Relaxed),
        outside_pieces = OUTSIDE.load(Relaxed),
        order_bad = ORDER_BAD.load(Relaxed),
        sent_undone = SENT_UNDONE.load(Relaxed),
        differ_uncovered_bytes = DIFFER_UNCOVERED_BYTES.load(Relaxed),
        "staged feed lock summary"
    );
}

fn wait_while<'a, T>(mut guard: MutexGuard<'a, T>, ready: &Condvar, waiting: impl Fn(&T) -> bool) -> MutexGuard<'a, T> {
    while waiting(&guard) {
        guard = ready.wait(guard).unwrap_or_else(|e| e.into_inner());
    }
    guard
}

pub(super) fn wait_copies(guard: MutexGuard<'static, super::Feed>) -> MutexGuard<'static, super::Feed> {
    wait_while(guard, &super::FEED_DONE, |feed| !feed.in_flight.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    #[test]
    fn modes_are_opt_in() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("report"), Mode::Report);
        assert_eq!(parse("lean"), Mode::Lean);
        assert_eq!(parse("1"), Mode::Split);
        assert_eq!(parse("verify"), Mode::Verify);
        assert!(!Mode::Off.split(0));
        assert!(!Mode::Lean.split(0));
        assert!(Mode::Split.split(0));
        assert!(Mode::Verify.split(0));
    }

    #[test]
    fn wait_copies_waits_until_completion() {
        let state = Arc::new((Mutex::new(true), Condvar::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = state.clone();
        let thread = std::thread::spawn(move || {
            let guard = worker.0.lock().unwrap();
            started_tx.send(()).unwrap();
            let _guard = wait_while(guard, &worker.1, |pending| *pending);
            done_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(20)).is_err());
        *state.0.lock().unwrap() = false;
        state.1.notify_all();
        done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        thread.join().unwrap();
    }

    fn ticket(number: u64, from: usize, at: u64, offset: u64, expected: &[u8], actual: &[u8]) -> Ticket {
        Ticket { number, from, at, offset, buffer: 1, expected: expected.to_vec(), actual: Some(actual.to_vec()) }
    }

    #[test]
    fn queued_pieces_keep_reservation_order() {
        let first = ticket(0, 100, 0, 20, &[1, 2], &[1, 2]);
        let second = ticket(1, 102, 2, 22, &[3, 4], &[3, 4]);
        assert_eq!(order_differences(&[first, second], &[(0, 4, 20, 1)]), 0);
        let first = ticket(0, 100, 0, 20, &[1, 2], &[1, 2]);
        let second = ticket(1, 102, 2, 22, &[3, 4], &[3, 4]);
        assert!(order_differences(&[second, first], &[(0, 4, 20, 1)]) > 0);
    }

    #[test]
    fn later_copies_cover_only_matching_changed_bytes() {
        let first = ticket(0, 100, 0, 0, &[1, 2], &[9, 8]);
        let second = ticket(1, 100, 0, 0, &[1], &[1]);
        assert_eq!(uncovered(&[first, second]), 1);
    }
}
