//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Default pipelines per worker process before respawn (`VIKIT_WARM_BATCH`
/// overrides, clamped 1..=2048). Larger batches amortize D3D12 device init and
/// `known-pipelines.bin`/`known-shaders.bin` scanning; crash/hang isolation
/// still costs at most one pipeline.
const DEFAULT_BATCH: usize = 256;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

fn batch_size() -> usize {
    std::env::var("VIKIT_WARM_BATCH")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_BATCH)
        .clamp(1, 2048)
}

fn worker_priority_class() -> u32 {
    const NORMAL_PRIORITY_CLASS: u32 = 0x20;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    match std::env::var("VIKIT_WARM_PRIORITY")
        .ok()
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("normal") => NORMAL_PRIORITY_CLASS,
        Some("idle") => IDLE_PRIORITY_CLASS,
        _ => BELOW_NORMAL_PRIORITY_CLASS,
    }
}

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

pub fn run(
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    save_library: bool,
    these: Option<String>,
    save_only: Option<PathBuf>,
) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    if let Some(list_path) = save_only {
        return save_library_pass(&dir, &list_path, jobs);
    }
    let began = Instant::now();
    known::use_translations(dir.with_file_name("shaders"));
    let fingerprint = known::fingerprint();
    let host_fp = known::host_fingerprint();
    let by_content = std::env::var_os("VIKIT_WARM_BY_CONTENT").is_none_or(|v| v != "0");
    let skip_untranslated = std::env::var_os("VIKIT_WARM_SKIP_UNTRANSLATED").is_none_or(|v| v != "0");
    let pieces_only_graphics = std::env::var("VICTORY_PIPELINE_PIECES_ONLY")
        .ok()
        .is_some_and(|v| v.trim() == "graphics");
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let entries = known::warm_entries(&dir);
    let any_translated = entries.iter().any(|e| e.effective.is_some());
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done_legacy: HashSet<&str> = HashSet::new();
    let mut done_v2: HashSet<(&str, &str)> = HashSet::new();
    let mut done_v3: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some(rest) = line.strip_prefix("v3 ") {
            let mut parts = rest.split(' ');
            if let (Some(hfp), Some(eff)) = (parts.next(), parts.next())
                && hfp == host_fp
            {
                done_v3.insert(eff);
            }
        } else if let Some(rest) = line.strip_prefix("v2 ") {
            let mut parts = rest.split(' ');
            if let (Some(hfp), Some(key), Some(cid)) = (parts.next(), parts.next(), parts.next())
                && hfp == host_fp
            {
                done_v2.insert((key, cid));
            }
        } else if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done_legacy.insert(key);
        }
    }
    let is_done = |n: usize| -> bool {
        let e = &entries[n];
        if done_legacy.contains(e.key.as_str()) {
            return true;
        }
        if by_content {
            if let Some(eff) = e.effective.as_deref()
                && done_v3.contains(eff)
            {
                return true;
            }
            if let Some(cid) = e.content.as_deref()
                && done_v2.contains(&(e.key.as_str(), cid))
            {
                return true;
            }
        }
        false
    };
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();

    let mut already_done = 0usize;
    let mut skipped_compute_pieces = 0usize;
    let mut skipped_untranslated = 0usize;
    let mut candidates: Vec<usize> = Vec::new();
    for (n, e) in entries.iter().enumerate() {
        if bad.contains(e.key.as_str()) {
            continue;
        }
        if used && !early.contains(e.key.as_str()) {
            continue;
        }
        if pieces_only_graphics && e.is_compute && e.is_pieces {
            skipped_compute_pieces += 1;
            continue;
        }
        if skip_untranslated && any_translated && e.effective.is_none() {
            skipped_untranslated += 1;
            continue;
        }
        if !again && is_done(n) {
            already_done += 1;
            continue;
        }
        candidates.push(n);
    }

    // Order early (drawn) pipelines first so deduplication picks an early
    // representative whenever a stock and pieces entry share one host PSO.
    candidates.sort_by_key(|&n| (!early.contains(entries[n].key.as_str()), &entries[n].key));

    // Collapse guest entries that produce the exact same effective host PSO
    // (same translated DXIL per stage + GraphicsState + host settings).
    let mut by_eff: HashMap<String, usize> = HashMap::new();
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut all: Vec<usize> = Vec::new();
    let mut deduped = 0usize;
    for n in candidates {
        if by_content && let Some(eff) = entries[n].effective.as_ref() {
            if let Some(&rep) = by_eff.get(eff) {
                groups.entry(rep).or_default().push(n);
                deduped += 1;
                continue;
            }
            by_eff.insert(eff.clone(), n);
        }
        groups.insert(n, vec![n]);
        all.push(n);
    }
    all.truncate(limit.unwrap_or(usize::MAX));

    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or((cores * 3 / 4).max(1)).max(1);
    let at_once = batch_size();
    println!(
        "{} pipelines known, {} made before ({fingerprint}, host {host_fp}), {} bad, {} skipped (compute-pieces: {}, untranslated: {}), {} deduped; {} unique to make, {jobs} processes (batch {at_once})",
        entries.len(),
        already_done,
        bad.len(),
        skipped_compute_pieces + skipped_untranslated,
        skipped_compute_pieces,
        skipped_untranslated,
        deduped,
        all.len()
    );
    let chunks: Vec<&[usize]> = all.chunks(at_once).collect();
    let next = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let succeeded = Mutex::new(Vec::<usize>::new());
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk;
                    while !rest.is_empty() {
                        let (made, ended) = child(rest, |n, ms, there| {
                            if ms >= SLOW_MS {
                                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", entries[n].key);
                            }
                            if there {
                                lock(&succeeded).push(n);
                            }
                            let mut state = lock(&state);
                            state.0.push(ms);
                            state.1 += usize::from(!there);
                            let count = state.0.len();
                            if count % 1000 == 0 {
                                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
                            }
                            drop(state);
                            let mut out = lock(&done_out);
                            if let Some(eff) = entries[n].effective.as_deref() {
                                let _ = writeln!(out, "v3 {host_fp} {eff}");
                            }
                            if let Some(members) = groups.get(&n) {
                                for &m in members {
                                    if let Some(cid) = entries[m].content.as_deref() {
                                        let _ = writeln!(out, "v2 {host_fp} {} {cid}", entries[m].key);
                                    } else {
                                        let _ = writeln!(out, "{fingerprint} {}", entries[m].key);
                                    }
                                }
                            }
                        });
                        rest = &rest[made.min(rest.len())..];
                        match (ended, rest.split_first()) {
                            (Some(why), Some((&n, after))) => {
                                // The one it was at.
                                println!("pipeline {n} {}: {why}", entries[n].key);
                                let _ = writeln!(lock(&bad_out), "{} {why}", entries[n].key);
                                lock(&state).2 += 1;
                                rest = after;
                            }
                            _ => break,
                        }
                    }
                }
            });
        }
    });
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );

    let want_save = save_library
        || used
        || std::env::var_os("VIKIT_WARM_SAVE_LIBRARY").is_some_and(|v| v == "1");
    if want_save {
        let mut to_save: Vec<usize> = if used {
            // Save every unique drawn pipeline (including ones already warmed
            // into NVIDIA's cache before this invocation) so fresh runs get
            // durable `LoadPipeline` hits in `host-pipelines.bin`.
            let mut seen_eff: HashSet<&str> = HashSet::new();
            let mut idxs = Vec::new();
            for (n, e) in entries.iter().enumerate() {
                if !early.contains(e.key.as_str()) || bad.contains(e.key.as_str()) {
                    continue;
                }
                if pieces_only_graphics && e.is_compute && e.is_pieces {
                    continue;
                }
                if skip_untranslated && any_translated && e.effective.is_none() {
                    continue;
                }
                if let Some(eff) = e.effective.as_deref() && !seen_eff.insert(eff) {
                    continue;
                }
                idxs.push(n);
            }
            idxs.truncate(limit.unwrap_or(usize::MAX));
            idxs
        } else {
            succeeded.into_inner().unwrap_or_else(|e| e.into_inner())
        };
        if !to_save.is_empty() {
            to_save.sort_unstable();
            to_save.dedup();
            run_save_library_child(&dir, &to_save, jobs)?;
        }
    }
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Spawns one single-owner child process to store `indices` into
/// `host-pipelines.bin` using multiple threads in that single process and
/// save atomically (with periodic checkpoints).
fn run_save_library_child(dir: &Path, indices: &[usize], jobs: usize) -> Result<()> {
    let list_path = dir.join(format!("warm-save-{}.txt", std::process::id()));
    let body: String = indices.iter().map(usize::to_string).collect::<Vec<_>>().join("\n");
    std::fs::write(&list_path, body)?;
    let exe = std::env::current_exe()?;
    let threads = jobs.clamp(1, 8);
    println!(
        "saving {} unique pipelines into host-pipelines.bin (single-owner, {threads} threads)...",
        indices.len()
    );
    let status = Command::new(exe)
        .args(["warm", "--jobs", &threads.to_string(), "--save-only"])
        .arg(&list_path)
        .stdin(Stdio::null())
        .status()
        .context("spawning single-owner library save pass")?;
    let _ = std::fs::remove_file(&list_path);
    if !status.success() {
        anyhow::bail!("single-owner library save pass exited with {status}");
    }
    Ok(())
}

/// Has a process make `these`; how many it made, and how it ended if not well.
fn child(these: &[usize], mut each: impl FnMut(usize, f64, bool)) -> (usize, Option<String>) {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let priority = worker_priority_class();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(priority)
            .spawn()
    });
    let Ok(mut process) = spawned else { return (these.len(), None) };
    let Some(out) = process.stdout.take() else { return (these.len(), None) };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                each(n, ms, there == "1");
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        return (these.len(), None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    (made, Some(why))
}

/// What a crash-isolated parallel worker does (read-only library lookup, no concurrent save).
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    known::use_translations(cfg.cache_subdir("shaders")?);
    known::use_pipeline_cache(dir.to_path_buf());
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without saving (single-owner pass handles durable persistence).
    let _ = out.flush();
    std::process::exit(0)
}

/// Single-owner pass: loads/stores all listed pipelines into `host-pipelines.bin`
/// across multiple threads inside one process, checkpointing periodically and
/// saving atomically at the end.
fn save_library_pass(dir: &Path, list_path: &Path, jobs: Option<usize>) -> Result<()> {
    let text = std::fs::read_to_string(list_path)
        .with_context(|| format!("reading {}", list_path.display()))?;
    let indices: Vec<usize> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse().context("parsing save-only index"))
        .collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    known::use_translations(cfg.cache_subdir("shaders")?);
    known::use_pipeline_cache(dir.to_path_buf());
    let began = Instant::now();
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let threads = jobs.unwrap_or((cores * 3 / 4).max(1)).clamp(1, 8).min(indices.len().max(1));
    // Interleave indices across work buckets so slow compute pipelines are
    // balanced across all threads rather than clumped on one thread.
    let bucket_count = (threads * 4).min(indices.len().max(1));
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); bucket_count];
    for (i, &idx) in indices.iter().enumerate() {
        buckets[i % bucket_count].push(idx);
    }
    let next_bucket = AtomicUsize::new(0);
    let ok = AtomicUsize::new(0);
    let missing = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let last_checkpoint = AtomicUsize::new(0);
    let save_lock = Mutex::new(());
    let total = indices.len();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(bucket) = buckets.get(next_bucket.fetch_add(1, Ordering::Relaxed)) {
                    known::make(dir, bucket, |_, came| {
                        if let Some((_, there)) = came {
                            if there {
                                ok.fetch_add(1, Ordering::Relaxed);
                            } else {
                                missing.fetch_add(1, Ordering::Relaxed);
                            }
                            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                            if n % 250 == 0 || n == total {
                                let (loaded, made) = known::library_stats();
                                println!(
                                    "library progress: {n}/{total} ({:.0} s, loaded={loaded} made={made})",
                                    began.elapsed().as_secs_f64()
                                );
                                let _ = std::io::stdout().flush();
                            }
                            if n.saturating_sub(last_checkpoint.load(Ordering::Relaxed)) >= 500
                                && let Ok(_g) = save_lock.try_lock()
                                && n.saturating_sub(last_checkpoint.load(Ordering::Relaxed)) >= 500
                            {
                                last_checkpoint.store(n, Ordering::Relaxed);
                                known::save_library();
                            }
                        }
                    });
                }
            });
        }
    });
    known::save_library();
    let (loaded, made) = known::library_stats();
    println!(
        "library saved in {:.1} s: {} ok ({} missing), library loaded={} made={}",
        began.elapsed().as_secs_f64(),
        ok.load(Ordering::Relaxed),
        missing.load(Ordering::Relaxed),
        loaded,
        made
    );
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}
