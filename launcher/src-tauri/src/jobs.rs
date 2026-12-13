use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use serde::{Deserialize, Serialize};
use shared_child::SharedChild;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::config::{
    default_config_dir, default_logs_dir, effective_cache_dir_for_runtime, ConfigStore, GameEntry,
    GlobalSettings, SessionPipelines,
};
use crate::env::{apply_diagnostics, build_environment_for_runtime, known_shader_book};
use crate::hardware;
use crate::mods;
use crate::runtime::{resolve_runtime_for_game, resolve_victory_diag_path, sync_companion_files};
use crate::saves;
use crate::util::{command_line, now_ts, strip_ansi};

const LOG_CAP: usize = 500;
const RETAINED_TERMINAL_JOBS: usize = 80;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobKind {
    Shaders,
    WarmUsed,
    WarmFull,
    PreparePlayable,
    PrepareFull,
    Run,
}

impl JobKind {
    pub fn is_prepare(self) -> bool {
        !matches!(self, Self::Run)
    }

    fn prepare_tier(self) -> Option<&'static str> {
        match self {
            Self::PreparePlayable => Some("playable"),
            Self::PrepareFull => Some("full"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobStatus {
    Queued,
    Running,
    Cancelling,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Cancelling)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub current: u64,
    pub total: Option<u64>,
    pub percent: Option<f32>,
    pub speed_per_second: Option<f32>,
    pub eta_seconds: Option<u64>,
    #[serde(default)]
    pub compiled: u64,
    #[serde(default)]
    pub cached: u64,
    #[serde(default)]
    pub aliased: u64,
    #[serde(default)]
    pub failed: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: String,
    pub game_id: String,
    pub game_title: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub phase: String,
    pub command: String,
    pub created_at: u64,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub progress: JobProgress,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    #[serde(default)]
    pub log_tail: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobLogEvent {
    job_id: String,
    line: String,
    stream: String,
    at: u64,
}

struct JobRecord {
    snapshot: JobSnapshot,
    batch_id: Option<String>,
    /// A preparation this Play waits for; started only once it is complete.
    depends_on: Option<String>,
    binary: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    logs: VecDeque<String>,
    needs_fsr_download: bool,
    needs_dlss_download: bool,
    needs_dlssg_sm86_download: bool,
    /// The proxy INI to write from this launch's settings before spawning.
    dlssg_sm86_ini: Option<(PathBuf, u32)>,
    /// A Run's report of the pipelines made in play (`parse_play_pipelines`).
    play_pipelines: Option<SessionPipelines>,
}

impl JobRecord {
    fn with_logs(&self) -> JobSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.log_tail = self.logs.iter().cloned().collect();
        snapshot
    }

    fn public_snapshot(&self) -> JobSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.log_tail.clear();
        snapshot
    }

    fn push_log(&mut self, line: String) {
        self.logs.push_back(line);
        while self.logs.len() > LOG_CAP {
            self.logs.pop_front();
        }
    }
}

#[derive(Default)]
struct ManagerState {
    jobs: BTreeMap<String, JobRecord>,
    children: HashMap<String, Arc<SharedChild>>,
    stdins: HashMap<String, Arc<Mutex<ChildStdin>>>,
    job_objects: HashMap<String, Arc<crate::job_object::JobHandle>>,
    active_prepare: Option<String>,
    active_run: Option<String>,
    cancel_requests: HashSet<String>,
    pause_requests: HashSet<String>,
}

#[derive(Clone)]
pub struct ProcessManager {
    inner: Arc<ProcessManagerInner>,
}

struct ProcessManagerInner {
    app: AppHandle,
    config: ConfigStore,
    state: Mutex<ManagerState>,
}

impl ProcessManager {
    pub fn new(app: AppHandle, config: ConfigStore) -> Self {
        Self {
            inner: Arc::new(ProcessManagerInner {
                app,
                config,
                state: Mutex::new(ManagerState::default()),
            }),
        }
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        let state = lock(&self.inner.state);
        let mut jobs: Vec<_> = state.jobs.values().map(JobRecord::with_logs).collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.created_at));
        jobs
    }

    pub fn enqueue_prepare(&self, game_id: &str, full: bool) -> Result<Vec<JobSnapshot>, String> {
        let config = self.inner.config.get();
        let game = config
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| "game not found".to_string())?;
        {
            let state = lock(&self.inner.state);
            if state.jobs.values().any(|record| {
                record.snapshot.game_id == game_id
                    && record.snapshot.kind.is_prepare()
                    && record.snapshot.status.active()
            }) {
                return Err("a preparation job is already queued or running for this game".into());
            }
        }

        let batch_id = Uuid::new_v4().to_string();
        let kind = if full {
            JobKind::PrepareFull
        } else {
            let runtime = resolve_runtime_for_game(&config.settings, Some(&game))
                .and_then(|(path, _)| crate::runtime::runtime_id(&path));
            setup_kind(&config.settings, &game, runtime.as_deref())
        };
        let prepare = self.make_job_record(&config.settings, &game, kind, Some(batch_id), false)?;
        let snapshots = vec![prepare.with_logs()];
        {
            let mut state = lock(&self.inner.state);
            state.jobs.insert(prepare.snapshot.id.clone(), prepare);
        }
        for snapshot in &snapshots {
            self.emit_job(snapshot.clone());
        }
        self.pump_queue();
        Ok(snapshots)
    }

    pub fn enqueue_play(&self, game_id: &str, no_mods: bool) -> Result<JobSnapshot, String> {
        let config = self.inner.config.get();
        let game = config
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| "game not found".to_string())?;
        if !game.exe_path.is_file() {
            return Err(format!(
                "executable does not exist: {}",
                game.exe_path.display()
            ));
        }
        {
            let state = lock(&self.inner.state);
            if state.jobs.values().any(|record| {
                record.snapshot.kind == JobKind::Run
                    && matches!(
                        record.snapshot.status,
                        JobStatus::Running | JobStatus::Cancelling | JobStatus::Queued
                    )
            }) {
                return Err("another game is already running or starting".into());
            }
        }
        let is_larp = crate::runtime::resolve_runtime_for_game(&config.settings, Some(&game))
            .is_some_and(|(path, _)| crate::runtime::is_larp_runtime(&path));
        let runtime_id = crate::runtime::resolve_runtime_for_game(&config.settings, Some(&game))
            .and_then(|(path, _)| crate::runtime::runtime_id(&path));
        let mut prepare = None;
        let mut dependency = None;
        let mut batch_id = None;
        if is_larp {
            let existing = {
                let state = lock(&self.inner.state);
                state
                    .jobs
                    .values()
                    .find(|record| {
                        record.snapshot.game_id == game_id
                            && record.snapshot.kind.is_prepare()
                            && (record.snapshot.status.active()
                                || record.snapshot.status == JobStatus::Paused)
                    })
                    .map(|record| (record.snapshot.id.clone(), record.batch_id.clone()))
            };
            if let Some((id, batch)) = existing {
                dependency = Some(id);
                batch_id = batch;
            } else {
                let batch = Uuid::new_v4().to_string();
                let record = self.make_job_record(
                    &config.settings,
                    &game,
                    setup_kind(&config.settings, &game, runtime_id.as_deref()),
                    Some(batch.clone()),
                    false,
                )?;
                dependency = Some(record.snapshot.id.clone());
                batch_id = Some(batch);
                prepare = Some(record);
            }
        }
        let mut record =
            self.make_job_record(&config.settings, &game, JobKind::Run, batch_id, no_mods)?;
        record.depends_on = dependency;
        let snapshot = record.with_logs();
        {
            let mut state = lock(&self.inner.state);
            if let Some(prepare) = prepare {
                let prepare_snapshot = prepare.with_logs();
                state.jobs.insert(prepare.snapshot.id.clone(), prepare);
                self.emit_job(prepare_snapshot);
            }
            state.jobs.insert(record.snapshot.id.clone(), record);
        }
        self.emit_job(snapshot.clone());
        self.pump_queue();
        Ok(snapshot)
    }

    pub fn pause_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let (child, stdin, job, kind) = {
            let mut state = lock(&self.inner.state);
            let status = state
                .jobs
                .get(job_id)
                .ok_or_else(|| "job not found".to_string())?
                .snapshot
                .status;
            match status {
                JobStatus::Queued => {
                    let record = state
                        .jobs
                        .get_mut(job_id)
                        .ok_or_else(|| "job not found".to_string())?;
                    record.snapshot.status = JobStatus::Paused;
                    record.snapshot.phase = "Paused before start".into();
                    let snapshot = record.public_snapshot();
                    drop(state);
                    self.emit_job(snapshot.clone());
                    return Ok(snapshot);
                }
                JobStatus::Running => {
                    state.pause_requests.insert(job_id.to_string());
                    let child = state.children.get(job_id).cloned();
                    let stdin = state.stdins.get(job_id).cloned();
                    let job = state.job_objects.get(job_id).cloned();
                    let kind = state
                        .jobs
                        .get(job_id)
                        .map(|r| r.snapshot.kind)
                        .ok_or_else(|| "job not found".to_string())?;
                    let record = state
                        .jobs
                        .get_mut(job_id)
                        .ok_or_else(|| "job not found".to_string())?;
                    record.snapshot.status = JobStatus::Cancelling;
                    record.snapshot.phase = "Pausing safely; completed cache work is kept".into();
                    let snapshot = record.public_snapshot();
                    drop(state);
                    self.emit_job(snapshot);
                    (child, stdin, job, kind)
                }
                JobStatus::Paused => return Ok(state.jobs[job_id].public_snapshot()),
                _ => return Err("only queued or running jobs can be paused".into()),
            }
        };
        if let Some(stdin) = stdin {
            if send_stdin(&stdin, "pause\n") {
                let fallback = child.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_secs(300));
                    if fallback
                        .as_ref()
                        .is_some_and(|child| child.try_wait().ok().flatten().is_none())
                    {
                        if let Some(job) = job {
                            job.terminate(130);
                        }
                    }
                });
            } else if let Some(child) = child {
                request_child_stop(child);
            }
        } else if let Some(child) = child {
            let _ = kind;
            request_child_stop(child);
        }
        self.snapshot(job_id).ok_or_else(|| "job not found".into())
    }

    pub fn resume_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        {
            let mut state = lock(&self.inner.state);
            let record = state
                .jobs
                .get_mut(job_id)
                .ok_or_else(|| "job not found".to_string())?;
            if record.snapshot.status != JobStatus::Paused {
                return Err("only paused jobs can be resumed".into());
            }
            record.snapshot.status = JobStatus::Queued;
            record.snapshot.phase = "Queued to resume".into();
            record.snapshot.error = None;
            record.snapshot.exit_code = None;
            record.snapshot.started_at = None;
            record.snapshot.ended_at = None;
            record
                .push_log("queued to resume; VIKit skips work already present in the cache".into());
        }
        let snapshot = self
            .snapshot(job_id)
            .ok_or_else(|| "job not found".to_string())?;
        self.emit_job(snapshot.clone());
        self.pump_queue();
        Ok(snapshot)
    }

    pub fn cancel_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let mut extra_emits = Vec::new();
        let (child, stdin, job, kind) = {
            let mut state = lock(&self.inner.state);
            let (status, batch_id) = {
                let rec = state
                    .jobs
                    .get(job_id)
                    .ok_or_else(|| "job not found".to_string())?;
                (rec.snapshot.status, rec.batch_id.clone())
            };
            match status {
                JobStatus::Queued | JobStatus::Paused => {
                    let record = state
                        .jobs
                        .get_mut(job_id)
                        .ok_or_else(|| "job not found".to_string())?;
                    record.snapshot.status = JobStatus::Cancelled;
                    record.snapshot.ended_at = Some(now_ts());
                    record.snapshot.phase = "Cancelled".into();
                    let snapshot = record.public_snapshot();
                    if let Some(batch) = batch_id {
                        extra_emits = cancel_queued_batch(&mut state, &batch, "Cancelled by user");
                    }
                    drop(state);
                    self.emit_job(snapshot.clone());
                    for snap in extra_emits {
                        self.emit_job(snap);
                    }
                    self.pump_queue();
                    return Ok(snapshot);
                }
                JobStatus::Running | JobStatus::Cancelling => {
                    state.pause_requests.remove(job_id);
                    state.cancel_requests.insert(job_id.to_string());
                    let child = state.children.get(job_id).cloned();
                    let stdin = state.stdins.get(job_id).cloned();
                    let job = state.job_objects.get(job_id).cloned();
                    let kind = state
                        .jobs
                        .get(job_id)
                        .map(|r| r.snapshot.kind)
                        .ok_or_else(|| "job not found".to_string())?;
                    let record = state
                        .jobs
                        .get_mut(job_id)
                        .ok_or_else(|| "job not found".to_string())?;
                    record.snapshot.status = JobStatus::Cancelling;
                    record.snapshot.phase = if record.snapshot.kind == JobKind::Run {
                        "Stopping game".into()
                    } else {
                        "Cancelling safely".into()
                    };
                    let snapshot = record.public_snapshot();
                    drop(state);
                    self.emit_job(snapshot);
                    (child, stdin, job, kind)
                }
                _ => return Err("job is already finished".into()),
            }
        };
        if let Some(stdin) = stdin {
            if send_stdin(&stdin, "cancel\n") {
                let fallback = child.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_millis(1600));
                    if fallback
                        .as_ref()
                        .is_some_and(|child| child.try_wait().ok().flatten().is_none())
                    {
                        if let Some(job) = job {
                            job.terminate(130);
                        } else if let Some(child) = fallback {
                            let _ = child.kill();
                        }
                    }
                });
            } else if let Some(child) = child {
                request_child_stop(child);
            }
        } else if let Some(child) = child {
            let _ = kind;
            request_child_stop(child);
        }
        self.snapshot(job_id).ok_or_else(|| "job not found".into())
    }

    /// Launcher close/crash path: ask every live preparation to stop, then
    /// terminate its Job Object. The job handles' kill-on-close is the final
    /// backstop if the process exits before this finishes.
    pub fn stop_all(&self) {
        let jobs: Vec<_> = {
            let state = lock(&self.inner.state);
            state
                .jobs
                .values()
                .filter(|record| record.snapshot.status.active())
                .map(|record| record.snapshot.id.clone())
                .collect()
        };
        for id in jobs {
            let _ = self.cancel_job(&id);
        }
        let jobs = {
            let state = lock(&self.inner.state);
            state.job_objects.values().cloned().collect::<Vec<_>>()
        };
        for job in jobs {
            job.terminate(130);
        }
    }

    pub fn snapshot(&self, job_id: &str) -> Option<JobSnapshot> {
        lock(&self.inner.state)
            .jobs
            .get(job_id)
            .map(JobRecord::with_logs)
    }

    fn make_job_record(
        &self,
        settings: &GlobalSettings,
        game: &GameEntry,
        kind: JobKind,
        batch_id: Option<String>,
        no_mods: bool,
    ) -> Result<JobRecord, String> {
        let diagnostics = settings.diagnostics.enabled && kind == JobKind::Run;
        if !diagnostics
            && settings.victory_path.is_none()
            && game.runtime_override.is_none()
            && crate::runtime::has_embedded_victory()
        {
            crate::runtime::ensure_embedded_runtime()?;
        }
        let (victory, runtime_profile) = if diagnostics {
            let diag = resolve_victory_diag_path().ok_or_else(|| {
                "the diagnostics runtime was not found; this launcher has none built in (place victory-diag.exe beside it) or turn Diagnostics off".to_string()
            })?;
            (diag, None)
        } else {
            resolve_runtime_for_game(settings, Some(game)).ok_or_else(|| {
                "no runtime was found; add one in Settings > Runtimes, or place larp.exe (or \
                 victory.exe) beside the launcher"
                    .to_string()
            })?
        };
        let cache_dir = effective_cache_dir_for_runtime(settings, runtime_profile.as_ref());
        let hardware = hardware::detect_hardware();
        let mut plan = build_environment_for_runtime(
            settings,
            runtime_profile.as_ref(),
            Some(&victory),
            game,
            &hardware,
            &cache_dir,
        );
        let mut profile_note = None;
        if diagnostics {
            let dir = default_logs_dir().join("profiles").join(format!(
                "{}-{}",
                now_ts(),
                std::process::id()
            ));
            if !settings.diagnostics.profile_at.trim().is_empty() {
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("creating {}: {e}", dir.display()))?;
                profile_note = Some(format!(
                    "timeline profile will be written to {}",
                    dir.display()
                ));
            }
            apply_diagnostics(&mut plan, &settings.diagnostics, &dir.join("timeline.json"));
        }
        // When Prepare workers is set to Automatic, leave 2 logical cores free so
        // Windows, the GPU driver, and the launcher UI stay responsive during
        // heavy shader/pipeline compilation.
        let jobs = settings.prepare_jobs.filter(|n| *n > 0).or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .map(|n| n.get().saturating_sub(2).max(1))
        });
        let mut args = Vec::new();
        let mut mod_notes = Vec::new();
        let is_larp = crate::runtime::is_larp_runtime(&victory);
        if is_larp {
            crate::env::preflight_larp_game(settings, game)?;
        }
        match kind {
            JobKind::Shaders => {
                if is_larp {
                    // `larp translate <paths> --jobs N --list`.
                    args.push("translate".into());
                    args.push(game.game_dir.to_string_lossy().to_string());
                    if let Some(n) = jobs {
                        args.extend(["--jobs".into(), n.to_string()]);
                    }
                    args.push("--list".into());
                } else {
                    args.push("shaders".into());
                    if let Some(n) = jobs {
                        args.extend(["--jobs".into(), n.to_string()]);
                    }
                    args.push(game.game_dir.to_string_lossy().to_string());
                    let book = known_shader_book(&cache_dir);
                    if book.is_file() {
                        args.push(book.to_string_lossy().to_string());
                    }
                }
            }
            JobKind::WarmUsed => {
                args.push("warm".into());
                if let Some(n) = jobs {
                    args.extend(["--jobs".into(), n.to_string()]);
                }
                if is_larp {
                    args.push("--used".into());
                } else {
                    args.push("--save-library".into());
                }
            }
            JobKind::WarmFull => {
                args.push("warm".into());
                if let Some(n) = jobs {
                    args.extend(["--jobs".into(), n.to_string()]);
                }
            }
            JobKind::PreparePlayable | JobKind::PrepareFull => {
                args.push("prepare".into());
                args.push(game.exe_path.to_string_lossy().to_string());
                args.push("--tier".into());
                args.push(kind.prepare_tier().unwrap_or("playable").into());
                if let Some(n) = jobs {
                    args.extend(["--jobs".into(), n.to_string()]);
                }
                let drivers = settings
                    .prepare_driver_workers
                    .filter(|n| *n > 0)
                    .unwrap_or_else(|| {
                        std::thread::available_parallelism()
                            .map_or(4, |n| (n.get().saturating_mul(3) / 4).clamp(4, 16))
                    });
                args.extend(["--driver-workers".into(), drivers.to_string()]);
            }
            JobKind::Run => {
                if no_mods {
                    plan.env.retain(|key, _| {
                        ![
                            "LARP_MOD_PLAN",
                            "LARP_LOAD_DLLS",
                            "VICTORY_MOD_PLAN",
                            "VICTORY_LOAD_DLLS",
                            "LARP_TITLE_SOURCE_EXE",
                            "LARP_TITLE_BASE_BLAKE3",
                            "LARP_TITLE_RUNTIME_PATCHED",
                        ]
                        .iter()
                        .any(|name| key.eq_ignore_ascii_case(name))
                    });
                }
                let config_dir = self
                    .inner
                    .config
                    .path()
                    .parent()
                    .map(PathBuf::from)
                    .unwrap_or_else(default_config_dir);
                let mod_plan =
                    mods::prepare_launch_mods(&config_dir, settings, game, &victory, no_mods)?;
                if !mod_plan.load_dlls.is_empty() {
                    let joined: Vec<String> = mod_plan
                        .load_dlls
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect();
                    let key = if is_larp {
                        "LARP_LOAD_DLLS"
                    } else {
                        "VICTORY_LOAD_DLLS"
                    };
                    let next = match plan.env.get(key) {
                        Some(existing) if !existing.trim().is_empty() => {
                            format!("{existing};{}", joined.join(";"))
                        }
                        _ => joined.join(";"),
                    };
                    plan.env.insert(key.into(), next);
                }
                if is_larp {
                    for (key, value) in mods::viper_identity_env(&mod_plan) {
                        plan.env.insert(key, value);
                    }
                }
                for (key, value) in &mod_plan.env {
                    plan.env.insert(key.clone(), value.clone());
                }
                mod_notes.extend(mod_plan.notes);
                plan.warnings.extend(mod_plan.warnings);

                args.push("run".into());
                args.push(mod_plan.exe_path.to_string_lossy().to_string());
                args.extend([
                    "--console".into(),
                    plan.console.as_cli().into(),
                    "--execute".into(),
                ]);
                if is_larp {
                    // Compile the recorded pipelines before the title is
                    // mapped, so the menu hold finds them on disk.
                    args.push("--warm".into());
                    // Leave the OS and the desktop compositor headroom on
                    // the card (2 GiB by default, or the user's manual
                    // override), never below 2 GiB for the automatic value.
                    let budget = crate::env::effective_card_budget(game, settings, &hardware);
                    args.extend(["--card-budget".into(), budget.to_string()]);
                }
            }
        }

        let mut logs = VecDeque::new();
        if let Some(ref rt) = runtime_profile {
            logs.push_back(format!(
                "runtime profile: {} ({})",
                rt.name,
                victory.display()
            ));
        }
        for note in sync_companion_files(&victory) {
            logs.push_back(note);
        }
        for note in mod_notes {
            logs.push_back(note);
        }
        for warning in &plan.warnings {
            logs.push_back(format!("warning: {warning}"));
        }
        logs.push_back(format!("console profile: {}", plan.console.label()));
        if is_larp && kind == JobKind::Run && game.prepared_shaders_at.is_none() {
            logs.push_back(
                "first run: pipelines compile once now and are cached for later launches; the F9 \
                 overlay shows progress and the game may hold a little longer at the menu"
                    .into(),
            );
        }
        if diagnostics {
            logs.push_back(
                "diagnostics runtime: slower than the plain runtime, for measuring".into(),
            );
        }
        if let Some(note) = profile_note {
            logs.push_back(note);
        }

        let snapshot = JobSnapshot {
            id: Uuid::new_v4().to_string(),
            game_id: game.id.clone(),
            game_title: game.title.clone(),
            kind,
            status: JobStatus::Queued,
            phase: "Queued".into(),
            command: command_line(&victory, &args),
            created_at: now_ts(),
            started_at: None,
            ended_at: None,
            progress: JobProgress::default(),
            exit_code: None,
            error: None,
            log_tail: Vec::new(),
        };
        Ok(JobRecord {
            snapshot,
            batch_id,
            depends_on: None,
            binary: victory,
            args,
            env: plan.env,
            cwd: game.game_dir.clone(),
            logs,
            needs_fsr_download: kind == JobKind::Run && plan.needs_fsr_download,
            needs_dlss_download: kind == JobKind::Run && plan.needs_dlss_download,
            needs_dlssg_sm86_download: kind == JobKind::Run && plan.needs_dlssg_sm86_download,
            dlssg_sm86_ini: plan.dlssg_sm86_ini,
            play_pipelines: None,
        })
    }

    fn pump_queue(&self) {
        let mut to_start = Vec::new();
        {
            let mut state = lock(&self.inner.state);
            clear_finished_active(&mut state);
            if state.active_prepare.is_none() {
                if let Some(id) = state
                    .jobs
                    .values()
                    .filter(|record| {
                        record.snapshot.kind.is_prepare()
                            && record.snapshot.status == JobStatus::Queued
                            && !batch_blocked_by_earlier(&state, record)
                    })
                    .min_by_key(|record| (record.snapshot.created_at, record.snapshot.kind))
                    .map(|record| record.snapshot.id.clone())
                {
                    state.active_prepare = Some(id.clone());
                    to_start.push(id);
                }
            }
            if state.active_run.is_none() {
                if let Some(id) = state
                    .jobs
                    .values()
                    .filter(|record| {
                        record.snapshot.kind == JobKind::Run
                            && record.snapshot.status == JobStatus::Queued
                            && record.depends_on.as_ref().is_none_or(|id| {
                                state.jobs.get(id).is_some_and(|dependency| {
                                    dependency.snapshot.status == JobStatus::Completed
                                })
                            })
                    })
                    .min_by_key(|record| record.snapshot.created_at)
                    .map(|record| record.snapshot.id.clone())
                {
                    state.active_run = Some(id.clone());
                    to_start.push(id);
                }
            }
        }
        for id in to_start {
            self.start_job(&id);
        }
    }

    fn start_job(&self, job_id: &str) {
        let download_step = {
            let mut state = lock(&self.inner.state);
            let Some(record) = state.jobs.get_mut(job_id) else {
                return;
            };
            if record.snapshot.status != JobStatus::Queued {
                return;
            }
            if record.needs_dlssg_sm86_download {
                record.needs_dlssg_sm86_download = false;
                record.snapshot.status = JobStatus::Running;
                record.snapshot.phase = "Downloading DLSSG for SM86…".into();
                record.push_log(crate::dlssg_sm86_setup::notice_text().into());
                record.push_log(
                    "DLSS FG (RTX 20/30) enabled: downloading and verifying the official DLSSG for SM86 0.4.3-bugfix2 package..."
                        .into(),
                );
                let snap = record.public_snapshot();
                drop(state);
                self.emit_job(snap);
                Some("dlssg-sm86")
            } else if record.needs_dlss_download {
                record.needs_dlss_download = false;
                record.snapshot.status = JobStatus::Running;
                record.snapshot.phase = "Downloading NVIDIA DLSS / Streamline…".into();
                record.push_log(
                    "NVIDIA DLSS enabled: downloading and verifying official NVIDIA Streamline v2.14.16 (263 MiB)..."
                        .into(),
                );
                let snap = record.public_snapshot();
                drop(state);
                self.emit_job(snap);
                Some("dlss")
            } else if record.needs_fsr_download {
                record.needs_fsr_download = false;
                record.snapshot.status = JobStatus::Running;
                record.snapshot.phase = "Downloading AMD FidelityFX SDK 2.3.0…".into();
                record.push_log(
                    "AMD FSR 3.1 / Frame Generation enabled: downloading and verifying official AMD FidelityFX SDK v2.3.0 (121.5 MiB)..."
                        .into(),
                );
                let snap = record.public_snapshot();
                drop(state);
                self.emit_job(snap);
                Some("fsr")
            } else {
                None
            }
        };

        if let Some(kind) = download_step {
            let manager = self.clone();
            let id = job_id.to_string();
            let config_dir = self
                .inner
                .config
                .path()
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(default_config_dir);
            thread::spawn(move || {
                let result = match kind {
                    "dlss" => crate::streamline_setup::install(&config_dir),
                    "dlssg-sm86" => crate::dlssg_sm86_setup::install(&config_dir),
                    _ => crate::ffx_setup::install(&config_dir),
                };
                let mut cancelled = false;
                {
                    let mut state = lock(&manager.inner.state);
                    let cancel_req = state.cancel_requests.contains(&id);
                    if let Some(record) = state.jobs.get_mut(&id) {
                        if cancel_req || record.snapshot.status == JobStatus::Cancelled {
                            cancelled = true;
                        } else if kind == "dlss" {
                            match result {
                                Ok(dir) => {
                                    record.env.insert(
                                        "VICTORY_STREAMLINE_DIR".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                    record.env.insert(
                                        "LARP_DLSS_PATH".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                    record.push_log(format!(
                                        "NVIDIA DLSS / Streamline verified and ready at {}",
                                        dir.display()
                                    ));
                                    let _ = manager.inner.config.mutate(|cfg| {
                                        cfg.settings.dlss_dir = Some(dir.clone());
                                    });
                                }
                                Err(err) => {
                                    record.push_log(format!(
                                        "warning: NVIDIA DLSS download failed ({err}); launching without NVIDIA DLSS"
                                    ));
                                    record.env.remove("LARP_DLSS_PATH");
                                    if record.env.get("LARP_UPSCALER").map(String::as_str)
                                        == Some("dlss")
                                    {
                                        record.env.remove("LARP_UPSCALER");
                                    }
                                    if record.env.get("LARP_FRAME_GENERATOR").map(String::as_str)
                                        == Some("dlss")
                                    {
                                        record.env.remove("LARP_FRAME_GENERATION");
                                        record.env.remove("LARP_FRAME_GENERATOR");
                                    }
                                }
                            }
                            record.snapshot.status = JobStatus::Queued;
                            record.snapshot.phase = "Starting".into();
                        } else if kind == "dlssg-sm86" {
                            match result {
                                Ok(dir) => {
                                    record.env.insert(
                                        "LARP_DLSSG_SM86".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                    record.push_log(format!(
                                        "DLSSG for SM86 verified and ready at {}",
                                        dir.display()
                                    ));
                                }
                                Err(err) => {
                                    record.push_log(format!(
                                        "warning: DLSSG for SM86 download failed ({err}); falling back to AMD FSR Frame Generation"
                                    ));
                                    record.env.remove("LARP_DLSSG_SM86");
                                    record.dlssg_sm86_ini = None;
                                    record
                                        .env
                                        .insert("LARP_FRAME_GENERATION".into(), "2x".into());
                                    record
                                        .env
                                        .insert("LARP_FRAME_GENERATOR".into(), "fsr".into());
                                    if !record.env.contains_key("LARP_FSR_PATH") {
                                        let settings = manager.inner.config.get().settings;
                                        if let Some(dir) =
                                            crate::env::resolve_fsr_dir_in(&settings, &config_dir)
                                        {
                                            record.env.insert(
                                                "LARP_FSR_PATH".into(),
                                                dir.to_string_lossy().to_string(),
                                            );
                                        }
                                    }
                                }
                            }
                            record.snapshot.status = JobStatus::Queued;
                            record.snapshot.phase = "Starting".into();
                        } else {
                            match result {
                                Ok(dir) => {
                                    record.env.insert(
                                        "VICTORY_FSR_DIR".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                    record.env.insert(
                                        "LARP_FSR_PATH".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                    record.push_log(format!(
                                        "AMD FidelityFX SDK verified and ready at {}",
                                        dir.display()
                                    ));
                                    let _ = manager.inner.config.mutate(|cfg| {
                                        cfg.settings.fsr_dir = Some(dir.clone());
                                    });
                                }
                                Err(err) => {
                                    record.push_log(format!(
                                        "warning: AMD FidelityFX SDK download failed ({err}); launching without AMD FSR"
                                    ));
                                    if record.env.get("VICTORY_UPSCALER").map(String::as_str)
                                        == Some("fsr")
                                    {
                                        record.env.remove("VICTORY_UPSCALER");
                                    }
                                    if record.env.get("VICTORY_FRAMEGEN").map(String::as_str)
                                        == Some("fsr")
                                    {
                                        record.env.remove("VICTORY_FRAMEGEN");
                                    }
                                    record.env.remove("LARP_FSR_PATH");
                                    if record.env.get("LARP_UPSCALER").map(String::as_str)
                                        == Some("fsr")
                                    {
                                        record.env.remove("LARP_UPSCALER");
                                    }
                                    if record.env.get("LARP_FRAME_GENERATOR").map(String::as_str)
                                        == Some("fsr")
                                    {
                                        record.env.remove("LARP_FRAME_GENERATION");
                                        record.env.remove("LARP_FRAME_GENERATOR");
                                    }
                                }
                            }
                            record.snapshot.status = JobStatus::Queued;
                            record.snapshot.phase = "Starting".into();
                        }
                    } else {
                        cancelled = true;
                    }
                }
                if !cancelled {
                    manager.start_job(&id);
                }
            });
            return;
        }

        let save_backup_note = {
            let config = self.inner.config.get();
            let job_game = {
                let state = lock(&self.inner.state);
                state.jobs.get(job_id).and_then(|record| {
                    (record.snapshot.kind == JobKind::Run).then(|| record.snapshot.game_id.clone())
                })
            };
            job_game.and_then(|game_id| {
                let game = config.games.iter().find(|game| game.id == game_id)?.clone();
                if !game
                    .save_backup_enabled_override
                    .unwrap_or(config.settings.save_backup_enabled)
                {
                    return None;
                }
                let title_id = saves::title_id_for_exe(&game.exe_path)?;
                let (_, profile) =
                    crate::runtime::resolve_runtime_for_game(&config.settings, Some(&game))?;
                let root =
                    crate::env::effective_save_data_dir(&config.settings, profile.as_ref(), &game);
                let keep = game
                    .save_backup_keep_override
                    .unwrap_or(config.settings.save_backup_keep);
                Some(
                    match saves::automatic_backup(&root, title_id, Some(&game.exe_path), keep) {
                        Ok(Some(path)) => {
                            format!("automatic save backup written to {}", path.display())
                        }
                        Ok(None) => "no save data was present for an automatic backup".to_string(),
                        Err(err) => format!("warning: automatic save backup failed: {err}"),
                    },
                )
            })
        };

        let (binary, args, env, cwd, is_prepare) = {
            let mut state = lock(&self.inner.state);
            let Some(record) = state.jobs.get_mut(job_id) else {
                return;
            };
            if record.snapshot.status != JobStatus::Queued {
                return;
            }
            if let Some(note) = save_backup_note.clone() {
                record.push_log(note);
            }
            if let Some((dir, generated)) = record.dlssg_sm86_ini.clone() {
                if let Err(e) = crate::dlssg_sm86_setup::write_ini(&dir, generated) {
                    record.push_log(format!(
                        "warning: could not write the DLSSG SM86 settings ({e}); the runtime falls back if DLSS FG is refused"
                    ));
                }
            }
            (
                record.binary.clone(),
                record.args.clone(),
                record.env.clone(),
                record.cwd.clone(),
                record.snapshot.kind.is_prepare(),
            )
        };

        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, _) in std::env::vars().filter(|(key, _)| {
            key.to_ascii_uppercase().starts_with("VICTORY_")
                || key.to_ascii_uppercase().starts_with("VIKIT_")
                || key.to_ascii_uppercase().starts_with("LARP_")
                || key.eq_ignore_ascii_case("NO_COLOR")
        }) {
            command.env_remove(key);
        }
        for (key, value) in &env {
            command.env(key, value);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            let mut flags = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
            if is_prepare {
                flags |= BELOW_NORMAL_PRIORITY_CLASS;
            }
            command.creation_flags(flags);
        }

        let archive_guard = match mods::lock_archives_for_job(&cwd) {
            Ok(guard) => guard,
            Err(error) => {
                self.finish_spawn_failure(job_id, error);
                return;
            }
        };
        let child = match SharedChild::spawn(&mut command) {
            Ok(child) => Arc::new(child),
            Err(err) => {
                self.finish_spawn_failure(
                    job_id,
                    format!("could not start {}: {err}", binary.display()),
                );
                return;
            }
        };
        let job = match crate::job_object::JobHandle::new()
            .and_then(|job| job.assign(child.id()).map(|()| job))
        {
            Ok(job) => job,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                self.finish_spawn_failure(job_id, err);
                return;
            }
        };
        let stdin = child.take_stdin().map(|stdin| Arc::new(Mutex::new(stdin)));
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let started_snapshot = {
            let mut state = lock(&self.inner.state);
            let snapshot = if let Some(record) = state.jobs.get_mut(job_id) {
                record.snapshot.status = JobStatus::Running;
                record.snapshot.started_at = Some(now_ts());
                record.snapshot.ended_at = None;
                record.snapshot.phase = match record.snapshot.kind {
                    JobKind::Shaders => "Translating shaders…".into(),
                    JobKind::WarmUsed | JobKind::WarmFull => {
                        "Pre-compiling essential pipelines…".into()
                    }
                    JobKind::PreparePlayable | JobKind::PrepareFull => {
                        "Scanning game files…".into()
                    }
                    JobKind::Run => "Running".into(),
                };
                record.push_log(format!("started: {}", record.snapshot.command));
                Some(record.public_snapshot())
            } else {
                None
            };
            state.children.insert(job_id.to_string(), child.clone());
            if let Some(stdin) = stdin {
                state.stdins.insert(job_id.to_string(), stdin);
            }
            state.job_objects.insert(job_id.to_string(), job);
            snapshot
        };
        if let Some(snapshot) = started_snapshot {
            self.emit_job(snapshot);
        }

        if let Some(stdout) = stdout {
            spawn_reader(self.clone(), job_id.to_string(), "stdout", stdout);
        }
        if let Some(stderr) = stderr {
            spawn_reader(self.clone(), job_id.to_string(), "stderr", stderr);
        }
        let manager = self.clone();
        let id = job_id.to_string();
        thread::spawn(move || {
            let status = child.wait();
            drop(archive_guard);
            manager.finish_job(&id, status.map_err(|e| e.to_string()));
        });
    }

    fn finish_spawn_failure(&self, job_id: &str, error: String) {
        let mut batch_to_cancel = None;
        let mut extra_emits = Vec::new();
        {
            let mut state = lock(&self.inner.state);
            if let Some(record) = state.jobs.get_mut(job_id) {
                record.snapshot.status = JobStatus::Failed;
                record.snapshot.error = Some(error.clone());
                record.snapshot.ended_at = Some(now_ts());
                record.snapshot.phase = "Failed to start".into();
                record.push_log(error.clone());
                batch_to_cancel = record.batch_id.clone();
                self.emit_job(record.public_snapshot());
            }
            clear_slot(&mut state, job_id);
            if let Some(batch) = batch_to_cancel {
                extra_emits = cancel_queued_batch(
                    &mut state,
                    &batch,
                    "Cancelled because an earlier preparation step failed",
                );
            }
        }
        for snap in extra_emits {
            self.emit_job(snap);
        }
        self.pump_queue();
    }

    fn finish_job(&self, job_id: &str, status: Result<std::process::ExitStatus, String>) {
        let ended = now_ts();
        let mut config_changed = false;
        let mut batch_to_cancel = None;
        let mut cancel_reason = "Cancelled because an earlier preparation step failed";
        let mut extra_emits = Vec::new();
        let emit_snapshot;
        {
            let mut state = lock(&self.inner.state);
            state.children.remove(job_id);
            state.stdins.remove(job_id);
            state.job_objects.remove(job_id);
            let cancel_requested = state.cancel_requests.remove(job_id);
            let pause_requested = state.pause_requests.remove(job_id);
            let Some(record) = state.jobs.get_mut(job_id) else {
                return;
            };
            let exit_code = status.as_ref().ok().and_then(|s| s.code());
            let success = status.as_ref().ok().is_some_and(|s| s.success());
            record.snapshot.exit_code = exit_code;
            record.snapshot.ended_at = Some(ended);
            if pause_requested {
                record.snapshot.status = JobStatus::Paused;
                record.snapshot.phase = "Paused; resume continues the cache-safe job".into();
                record.push_log("paused; cache entries completed so far are kept".into());
            } else if cancel_requested {
                record.snapshot.status = JobStatus::Cancelled;
                record.snapshot.phase = if record.snapshot.kind == JobKind::Run {
                    "Stopped".into()
                } else {
                    "Cancelled".into()
                };
                record.push_log("cancelled by user".into());
                batch_to_cancel = record.batch_id.clone();
                cancel_reason = "Cancelled by user";
            } else if success {
                record.snapshot.status = JobStatus::Completed;
                record.snapshot.phase = "Completed".into();
                record.push_log("completed successfully".into());
            } else {
                record.snapshot.status = JobStatus::Failed;
                record.snapshot.phase = "Failed".into();
                let error = match status {
                    Ok(exit) => format!(
                        "{} exited with {exit}",
                        record
                            .binary
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "the runtime".into())
                    ),
                    Err(err) => format!("could not wait for the runtime: {err}"),
                };
                record.snapshot.error = Some(error.clone());
                record.push_log(error);
                batch_to_cancel = record.batch_id.clone();
            }

            let kind = record.snapshot.kind;
            let game_id = record.snapshot.game_id.clone();
            let started_at = record.snapshot.started_at;
            let terminal_success = record.snapshot.status == JobStatus::Completed;
            let runtime = crate::runtime::runtime_id(&record.binary);
            let play_pipelines = record.play_pipelines.take();
            if kind == JobKind::Run {
                if let Some(started) = started_at {
                    let elapsed = ended.saturating_sub(started);
                    if self
                        .inner
                        .config
                        .update_game_fields(&game_id, |game| {
                            game.playtime_seconds = game.playtime_seconds.saturating_add(elapsed);
                            game.last_played_at = Some(ended);
                            if let Some(report) = play_pipelines {
                                game.last_session_pipelines = Some(SessionPipelines {
                                    at: ended,
                                    ..report
                                });
                            }
                        })
                        .is_ok()
                    {
                        config_changed = true;
                    }
                }
            } else if terminal_success {
                let updated = self
                    .inner
                    .config
                    .update_game_fields(&game_id, |game| match kind {
                        JobKind::Shaders => game.record_prepared_shaders(runtime.clone(), ended),
                        JobKind::WarmUsed => {
                            game.record_prepared_warm(runtime.clone(), false, ended)
                        }
                        JobKind::WarmFull => {
                            game.last_session_pipelines = None;
                            game.record_prepared_warm(runtime.clone(), true, ended)
                        }
                        JobKind::PreparePlayable => {
                            game.record_prepared_shaders(runtime.clone(), ended);
                            game.record_prepared_warm(runtime.clone(), false, ended)
                        }
                        JobKind::PrepareFull => {
                            // What the last session compiled in play is made.
                            game.last_session_pipelines = None;
                            game.record_prepared_shaders(runtime.clone(), ended);
                            game.record_prepared_warm(runtime.clone(), true, ended)
                        }
                        JobKind::Run => {}
                    });
                config_changed = updated.is_ok();
            }

            emit_snapshot = record.public_snapshot();
            clear_slot(&mut state, job_id);
            if let Some(batch) = batch_to_cancel {
                extra_emits = cancel_queued_batch(&mut state, &batch, cancel_reason);
            }
            trim_terminal_jobs(&mut state);
        }
        self.emit_job(emit_snapshot);
        for snap in extra_emits {
            self.emit_job(snap);
        }
        if config_changed {
            let _ = self.inner.app.emit("config-changed", ());
        }
        self.pump_queue();
    }

    fn record_line(&self, job_id: &str, stream: &str, raw: &str) {
        let line = strip_ansi(raw).trim_end_matches(['\r', '\n']).to_string();
        if line.trim().is_empty() {
            return;
        }
        let mut progress_update = None;
        let mut log_line = true;
        {
            let mut state = lock(&self.inner.state);
            let Some(record) = state.jobs.get_mut(job_id) else {
                return;
            };
            let elapsed = record
                .snapshot
                .started_at
                .map(|started| now_ts().saturating_sub(started).max(1))
                .unwrap_or(1);
            if let Some((changed, is_progress)) = apply_prepare_event(&line, &mut record.snapshot) {
                log_line = !is_progress;
                if changed {
                    progress_update = Some(record.public_snapshot());
                }
            } else if let Some(progress) = parse_progress(
                record.snapshot.kind,
                &line,
                &record.snapshot.progress,
                elapsed,
            ) {
                if progress != record.snapshot.progress {
                    record.snapshot.progress = progress;
                    progress_update = Some(record.public_snapshot());
                }
            }
            if record.snapshot.kind == JobKind::Run {
                if let Some(report) = parse_play_pipelines(&line) {
                    record.play_pipelines = Some(report);
                }
            }
            if log_line {
                record.push_log(line.clone());
            }
        }
        if log_line {
            let _ = self.inner.app.emit(
                "job-log",
                JobLogEvent {
                    job_id: job_id.to_string(),
                    line,
                    stream: stream.to_string(),
                    at: now_ts(),
                },
            );
        }
        if let Some(snapshot) = progress_update {
            self.emit_job(snapshot);
        }
    }

    fn emit_job(&self, mut snapshot: JobSnapshot) {
        snapshot.log_tail.clear();
        let _ = self.inner.app.emit("job-update", snapshot);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn clear_finished_active(state: &mut ManagerState) {
    for slot in [&mut state.active_prepare, &mut state.active_run] {
        let clear = slot.as_ref().is_some_and(|id| {
            state.jobs.get(id).is_none_or(|record| {
                !matches!(
                    record.snapshot.status,
                    JobStatus::Running | JobStatus::Cancelling | JobStatus::Queued
                )
            })
        });
        if clear {
            *slot = None;
        }
    }
}

fn clear_slot(state: &mut ManagerState, job_id: &str) {
    if state.active_prepare.as_deref() == Some(job_id) {
        state.active_prepare = None;
    }
    if state.active_run.as_deref() == Some(job_id) {
        state.active_run = None;
    }
}

fn batch_blocked_by_earlier(state: &ManagerState, candidate: &JobRecord) -> bool {
    let Some(batch_id) = candidate.batch_id.as_deref() else {
        return false;
    };
    state.jobs.values().any(|other| {
        other.snapshot.id != candidate.snapshot.id
            && other.batch_id.as_deref() == Some(batch_id)
            && other.snapshot.kind < candidate.snapshot.kind
            && matches!(
                other.snapshot.status,
                JobStatus::Queued | JobStatus::Running | JobStatus::Cancelling | JobStatus::Paused
            )
    })
}

fn cancel_queued_batch(state: &mut ManagerState, batch_id: &str, reason: &str) -> Vec<JobSnapshot> {
    let mut cancelled = Vec::new();
    for record in state.jobs.values_mut() {
        if record.batch_id.as_deref() == Some(batch_id)
            && matches!(
                record.snapshot.status,
                JobStatus::Queued | JobStatus::Paused
            )
        {
            record.snapshot.status = JobStatus::Cancelled;
            record.snapshot.ended_at = Some(now_ts());
            record.snapshot.phase = reason.into();
            record.push_log(reason.to_ascii_lowercase());
            cancelled.push(record.public_snapshot());
        }
    }
    cancelled
}

fn trim_terminal_jobs(state: &mut ManagerState) {
    let mut terminal: Vec<(u64, String)> = state
        .jobs
        .values()
        .filter(|record| {
            !record.snapshot.status.active() && record.snapshot.status != JobStatus::Paused
        })
        .map(|record| (record.snapshot.created_at, record.snapshot.id.clone()))
        .collect();
    if terminal.len() <= RETAINED_TERMINAL_JOBS {
        return;
    }
    terminal.sort();
    let remove_count = terminal.len() - RETAINED_TERMINAL_JOBS;
    for (_, id) in terminal.into_iter().take(remove_count) {
        state.jobs.remove(&id);
    }
}

fn spawn_reader(
    manager: ProcessManager,
    job_id: String,
    stream: &'static str,
    reader: impl Read + Send + 'static,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&bytes);
                    manager.record_line(&job_id, stream, &text);
                }
                Err(_) => break,
            }
        }
    });
}

fn send_stdin(stdin: &Arc<Mutex<ChildStdin>>, command: &str) -> bool {
    let mut stdin = stdin.lock().unwrap_or_else(|e| e.into_inner());
    use std::io::Write;
    stdin
        .write_all(command.as_bytes())
        .and_then(|()| stdin.flush())
        .is_ok()
}

fn request_child_stop(child: Arc<SharedChild>) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        let pid = child.id();
        unsafe {
            let _ = GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
        }
    }
    thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(1600));
        let _ = child.kill();
    });
}

/// The warm's progress lines, as `larp warm` and `larp run --warm` print
/// them: "warm progress: N/M (...)", "warm: N of M ..." and (from `larp
/// run --warm`) "warm    N of M pipeline creations made (...)". Whether one
/// was read.
fn parse_warm_counts(trimmed: &str, progress: &mut JobProgress) -> bool {
    if let Some(rest) = trimmed.strip_prefix("warm progress:") {
        let counts = rest.split_whitespace().next().unwrap_or("");
        if let Some((current, total)) = counts.split_once('/') {
            if let (Ok(current), Ok(total)) = (current.parse::<u64>(), total.parse::<u64>()) {
                progress.current = current;
                progress.total = Some(total);
                return true;
            }
        }
        return false;
    }
    let rest = if let Some(rest) = trimmed.strip_prefix("warm:") {
        rest.trim()
    } else if let Some(rest) = trimmed.strip_prefix("warm") {
        let rest = rest.trim_start();
        // Only the count line ("warm    2000 of ..."), not "warm over ...".
        if !rest.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        rest
    } else {
        return false;
    };
    if let Some((current, after)) = rest.split_once(" of ") {
        let total = after.split_whitespace().next().unwrap_or("");
        if let (Ok(current), Ok(total)) = (current.trim().parse::<u64>(), total.parse::<u64>()) {
            progress.current = current;
            progress.total = Some(total);
            return true;
        }
    }
    false
}

/// The versioned, line-flushed events `larp prepare` writes: exact phase,
/// done/total, compiled/cached/aliased/failed, speed and ETA.
fn apply_prepare_event(line: &str, snapshot: &mut JobSnapshot) -> Option<(bool, bool)> {
    let (progress, phase, is_progress) = parse_prepare_event(line, &snapshot.progress)?;
    let changed = progress != snapshot.progress
        || phase.as_ref().is_some_and(|phase| phase != &snapshot.phase);
    snapshot.progress = progress;
    if let Some(phase) = phase {
        snapshot.phase = phase;
    }
    Some((changed, is_progress))
}

fn parse_prepare_event(
    line: &str,
    previous: &JobProgress,
) -> Option<(JobProgress, Option<String>, bool)> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let event = value.get("event").and_then(serde_json::Value::as_str)?;
    if event != "prepare" && event != "prepare_result" {
        return None;
    }
    let mut progress = previous.clone();
    let phase = value.get("phase").and_then(serde_json::Value::as_str);
    let done = value
        .get("done")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.get("compiled").and_then(serde_json::Value::as_u64))
        .unwrap_or(progress.current);
    progress.current = done;
    if let Some(total) = value.get("total").and_then(serde_json::Value::as_u64) {
        progress.total = Some(total);
    }
    if let Some(total) = value
        .get("planned_title_pipelines")
        .and_then(serde_json::Value::as_u64)
    {
        progress.total = Some(total);
    }
    for (key, field) in [
        ("compiled", &mut progress.compiled),
        ("cached", &mut progress.cached),
        ("aliased", &mut progress.aliased),
        ("failed", &mut progress.failed),
    ] {
        if let Some(n) = value.get(key).and_then(serde_json::Value::as_u64) {
            *field = n;
        }
    }
    if event == "prepare" {
        progress.speed_per_second = None;
        progress.eta_seconds = None;
    }
    if let Some(speed) = value
        .get("speed_per_sec")
        .and_then(serde_json::Value::as_f64)
    {
        progress.speed_per_second = Some(speed as f32);
    }
    if let Some(eta) = value.get("eta_secs").and_then(serde_json::Value::as_u64) {
        progress.eta_seconds = Some(eta);
    }
    if let Some(total) = progress.total.filter(|n| *n > 0) {
        progress.percent = Some((progress.current as f32 / total as f32).clamp(0.0, 1.0) * 100.0);
    } else {
        progress.percent = None;
    }
    let friendly = match phase {
        Some("scan") => Some("Scanning game files…".to_string()),
        Some("translate") => Some("Translating shaders…".to_string()),
        Some("samplers") => Some("Preparing samplers…".to_string()),
        Some("compile") => Some("Compiling native pipelines…".to_string()),
        Some("commit") => Some("Committing cache…".to_string()),
        _ if event == "prepare_result" => {
            if value.get("complete").and_then(serde_json::Value::as_bool) == Some(true) {
                Some("Ready".to_string())
            } else if value.get("paused").and_then(serde_json::Value::as_bool) == Some(true) {
                Some("Paused".to_string())
            } else if value.get("cancelled").and_then(serde_json::Value::as_bool) == Some(true) {
                Some("Cancelled".to_string())
            } else {
                Some("Preparation incomplete".to_string())
            }
        }
        _ => None,
    };
    Some((progress, friendly, event == "prepare"))
}

fn parse_progress(
    kind: JobKind,
    line: &str,
    previous: &JobProgress,
    elapsed: u64,
) -> Option<JobProgress> {
    let trimmed = line.trim();
    let mut progress = previous.clone();
    let mut changed = false;
    if matches!(kind, JobKind::WarmUsed | JobKind::WarmFull) {
        // `larp warm`: "warm progress: 512/60619 (0 without a stored shader)",
        // and the final "warm: 60000 of 60619 made in 82.4 s (...)".
        changed |= parse_warm_counts(trimmed, &mut progress);
        if trimmed.contains(" unique to make") {
            let before = trimmed.split(" unique to make").next()?;
            let segment = before.rsplit(';').next().unwrap_or(before).trim();
            if let Some(n) = parse_leading_number(segment) {
                progress.total = Some(n);
                changed = true;
            }
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(current), Some("of"), Some(total)) = (parts.next(), parts.next(), parts.next())
        {
            if let (Ok(current), Ok(total)) = (
                current.parse::<u64>(),
                total.trim_end_matches(',').parse::<u64>(),
            ) {
                progress.current = current;
                progress.total = Some(total);
                changed = true;
            }
        }
        // `--save-library` pass: "library progress: 500/3041 (41 s, loaded=20 made=480)".
        if let Some(rest) = trimmed.strip_prefix("library progress:") {
            let counts = rest.split_whitespace().next().unwrap_or("");
            if let Some((current, total)) = counts.split_once('/') {
                if let (Ok(current), Ok(total)) = (current.parse::<u64>(), total.parse::<u64>()) {
                    progress.current = current;
                    progress.total = Some(total);
                    changed = true;
                }
            }
        }
        // "library saved in 331.0 s: 3041 ok (0 missing), library loaded=0 made=3041".
        if let Some(rest) = trimmed.strip_prefix("library saved in ") {
            let counts = rest.split_once(": ").map_or("", |(_, after)| after);
            let ok = parse_leading_number(counts);
            let missing = counts
                .split_once('(')
                .and_then(|(_, after)| parse_leading_number(after));
            if let Some(ok) = ok {
                let done = ok + missing.unwrap_or(0);
                progress.current = done;
                progress.total = Some(progress.total.map_or(done, |total| total.max(done)));
                changed = true;
            }
        }
    } else if kind == JobKind::Run {
        // `larp run --warm`: the same progress lines before the title is
        // mapped ("warm progress: ...", then "warm ... of ... made"), so
        // Play shows the compile too.
        changed |= parse_warm_counts(trimmed, &mut progress);
    } else if kind == JobKind::Shaders
        && (trimmed.ends_with("shaders in the cache") || trimmed.contains(" shaders in the cache,"))
    {
        if let Some(n) = parse_leading_number(trimmed) {
            progress.current = n;
            changed = true;
        }
    } else if kind == JobKind::Shaders {
        // `larp translate`: "programs     N translated of M (...)".
        if let Some(rest) = trimmed.strip_prefix("programs") {
            let rest = rest.trim();
            if let Some((current, after)) = rest.split_once(" translated of ") {
                let total = after.split_whitespace().next().unwrap_or("");
                if let (Ok(current), Ok(total)) = (current.parse::<u64>(), total.parse::<u64>()) {
                    progress.current = current;
                    progress.total = Some(total);
                    changed = true;
                }
            }
        }
    }
    if !changed {
        return None;
    }
    if let Some(total) = progress.total.filter(|total| *total > 0) {
        progress.percent = Some((progress.current as f32 / total as f32).clamp(0.0, 1.0) * 100.0);
    }
    let elapsed = elapsed.max(1) as f32;
    if progress.current > 0 {
        let speed = progress.current as f32 / elapsed;
        progress.speed_per_second = Some(speed);
        if let Some(total) = progress.total {
            if speed > 0.0 && total > progress.current {
                progress.eta_seconds =
                    Some(((total - progress.current) as f32 / speed).ceil() as u64);
            } else {
                progress.eta_seconds = Some(0);
            }
        }
    }
    Some(progress)
}

/// The tier Play's automatic setup (and the first-run Prepare button) runs:
/// with "Prepare all shaders before playing" on, the full tier until the
/// runtime that will run has done it, else the essential shaders only.
fn setup_kind(settings: &GlobalSettings, game: &GameEntry, runtime: Option<&str>) -> JobKind {
    let full_done = runtime.is_some_and(|runtime| game.full_warm_done(runtime));
    if settings.prepare_all_before_play && !full_done {
        JobKind::PrepareFull
    } else {
        JobKind::PreparePlayable
    }
}

/// The runtime's end-of-run line `pipelines      in play: N made at first
/// draw (C compiled, B from saved blobs), waited W ms, D draws dropped`
/// (`at` left 0). Other lines of the same label ("not tracked") give none.
fn parse_play_pipelines(line: &str) -> Option<SessionPipelines> {
    let rest = line.trim().strip_prefix("pipelines")?.trim_start();
    let rest = rest.strip_prefix("in play:")?;
    let numbers: Vec<u64> = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let [made, compiled, from_blobs, wait_ms, dropped] = numbers.try_into().ok()?;
    Some(SessionPipelines {
        made,
        compiled,
        from_blobs,
        wait_ms,
        dropped,
        at: 0,
    })
}

fn parse_leading_number(text: &str) -> Option<u64> {
    let digits: String = text
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_phase_only_updates_and_progress_lines_stay_out_of_logs() {
        let mut snapshot = JobSnapshot {
            id: String::new(),
            game_id: String::new(),
            game_title: String::new(),
            kind: JobKind::PreparePlayable,
            status: JobStatus::Running,
            phase: "Scanning game files…".into(),
            command: String::new(),
            created_at: 0,
            started_at: None,
            ended_at: None,
            progress: JobProgress {
                total: Some(0),
                ..JobProgress::default()
            },
            exit_code: None,
            error: None,
            log_tail: Vec::new(),
        };
        let line = r#"{"event":"prepare","phase":"translate","done":0,"total":0}"#;
        assert_eq!(apply_prepare_event(line, &mut snapshot), Some((true, true)));
        assert_eq!(snapshot.phase, "Translating shaders…");
        assert_eq!(
            apply_prepare_event(line, &mut snapshot),
            Some((false, true))
        );
        let sampler = r#"{"event":"prepare","phase":"samplers","done":0,"total":0}"#;
        assert_eq!(
            apply_prepare_event(sampler, &mut snapshot),
            Some((true, true))
        );
        assert_eq!(snapshot.phase, "Preparing samplers…");
        let result = r#"{"event":"prepare_result","complete":true}"#;
        assert_eq!(
            apply_prepare_event(result, &mut snapshot),
            Some((true, false))
        );
        assert_eq!(snapshot.phase, "Ready");
    }

    #[test]
    fn parses_the_in_play_pipelines_line() {
        let line = "pipelines      in play: 120 made at first draw (45 compiled, 70 from saved blobs), waited 9876 ms, 3 draws dropped";
        assert_eq!(
            parse_play_pipelines(line),
            Some(SessionPipelines {
                made: 120,
                compiled: 45,
                from_blobs: 70,
                wait_ms: 9876,
                dropped: 3,
                at: 0
            })
        );
        assert!(parse_play_pipelines(&format!("  {line}\r")).is_some());
        assert_eq!(
            parse_play_pipelines("pipelines      in play: not tracked (LARP_WARM is not used)"),
            None
        );
        assert_eq!(parse_play_pipelines("pipelines      in play: 1 made"), None);
        assert_eq!(
            parse_play_pipelines("warm           skipped: a complete"),
            None
        );
        assert_eq!(parse_play_pipelines(""), None);
    }

    #[test]
    fn play_setup_runs_the_full_tier_until_it_is_done() {
        let mut settings = GlobalSettings::default();
        assert!(settings.prepare_all_before_play);
        let mut game = GameEntry::new("Example".into(), PathBuf::from("g/title.exe"), 1);
        assert_eq!(
            setup_kind(&settings, &game, Some("rt1")),
            JobKind::PrepareFull
        );
        assert_eq!(setup_kind(&settings, &game, None), JobKind::PrepareFull);
        // Essential shaders done: the full tier is still wanted.
        game.record_prepared_warm(Some("rt1".into()), false, 5);
        assert_eq!(
            setup_kind(&settings, &game, Some("rt1")),
            JobKind::PrepareFull
        );
        // Done for this runtime build, not for an updated one.
        game.record_prepared_warm(Some("rt1".into()), true, 6);
        assert_eq!(
            setup_kind(&settings, &game, Some("rt1")),
            JobKind::PreparePlayable
        );
        assert_eq!(
            setup_kind(&settings, &game, Some("rt2")),
            JobKind::PrepareFull
        );
        // Off: today's behaviour.
        settings.prepare_all_before_play = false;
        assert_eq!(
            setup_kind(&settings, &game, Some("rt2")),
            JobKind::PreparePlayable
        );
    }

    #[test]
    fn parses_warm_total_from_summary() {
        let progress = parse_progress(
            JobKind::WarmUsed,
            "2000 pipelines known, 20 made before (abc, host def), 0 bad, 0 skipped (compute-pieces: 0, untranslated: 0), 0 deduped; 1980 unique to make, 8 processes (batch 256)",
            &JobProgress::default(),
            1,
        )
        .unwrap();
        assert_eq!(progress.total, Some(1980));
    }

    #[test]
    fn parses_warm_count_line() {
        let progress = parse_progress(
            JobKind::WarmUsed,
            "1000 of 1980, 42 s",
            &JobProgress::default(),
            42,
        )
        .unwrap();
        assert_eq!(progress.current, 1000);
        assert_eq!(progress.total, Some(1980));
        assert!(progress.percent.unwrap() > 50.0);
        assert!(progress.eta_seconds.unwrap() > 0);
    }

    #[test]
    fn parses_library_progress_line() {
        let progress = parse_progress(
            JobKind::WarmUsed,
            "library progress: 500/3041 (41 s, loaded=20 made=480)",
            &JobProgress::default(),
            41,
        )
        .unwrap();
        assert_eq!(progress.current, 500);
        assert_eq!(progress.total, Some(3041));
        assert!(progress.eta_seconds.unwrap() > 0);
    }

    #[test]
    fn parses_library_saved_line() {
        let previous = JobProgress {
            current: 3000,
            total: Some(3041),
            ..JobProgress::default()
        };
        let progress = parse_progress(
            JobKind::WarmFull,
            "library saved in 331.0 s: 3040 ok (1 missing), library loaded=0 made=3041",
            &previous,
            331,
        )
        .unwrap();
        assert_eq!(progress.current, 3041);
        assert_eq!(progress.total, Some(3041));
        assert_eq!(progress.eta_seconds, Some(0));
    }

    #[test]
    fn parses_shader_count_line() {
        let progress = parse_progress(
            JobKind::Shaders,
            "1000 shaders in the cache, 20 s",
            &JobProgress::default(),
            20,
        )
        .unwrap();
        assert_eq!(progress.current, 1000);
        assert_eq!(progress.total, None);
    }

    #[test]
    fn parses_warm_live_progress_lines() {
        let progress = parse_progress(
            JobKind::WarmFull,
            "warm progress: 512/60619 (3 without a stored shader; 512 queued)",
            &JobProgress::default(),
            10,
        )
        .unwrap();
        assert_eq!(progress.current, 512);
        assert_eq!(progress.total, Some(60619));
        assert!(progress.eta_seconds.unwrap() > 0);

        let progress = parse_progress(
            JobKind::WarmUsed,
            "warm: 60000 of 60619 made in 82.4 s (3 without a stored shader)",
            &JobProgress::default(),
            82,
        )
        .unwrap();
        assert_eq!(progress.current, 60000);
        assert_eq!(progress.total, Some(60619));
    }

    #[test]
    fn parses_run_warm_progress_lines() {
        let progress = parse_progress(
            JobKind::Run,
            "warm progress: 1200/60619 (0 without a stored shader)",
            &JobProgress::default(),
            12,
        )
        .unwrap();
        assert_eq!(progress.current, 1200);
        assert_eq!(progress.total, Some(60619));
        assert!(progress.percent.unwrap() > 0.0);

        let progress = parse_progress(
            JobKind::Run,
            "warm           60619 of 60619 pipeline creations made (0 without a stored shader)",
            &JobProgress::default(),
            90,
        )
        .unwrap();
        assert_eq!(progress.current, 60619);
        assert_eq!(progress.total, Some(60619));
        assert_eq!(progress.percent, Some(100.0));
    }

    #[test]
    fn ignores_non_warm_run_lines() {
        assert!(parse_progress(
            JobKind::Run,
            "mapped at      0x7ff6a0000000 (preferred 0x140000000)",
            &JobProgress::default(),
            1,
        )
        .is_none());
        assert!(parse_progress(
            JobKind::Run,
            "title exited with 0",
            &JobProgress::default(),
            1,
        )
        .is_none());
    }

    #[test]
    fn ignores_warm_done_line() {
        // The command's last line is a creation count, not a make count; it
        // must not overwrite the warm's own final "N of M made".
        assert!(parse_progress(
            JobKind::WarmUsed,
            "warm: done, 83487 of 83487 creations queued (0 without a stored shader)",
            &JobProgress::default(),
            1,
        )
        .is_none());
    }
}
