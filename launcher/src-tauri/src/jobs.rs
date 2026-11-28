use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use serde::{Deserialize, Serialize};
use shared_child::SharedChild;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::config::{
    default_logs_dir, effective_cache_dir, ConfigStore, GameEntry, GlobalSettings,
};
use crate::env::{apply_diagnostics, build_environment, known_shader_book};
use crate::hardware;
use crate::runtime::{resolve_victory_diag_path, resolve_victory_path, sync_companion_files};
use crate::util::{command_line, now_ts, strip_ansi};

const LOG_CAP: usize = 500;
const RETAINED_TERMINAL_JOBS: usize = 80;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobKind {
    Shaders,
    WarmUsed,
    WarmFull,
    Run,
}

impl JobKind {
    pub fn is_prepare(self) -> bool {
        !matches!(self, Self::Run)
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
    binary: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    logs: VecDeque<String>,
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
        let warm_kind = if full {
            JobKind::WarmFull
        } else {
            JobKind::WarmUsed
        };
        let shaders = self.make_job_record(
            &config.settings,
            &game,
            JobKind::Shaders,
            Some(batch_id.clone()),
        )?;
        let warm = self.make_job_record(&config.settings, &game, warm_kind, Some(batch_id))?;
        let snapshots = vec![shaders.with_logs(), warm.with_logs()];
        {
            let mut state = lock(&self.inner.state);
            state.jobs.insert(shaders.snapshot.id.clone(), shaders);
            state.jobs.insert(warm.snapshot.id.clone(), warm);
        }
        for snapshot in &snapshots {
            self.emit_job(snapshot.clone());
        }
        self.pump_queue();
        Ok(snapshots)
    }

    pub fn enqueue_play(&self, game_id: &str) -> Result<JobSnapshot, String> {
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
        let record = self.make_job_record(&config.settings, &game, JobKind::Run, None)?;
        let snapshot = record.with_logs();
        {
            let mut state = lock(&self.inner.state);
            state.jobs.insert(record.snapshot.id.clone(), record);
        }
        self.emit_job(snapshot.clone());
        self.pump_queue();
        Ok(snapshot)
    }

    pub fn pause_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let child = {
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
                    let record = state
                        .jobs
                        .get_mut(job_id)
                        .ok_or_else(|| "job not found".to_string())?;
                    record.snapshot.status = JobStatus::Cancelling;
                    record.snapshot.phase = "Pausing safely; completed cache work is kept".into();
                    let snapshot = record.public_snapshot();
                    drop(state);
                    self.emit_job(snapshot);
                    child
                }
                JobStatus::Paused => return Ok(state.jobs[job_id].public_snapshot()),
                _ => return Err("only queued or running jobs can be paused".into()),
            }
        };
        if let Some(child) = child {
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
        let child = {
            let mut state = lock(&self.inner.state);
            let status = state
                .jobs
                .get(job_id)
                .ok_or_else(|| "job not found".to_string())?
                .snapshot
                .status;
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
                    drop(state);
                    self.emit_job(snapshot.clone());
                    self.pump_queue();
                    return Ok(snapshot);
                }
                JobStatus::Running => {
                    state.cancel_requests.insert(job_id.to_string());
                    let child = state.children.get(job_id).cloned();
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
                    child
                }
                _ => return Err("job is already finished".into()),
            }
        };
        if let Some(child) = child {
            request_child_stop(child);
        }
        self.snapshot(job_id).ok_or_else(|| "job not found".into())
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
    ) -> Result<JobRecord, String> {
        let diagnostics = settings.diagnostics.enabled && kind == JobKind::Run;
        let victory = if diagnostics {
            resolve_victory_diag_path().ok_or_else(|| {
                "the diagnostics runtime was not found; this launcher has none built in (place victory-diag.exe beside it) or turn Diagnostics off".to_string()
            })?
        } else {
            resolve_victory_path(settings).ok_or_else(|| {
                "victory.exe was not found; set its path in Settings or place it beside the launcher".to_string()
            })?
        };
        let cache_dir = effective_cache_dir(settings);
        let hardware = hardware::detect_hardware();
        let mut plan = build_environment(settings, game, &hardware, &cache_dir);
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
        let jobs = settings.prepare_jobs.filter(|n| *n > 0);
        let mut args = Vec::new();
        match kind {
            JobKind::Shaders => {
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
            JobKind::WarmUsed => {
                args.push("warm".into());
                if let Some(n) = jobs {
                    args.extend(["--jobs".into(), n.to_string()]);
                }
                args.extend(["--used".into(), "--save-library".into()]);
            }
            JobKind::WarmFull => {
                args.push("warm".into());
                if let Some(n) = jobs {
                    args.extend(["--jobs".into(), n.to_string()]);
                }
            }
            JobKind::Run => {
                args.push("run".into());
                args.push(game.exe_path.to_string_lossy().to_string());
                args.extend([
                    "--console".into(),
                    plan.console.as_cli().into(),
                    "--execute".into(),
                ]);
            }
        }

        let mut logs = VecDeque::new();
        for note in sync_companion_files(&victory) {
            logs.push_back(note);
        }
        for warning in &plan.warnings {
            logs.push_back(format!("warning: {warning}"));
        }
        logs.push_back(format!("console profile: {}", plan.console.label()));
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
            binary: victory,
            args,
            env: plan.env,
            cwd: game.game_dir.clone(),
            logs,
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
                    })
                    .min_by_key(|record| record.snapshot.created_at)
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
        let (binary, args, env, cwd) = {
            let state = lock(&self.inner.state);
            let Some(record) = state.jobs.get(job_id) else {
                return;
            };
            if record.snapshot.status != JobStatus::Queued {
                return;
            }
            (
                record.binary.clone(),
                record.args.clone(),
                record.env.clone(),
                record.cwd.clone(),
            )
        };

        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, _) in std::env::vars().filter(|(key, _)| {
            key.starts_with("VICTORY_")
                || key.starts_with("VIKIT_")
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
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }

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
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let started_snapshot = {
            let mut state = lock(&self.inner.state);
            let snapshot = if let Some(record) = state.jobs.get_mut(job_id) {
                record.snapshot.status = JobStatus::Running;
                record.snapshot.started_at = Some(now_ts());
                record.snapshot.ended_at = None;
                record.snapshot.phase = match record.snapshot.kind {
                    JobKind::Shaders => "Translating shaders".into(),
                    JobKind::WarmUsed | JobKind::WarmFull => "Compiling pipelines".into(),
                    JobKind::Run => "Running".into(),
                };
                record.push_log(format!("started: {}", record.snapshot.command));
                Some(record.public_snapshot())
            } else {
                None
            };
            state.children.insert(job_id.to_string(), child.clone());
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
            manager.finish_job(&id, status.map_err(|e| e.to_string()));
        });
    }

    fn finish_spawn_failure(&self, job_id: &str, error: String) {
        let mut batch_to_cancel = None;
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
                cancel_queued_batch(&mut state, &batch);
            }
        }
        self.pump_queue();
    }

    fn finish_job(&self, job_id: &str, status: Result<std::process::ExitStatus, String>) {
        let ended = now_ts();
        let mut config_changed = false;
        let mut batch_to_cancel = None;
        let emit_snapshot;
        {
            let mut state = lock(&self.inner.state);
            state.children.remove(job_id);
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
            } else if success {
                record.snapshot.status = JobStatus::Completed;
                record.snapshot.phase = "Completed".into();
                record.push_log("completed successfully".into());
            } else {
                record.snapshot.status = JobStatus::Failed;
                record.snapshot.phase = "Failed".into();
                let error = match status {
                    Ok(exit) => format!("victory.exe exited with {exit}"),
                    Err(err) => format!("could not wait for victory.exe: {err}"),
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
            if kind == JobKind::Run {
                if let Some(started) = started_at {
                    let elapsed = ended.saturating_sub(started);
                    if self
                        .inner
                        .config
                        .update_game_fields(&game_id, |game| {
                            game.playtime_seconds = game.playtime_seconds.saturating_add(elapsed);
                            game.last_played_at = Some(ended);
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
                        JobKind::Shaders => {
                            game.prepared_shaders_at = Some(ended);
                            game.prepared_runtime = runtime.clone();
                        }
                        JobKind::WarmUsed => game.prepared_warm_used_at = Some(ended),
                        JobKind::WarmFull => game.prepared_warm_full_at = Some(ended),
                        JobKind::Run => {}
                    });
                config_changed = updated.is_ok();
            }

            emit_snapshot = record.public_snapshot();
            clear_slot(&mut state, job_id);
            if let Some(batch) = batch_to_cancel {
                cancel_queued_batch(&mut state, &batch);
            }
            trim_terminal_jobs(&mut state);
        }
        self.emit_job(emit_snapshot);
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
        {
            let mut state = lock(&self.inner.state);
            let Some(record) = state.jobs.get_mut(job_id) else {
                return;
            };
            record.push_log(line.clone());
            let elapsed = record
                .snapshot
                .started_at
                .map(|started| now_ts().saturating_sub(started).max(1))
                .unwrap_or(1);
            if let Some(progress) = parse_progress(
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
        }
        let _ = self.inner.app.emit(
            "job-log",
            JobLogEvent {
                job_id: job_id.to_string(),
                line,
                stream: stream.to_string(),
                at: now_ts(),
            },
        );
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

fn cancel_queued_batch(state: &mut ManagerState, batch_id: &str) {
    for record in state.jobs.values_mut() {
        if record.batch_id.as_deref() == Some(batch_id)
            && matches!(
                record.snapshot.status,
                JobStatus::Queued | JobStatus::Paused
            )
        {
            record.snapshot.status = JobStatus::Cancelled;
            record.snapshot.ended_at = Some(now_ts());
            record.snapshot.phase = "Cancelled because an earlier preparation step failed".into();
            record.push_log("cancelled because an earlier preparation step failed".into());
        }
    }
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
    } else if kind == JobKind::Shaders
        && (trimmed.ends_with("shaders in the cache") || trimmed.contains(" shaders in the cache,"))
    {
        if let Some(n) = parse_leading_number(trimmed) {
            progress.current = n;
            changed = true;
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
}
