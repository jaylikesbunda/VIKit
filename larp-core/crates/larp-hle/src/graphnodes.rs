//! `LARP_GRAPH_NODES=report` (off by default; read at start; report only,
//! no behaviour change): what the thread that joins a title task graph is
//! waiting for when the join lasts long. Threshold `LARP_GRAPH_NODES_MS`
//! (default 12).
//!
//! **Why (RESEARCH-JUMP-FRAMES-7DEC.md, flights J1/J2).** About 60 % of the
//! frame-to-frame jumps are the main thread parked 20-35 ms (normal 4-6 ms)
//! in a task-graph join (`TaskGraph_WaitAndReset` 0x145098940) while the job
//! workers stay busy. J2 refuted "a node late on a slow core"; this names
//! the node (or child job) the join waited for, how long it ran, where, and
//! whether it ran long or started late.
//!
//! **Places** (exe addresses; bytes from `re\extracts\decomp\140063cd0.c`,
//! `145098940.c`, `144e53a50.c` and the old layer's flown `nodetimes` /
//! `graphtimes` constants; every byte compared before anything is written,
//! a difference refuses that place with a line; the whole switch refuses
//! for an image whose BLAKE3 is not the known build's):
//!
//! - The node call in `Job_RunTaskGraphNode` at 0x140063e6a (14 bytes
//!   `lea rcx,[rbx+0xf]; mov rdx,rbx; and rcx,-0x10; call [rbx+0x50]`, a
//!   jump target only at its first byte; the 11 bytes after it checked):
//!   replaced by `call stub` + a 9-byte nop. The stub (unwind data
//!   registered) calls [`node_run`], which makes the same call between two
//!   `rdtsc`s. Every node of every graph.
//! - The job call in `Thread_JobWorker` at 0x14221c28e (14 bytes `movzx
//!   ebp,[rbx+0xd]; movzx r13d,[rbx+0xb]; mov rcx,rbx; call [rbx]`, then
//!   `mov r14d,r13d` checked): the stub redoes the two loads and calls
//!   [`job_run`], which only keeps the running job and its start in a
//!   thread-local (for a graph finished by a child job).
//! - Entry of `TaskGraph_WaitAndReset` 0x145098940 (`push rsi; sub
//!   rsp,0x20`): the join's start, graph (rcx), call site, thread, and
//!   whether it will wait (graph+0x48 not 0) for nodes (graph+0xb0 not 0).
//! - Entry of `TaskGraph_Launch` 0x14509b3e0 (eight pushes): launch time.
//! - Entry of `TaskGraph_NodeDone` 0x144e53a50 (`push rsi; push rdi; push
//!   rbx; sub rsp,0x20`; rcx = the graph): it takes graph+0xb0 down and at
//!   zero releases graph+0x48 (the join's count; its event +0x50 is what
//!   the join waits on). A call that finds +0xb0 at 1 finishes the graph:
//!   the join's end. Called from the runner right after a node (return
//!   0x140063f4a: the node's function ended last) or from a child job's
//!   completion (a node's spawned children ended last).
//!
//! **Join time** = from the join's entry to the graph's finishing
//! `NodeDone` (the main thread's own wake-up after the `SetEvent` is not in
//! it: the `SUBMIT_SPLIT` census has that). The 0x142064e30 join (graph
//! [0x1499a9f80], launched by the main thread in 0x14390df70) is not hooked
//! (its bytes are not in the notes): its instances are reported by span
//! from launch instead, which also holds the frame-tail join main makes in
//! between.
//!
//! **Cost** (estimate): per node two `rdtsc`, `GetCurrentProcessorNumber`
//! and six stores into a per-thread ring (no lock, no atomic RMW): about
//! 40-80 ns; per job one `rdtsc` and two thread-local stores (~10 ns); per
//! `NodeDone` the register-saving thunk (~30 ns) and one load. At ~2,000
//! nodes and ~5,000 jobs a frame: ~0.2-0.3 ms of CPU a frame spread over the
//! workers. The measured tail cost is in the 5 s line. A thread of ours
//! gathers the rings every 100 ms.
//!
//! **Lighter since 7 Dec (flight G1: median frame 39.7 ms against 32.3
//! without).** Per-node ring events are off unless `LARP_GRAPH_NODES_EACH=1`
//! (the node hook then only keeps the thread's last node: two `rdtsc` and a
//! thread-local store; the long line loses its node count and longest-three
//! list); the two graphs that are long by nature are left out of the long
//! accounting (graph [0x1499a9f80] = list2#5, and every join made at
//! 0x1401dd91d, the frame-long heap graph 0x115dc3160 in G1); at most 5 long
//! lines per 5 s; the gathering thread runs every 250 ms below normal
//! priority. The long line also gives pools 0 and 1 at the join's start
//! (queued jobs, workers with the busy flag set / clear), read as
//! `joinwake.rs` reads them (only when that layout's code is the known
//! bytes). The `TaskGraph_WaitAndReset` entry hook is shared with
//! `LARP_JOIN_WAKE` (joinwake.rs).

use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::time::{Duration, Instant};

use larp_loader::callhook::{self, Regs};
use windows_sys::Win32::System::Threading::{GetCurrentProcessorNumber, GetCurrentThreadId};

/// The build these places are for (as `LARP_VIEW_FINISH_GUARD`).
const KNOWN_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const PREFERRED: u64 = 0x1_4000_0000;

// ---- places (image offsets) ----

const NODE_SITE: usize = 0x0006_3e6a;
const NODE_BYTES: [u8; 14] = [0x48, 0x8d, 0x4b, 0x0f, 0x48, 0x89, 0xda, 0x48, 0x83, 0xe1, 0xf0, 0xff, 0x53, 0x50];
/// `mov qword [rbx+0xd0],0` right after (checked, kept).
const NODE_AFTER: [u8; 11] = [0x48, 0xc7, 0x83, 0xd0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const JOB_SITE: usize = 0x0221_c28e;
const JOB_BYTES: [u8; 14] = [0x0f, 0xb6, 0x6b, 0x0d, 0x44, 0x0f, 0xb6, 0x6b, 0x0b, 0x48, 0x89, 0xd9, 0xff, 0x13];
/// `mov r14d, r13d` right after (checked, kept).
const JOB_AFTER: [u8; 3] = [0x45, 0x89, 0xee];
const WAIT_RESET: usize = 0x0509_8940;
const WAIT_RESET_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
const LAUNCH: usize = 0x0509_b3e0;
const LAUNCH_PROLOGUE: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53];
const NODE_DONE: usize = 0x04e5_3a50;
const NODE_DONE_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20];
/// `NodeDone`'s return address in the runner (right after a node).
const DONE_FROM_RUNNER: u64 = 0x0006_3f4a;
/// Child-job runners (job +0): `Job_RunTaskAndContinue` (job+0x18 = task T,
/// T+0xa8 graph, T+0xb0 node) and `Job_RunJobAndRelease` (job+0x100 = the
/// node it is attached to) (re\notes\unified-catalogue\18-worker-jobs.md).
const RUN_TASK_AND_CONTINUE: u64 = 0x0257_0310;
const RUN_JOB_AND_RELEASE: u64 = 0x0256_fa70;

/// Graphs held in globals (image offset of the pointer, label).
const GRAPHS: [(usize, &str); 8] = [
    (0x099a_ad40, "world [0x1499aad40]"),
    (0x0926_5398, "world-side [0x149265398]"),
    (0x098f_6a00, "G4 [0x1498f6a00]"),
    (0x093f_35d8, "G5 scene [0x1493f35d8]"),
    (0x093f_3628, "V7 [0x1493f3628]"),
    (0x0a21_0c48, "frame-tail [0x14a210c48]"),
    (0x099a_9f80, "list2#5 [0x1499a9f80]"),
    (0x076d_5bd8, "network [0x1476d5bd8]"),
];
/// Graphs whose join is not hooked: reported by span from launch.
const SPAN_GRAPH: usize = 0x099a_9f80;

/// `TaskGraph_WaitAndReset` call sites (return - 5) -> the joiner.
const WAIT_SITES: [(u32, &str); 16] = [
    (0x0067_b774, "World_JoinGraphUpdate 0x14067b774"),
    (0x0067_b79e, "World_JoinGraphUpdate 0x14067b79e (world-side)"),
    (0x006c_5395, "Scene_WaitAndHelper 0x1406c5395"),
    (0x007b_5a98, "G4_WaitAndRearm 0x1407b5a98"),
    (0x0067_4b28, "world reset join 0x140674b28"),
    (0x0067_4b64, "0x140674b64"),
    (0x03d9_7373, "V7 join 0x143d97373"),
    (0x00a6_12a9, "frame-tail join 0x140a612a9"),
    (0x029e_0b20, "scripts join 0x1429e0b20"),
    (0x001d_a22a, "network join 0x1401da22a"),
    (0x0047_0a44, "0x140470a44"),
    (0x0053_9a15, "0x140539a15"),
    (0x0060_ec78, "0x14060ec78"),
    (0x021b_8be7, "0x1421b8be7"),
    (0x01cd_6fa8, "0x141cd6fa8"),
    (0x01da_ddd8, "request-pool join 0x141daddd8"),
];

/// The frame-long join (call site 0x1401dd91d; graph 0x115dc3160 in G1):
/// left out of the long accounting.
const FRAME_LONG_SITE: u64 = 0x001d_d91d;

const SLOW_FIRST: u64 = 16;
const LINES_PER_WINDOW: u32 = 5;
const WINDOW: Duration = Duration::from_secs(5);
const PASS: Duration = Duration::from_millis(250);
const LAG_MS: u64 = 60;
const STALE_MS: u64 = 2000;

static ON: AtomicBool = AtomicBool::new(false);
/// `LARP_GRAPH_NODES_EACH=1`: a ring event for every node (the old, heavier report).
static EACH: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static TPMS: AtomicU64 = AtomicU64::new(1);
static THRESH_MS: AtomicU64 = AtomicU64::new(12);
static JOB_HOOK: AtomicBool = AtomicBool::new(false);
/// Joins at the frame-long site, not recorded.
static SKIPPED_SITE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn tsc() -> u64 {
    // SAFETY: RDTSC has no preconditions on x86_64.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Ticks of [`tsc`] a millisecond (calibrated at install; 1 before).
pub(crate) fn ticks_per_ms() -> u64 {
    TPMS.load(Relaxed)
}

/// The calling thread below normal priority (our report threads).
pub(crate) fn below_normal() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    // SAFETY: the pseudo handle of this thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

fn cpu() -> u64 {
    // SAFETY: a plain query.
    u64::from(unsafe { GetCurrentProcessorNumber() })
}

/// # Safety
/// `at` is readable for a `T`.
unsafe fn load<T: Copy>(at: u64) -> T {
    // SAFETY: by the contract.
    unsafe { (at as *const T).read_unaligned() }
}

/// Whether `len` bytes at `at` are committed, readable memory (for pointers
/// read out of a job that might be stale).
fn readable(at: u64, len: u64) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
    if at < 0x1_0000 || at > 0x7fff_ffff_0000 {
        return false;
    }
    // SAFETY: a plain query into our out-structure.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    let n = unsafe { VirtualQuery(at as *const _, &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) };
    n != 0
        && m.State == MEM_COMMIT
        && m.Protect & (PAGE_GUARD | PAGE_NOACCESS) == 0
        && m.Protect != 0
        && at + len <= m.BaseAddress as u64 + m.RegionSize as u64
}

// ---- per-thread rings ----

const CAP: usize = 4096;
const K_NODE: u64 = 1;
const K_ENTER: u64 = 2;
const K_LAUNCH: u64 = 3;
const K_DONE: u64 = 4;
const P_NODE: u64 = 1;
const P_CHILD: u64 = 2;
const P_CHILD_UNKNOWN: u64 = 3;
const P_OTHER: u64 = 4;

struct Ring {
    tid: u32,
    head: AtomicUsize,
    tail: AtomicUsize,
    dropped: AtomicU64,
    /// Our measured ticks after the node call (single writer).
    cost: AtomicU64,
    events: AtomicU64,
    buf: Box<[UnsafeCell<[u64; 6]>]>,
}

// SAFETY: one producer (the owning thread) writes slots before publishing
// them with `head` (Release); one consumer (under `STATE`) reads published
// slots and gives them back with `tail` (Release).
unsafe impl Sync for Ring {}

impl Ring {
    fn push(&self, e: [u64; 6]) {
        let h = self.head.load(Relaxed);
        if h.wrapping_sub(self.tail.load(Acquire)) >= CAP {
            self.dropped.store(self.dropped.load(Relaxed) + 1, Relaxed);
            return;
        }
        // SAFETY: slot `h` is not published, so only this thread touches it.
        unsafe { *self.buf[h % CAP].get() = e };
        self.head.store(h.wrapping_add(1), Release);
        self.events.store(self.events.load(Relaxed) + 1, Relaxed);
    }

    fn drain(&self, out: &mut Vec<Ev>) {
        let t = self.tail.load(Relaxed);
        let h = self.head.load(Acquire);
        let mut i = t;
        while i != h {
            // SAFETY: published slots, not reused until `tail` passes them.
            let w = unsafe { *self.buf[i % CAP].get() };
            out.push(Ev { tid: self.tid, w });
            i = i.wrapping_add(1);
        }
        self.tail.store(h, Release);
    }
}

static RINGS: Mutex<Vec<&'static Ring>> = Mutex::new(Vec::new());

thread_local! {
    static RING: Cell<usize> = const { Cell::new(0) };
    /// The last node this thread ran: fn, t0, t1, graph.
    static LAST_NODE: Cell<(u64, u64, u64, u64)> = const { Cell::new((0, 0, 0, 0)) };
    /// The job this worker runs now and its start.
    static CUR_JOB: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    /// The worker's pool (0xff: not a pool worker / unknown).
    static POOL: Cell<u8> = const { Cell::new(0xff) };
}

fn ring() -> Option<&'static Ring> {
    RING.try_with(|c| {
        let p = c.get();
        if p != 0 {
            // SAFETY: a leaked ring of ours.
            return unsafe { &*(p as *const Ring) };
        }
        let buf: Box<[UnsafeCell<[u64; 6]>]> = (0..CAP).map(|_| UnsafeCell::new([0u64; 6])).collect();
        let r: &'static Ring = Box::leak(Box::new(Ring {
            // SAFETY: a plain query.
            tid: unsafe { GetCurrentThreadId() },
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            cost: AtomicU64::new(0),
            events: AtomicU64::new(0),
            buf,
        }));
        RINGS.lock().unwrap_or_else(|e| e.into_inner()).push(r);
        c.set(r as *const Ring as usize);
        r
    })
    .ok()
}

fn pool() -> u64 {
    u64::from(POOL.try_with(Cell::get).unwrap_or(0xff))
}

// ---- the hooks ----

type NodeFn = unsafe extern "C-unwind" fn(u64, u64) -> u64;
type JobFn = unsafe extern "C-unwind" fn(u64) -> u64;

/// In place of `call [rbx+0x50]` in the runner, with rbx (the node).
///
/// # Safety
/// `node` is the runner's node.
unsafe extern "C-unwind" fn node_run(node: u64) -> u64 {
    // SAFETY: the node's function and graph, as the replaced code and the
    // runner's loop head read them.
    let (f, graph) = unsafe { (load::<u64>(node + 0x50), load::<u64>(node + 0x80)) };
    // SAFETY: the function the replaced code calls.
    let call: NodeFn = unsafe { std::mem::transmute::<u64, NodeFn>(f) };
    let storage = (node + 0xf) & !0xf;
    let t0 = tsc();
    // SAFETY: the call the replaced code makes.
    let r = unsafe { call(storage, node) };
    let t1 = tsc();
    let _ = LAST_NODE.try_with(|c| c.set((f, t0, t1, graph)));
    if EACH.load(Relaxed)
        && let Some(ring) = ring()
    {
        ring.push([K_NODE | cpu() << 8 | pool() << 24, t0, t1, graph, f, node]);
        ring.cost.store(ring.cost.load(Relaxed) + tsc().wrapping_sub(t1), Relaxed);
    }
    r
}

/// In place of `call [rbx]` in the job worker, with rbx (the job) and rsi
/// (the worker's record).
///
/// # Safety
/// `job` is the job the worker popped, `worker` its record.
unsafe extern "C-unwind" fn job_run(job: u64, worker: u64) -> u64 {
    // SAFETY: the job's function, as the replaced code reads it.
    let call: JobFn = unsafe { std::mem::transmute::<u64, JobFn>(load::<u64>(job)) };
    let _ = POOL.try_with(|p| {
        if p.get() == 0xff && worker != 0 {
            // SAFETY: the title's worker record: +8 its pool, pool +0x10
            // the pool's index (as `recordside` reads them).
            let index = unsafe {
                let pool: u64 = load(worker + 8);
                if pool == 0 { 0xfe } else { load::<u32>(pool + 0x10).min(0xfe) as u8 }
            };
            p.set(index);
        }
    });
    let outer = CUR_JOB.try_with(|c| c.replace((job, tsc()))).unwrap_or((0, 0));
    // SAFETY: the call the replaced code makes.
    let r = unsafe { call(job) };
    let _ = CUR_JOB.try_with(|c| c.set(outer));
    r
}

unsafe extern "C" fn wait_entered(regs: *mut Regs) {
    let t = tsc();
    // SAFETY: `callhook`'s saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    if graph == 0 {
        return;
    }
    // SAFETY: the graph the title is about to read +0x48 of; +0xb0 is in
    // the same object (graphs are 0x5b8 bytes and more).
    let (count, nodes) = unsafe { (load::<u32>(graph + 0x48), load::<u32>(graph + 0xb0)) };
    let ret_off = ret.wrapping_sub(BASE.load(Relaxed) as u64);
    // The pools as the join begins (before any wake of ours), only for a
    // join that waits on nodes.
    let pools = if count != 0 && nodes != 0 && crate::joinwake::pools_ok() { crate::joinwake::snapshot() } else { 0 };
    if crate::joinwake::active() {
        crate::joinwake::entered(graph, ret_off, count, nodes, t);
    }
    if !ON.load(Relaxed) {
        return;
    }
    if ret_off.wrapping_sub(5) == FRAME_LONG_SITE {
        SKIPPED_SITE.fetch_add(1, Relaxed);
        return;
    }
    if let Some(ring) = ring() {
        ring.push([K_ENTER | u64::from(count != 0) << 8, t, pools, graph, ret, u64::from(count) | u64::from(nodes) << 32]);
    }
}

unsafe extern "C" fn launch_entered(regs: *mut Regs) {
    if !ON.load(Relaxed) {
        return;
    }
    let t = tsc();
    // SAFETY: `callhook`'s saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    if let Some(ring) = ring() {
        ring.push([K_LAUNCH, t, 0, graph, ret, 0]);
    }
}

unsafe extern "C" fn done_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    if graph == 0 {
        return;
    }
    // SAFETY: the graph whose +0xb0 the title takes down next.
    if unsafe { load::<u32>(graph + 0xb0) } != 1 {
        return;
    }
    let t = tsc();
    let base = BASE.load(Relaxed) as u64;
    let (path, work_fn, work_t0, extra) = if ret.wrapping_sub(base) == DONE_FROM_RUNNER {
        let (f, t0, t1, g) = LAST_NODE.try_with(Cell::get).unwrap_or((0, 0, 0, 0));
        if g == graph { (P_NODE, f, t0, t1) } else { (P_OTHER, 0, 0, 0) }
    } else {
        let (job, jt0) = CUR_JOB.try_with(Cell::get).unwrap_or((0, 0));
        if job == 0 {
            (P_OTHER, 0, 0, ret)
        } else {
            // SAFETY: the job this worker runs now (title memory).
            let jf: u64 = unsafe { load(job) };
            (P_CHILD_UNKNOWN, parent_of(job, jf, graph, base), jt0, jf)
        }
    };
    let path = if path == P_CHILD_UNKNOWN && work_fn != 0 { P_CHILD } else { path };
    if let Some(ring) = ring() {
        ring.push([K_DONE | cpu() << 8 | path << 16 | pool() << 24, t, work_t0, graph, work_fn, extra]);
    }
}

/// The function of the node a child job belongs to, if the job's runner
/// says which and that node is of `graph`; else 0.
fn parent_of(job: u64, jf: u64, graph: u64, base: u64) -> u64 {
    let node = if jf == base + RUN_TASK_AND_CONTINUE {
        if !readable(job + 0x18, 8) {
            return 0;
        }
        // SAFETY: checked readable.
        let task: u64 = unsafe { load(job + 0x18) };
        if !readable(task + 0xa8, 16) {
            return 0;
        }
        // SAFETY: checked readable.
        if unsafe { load::<u64>(task + 0xa8) } != graph {
            return 0;
        }
        // SAFETY: as above.
        unsafe { load::<u64>(task + 0xb0) }
    } else if jf == base + RUN_JOB_AND_RELEASE {
        if !readable(job + 0x100, 8) {
            return 0;
        }
        // SAFETY: checked readable.
        unsafe { load::<u64>(job + 0x100) }
    } else {
        return 0;
    };
    if node == 0 || !readable(node + 0x50, 0x38) {
        return 0;
    }
    // SAFETY: checked readable.
    if unsafe { load::<u64>(node + 0x80) } != graph {
        return 0;
    }
    // SAFETY: as above.
    unsafe { load::<u64>(node + 0x50) }
}

// ---- gathering ----

#[derive(Clone, Copy)]
struct Ev {
    tid: u32,
    w: [u64; 6],
}

impl Ev {
    fn kind(&self) -> u64 {
        self.w[0] & 0xff
    }
    fn at(&self) -> u64 {
        if self.kind() == K_NODE { self.w[2] } else { self.w[1] }
    }
}

#[derive(Clone, Copy)]
struct NodeRec {
    f: u64,
    t0: u64,
    t1: u64,
    cpu: u64,
    tid: u32,
}

#[derive(Default)]
struct GState {
    nodes: Vec<NodeRec>,
    launch: Option<(u64, u64)>,
    /// The join under way: entry time, return address, thread.
    enter: Option<(u64, u64, u32, u64)>,
}

#[derive(Default, Clone)]
struct GAgg {
    instances: u64,
    joins: u64,
    long: u64,
    join_ticks: u64,
    max: u64,
}

#[derive(Default, Clone, Copy)]
struct LastAgg {
    n: u64,
    ran_long: u64,
    started_late: u64,
    slow: u64,
    child: u64,
    ticks: u64,
}

#[derive(Default, Clone)]
struct Stats {
    graphs: HashMap<u64, GAgg>,
    last: HashMap<u64, LastAgg>,
    long: u64,
    ran_long: u64,
    started_late: u64,
    child_held: u64,
    unknown: u64,
    last_slow: u64,
    no_wait: u64,
    reset_waits: u64,
    unpaired: u64,
    lines: u32,
    unprinted: u64,
}

impl Stats {
    fn merge(&mut self, o: &Stats) {
        for (g, a) in &o.graphs {
            let s = self.graphs.entry(*g).or_default();
            s.instances += a.instances;
            s.joins += a.joins;
            s.long += a.long;
            s.join_ticks += a.join_ticks;
            s.max = s.max.max(a.max);
        }
        for (f, a) in &o.last {
            let s = self.last.entry(*f).or_default();
            s.n += a.n;
            s.ran_long += a.ran_long;
            s.started_late += a.started_late;
            s.slow += a.slow;
            s.child += a.child;
            s.ticks += a.ticks;
        }
        self.long += o.long;
        self.ran_long += o.ran_long;
        self.started_late += o.started_late;
        self.child_held += o.child_held;
        self.unknown += o.unknown;
        self.last_slow += o.last_slow;
        self.no_wait += o.no_wait;
        self.reset_waits += o.reset_waits;
        self.unpaired += o.unpaired;
        self.unprinted += o.unprinted;
    }
}

struct State {
    pending: Vec<Ev>,
    graphs: HashMap<u64, GState>,
    win: Stats,
    total: Stats,
    win_at: Instant,
    win_events: u64,
    win_cost: u64,
    win_dropped: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn ms(t: u64) -> f64 {
    t as f64 / TPMS.load(Relaxed).max(1) as f64
}

fn sms(t: i64) -> f64 {
    t as f64 / TPMS.load(Relaxed).max(1) as f64
}

fn at(f: u64) -> String {
    let base = BASE.load(Relaxed) as u64;
    if f == 0 {
        "?".into()
    } else if f >= base && f - base < 0x1000_0000 {
        format!("title+{:#x}", f - base)
    } else {
        format!("{f:#x}")
    }
}

fn label(graph: u64) -> String {
    let base = BASE.load(Relaxed);
    for (off, name) in GRAPHS {
        // SAFETY: a pointer-sized global of the title's image.
        if unsafe { ((base + off) as *const u64).read_volatile() } == graph {
            return name.to_string();
        }
    }
    format!("graph {graph:#x}")
}

fn site(ret: u64) -> String {
    let off = ret.wrapping_sub(BASE.load(Relaxed) as u64).wrapping_sub(5);
    match WAIT_SITES.iter().find(|s| u64::from(s.0) == off) {
        Some(s) => s.1.to_string(),
        None => format!("call at {:#x}", PREFERRED.wrapping_add(off)),
    }
}

fn is_span_graph(graph: u64) -> bool {
    let base = BASE.load(Relaxed);
    // SAFETY: a pointer-sized global of the title's image.
    unsafe { ((base + SPAN_GRAPH) as *const u64).read_volatile() == graph }
}

impl State {
    fn event(&mut self, e: &Ev) {
        let tpms = TPMS.load(Relaxed);
        let stale = STALE_MS * tpms;
        match e.kind() {
            K_NODE => {
                let g = self.graphs.entry(e.w[3]).or_default();
                if g.nodes.len() < 20_000 {
                    g.nodes.push(NodeRec { f: e.w[4], t0: e.w[1], t1: e.w[2], cpu: e.w[0] >> 8 & 0xffff, tid: e.tid });
                }
            }
            K_LAUNCH => {
                self.graphs.entry(e.w[3]).or_default().launch = Some((e.w[1], e.w[4]));
            }
            K_ENTER => {
                let waits = e.w[0] >> 8 & 1 != 0;
                let nodes = e.w[5] >> 32;
                if !waits {
                    self.win.no_wait += 1;
                } else if nodes == 0 {
                    self.win.reset_waits += 1;
                } else {
                    let g = self.graphs.entry(e.w[3]).or_default();
                    match g.enter {
                        Some((t, ..)) if e.w[1].saturating_sub(t) < stale => {}
                        Some(_) => {
                            self.win.unpaired += 1;
                            g.enter = Some((e.w[1], e.w[4], e.tid, e.w[2]));
                        }
                        None => g.enter = Some((e.w[1], e.w[4], e.tid, e.w[2])),
                    }
                }
            }
            K_DONE => self.done(e, stale),
            _ => {}
        }
    }

    fn done(&mut self, e: &Ev, stale: u64) {
        let graph = e.w[3];
        let t_done = e.w[1];
        let g = self.graphs.entry(graph).or_default();
        let mut nodes = std::mem::take(&mut g.nodes);
        let launch = g.launch.take().filter(|l| l.0 <= t_done && t_done - l.0 <= stale);
        let enter = match g.enter.take() {
            Some(x) if x.0 <= t_done && t_done - x.0 <= stale => Some(x),
            Some(_) => {
                self.win.unpaired += 1;
                None
            }
            None => None,
        };
        // list2#5 [0x1499a9f80] (its join is not hooked; span from launch
        // was frame-long by nature): left out.
        if is_span_graph(graph) {
            return;
        }
        let agg = self.win.graphs.entry(graph).or_default();
        agg.instances += 1;
        let (reft, joined) = match enter {
            Some(x) => (x.0, true),
            None => return,
        };
        let dur = t_done - reft;
        if joined {
            agg.joins += 1;
            agg.join_ticks += dur;
        }
        agg.max = agg.max.max(dur);
        if dur < THRESH_MS.load(Relaxed) * TPMS.load(Relaxed) {
            return;
        }
        agg.long += 1;
        self.win.long += 1;

        let path = e.w[0] >> 16 & 0xff;
        let done_cpu = e.w[0] >> 8 & 0xff;
        let done_pool = e.w[0] >> 24 & 0xff;
        let (work_fn, wt0) = (e.w[4], e.w[2]);
        let (run, what) = match path {
            P_NODE => (e.w[5].saturating_sub(wt0), format!("node {} (its function ended last)", at(work_fn))),
            P_CHILD => (
                t_done.saturating_sub(wt0),
                format!("child job of node {} (runner {}; the node's spawned work ended last)", at(work_fn), at(e.w[5])),
            ),
            P_CHILD_UNKNOWN => (t_done.saturating_sub(wt0), format!("job {} (node not known; a child ended last)", at(e.w[5]))),
            _ => (0, format!("unknown (NodeDone from {})", at(e.w[5]))),
        };
        let start = wt0 as i64 - reft as i64;
        let known = path != P_OTHER && wt0 != 0;
        let late = known && start > 0 && start as u64 > run;
        let slow = done_cpu >= SLOW_FIRST;
        if !known {
            self.win.unknown += 1;
        } else if late {
            self.win.started_late += 1;
        } else {
            self.win.ran_long += 1;
        }
        if path == P_CHILD || path == P_CHILD_UNKNOWN {
            self.win.child_held += 1;
        }
        if known && slow {
            self.win.last_slow += 1;
        }
        let key = if work_fn != 0 { work_fn } else { e.w[5] };
        let la = self.win.last.entry(key).or_default();
        la.n += 1;
        la.ticks += run;
        if known {
            if late {
                la.started_late += 1;
            } else {
                la.ran_long += 1;
            }
        }
        if slow {
            la.slow += 1;
        }
        if path == P_CHILD || path == P_CHILD_UNKNOWN {
            la.child += 1;
        }

        if self.win.lines >= LINES_PER_WINDOW {
            self.win.unprinted += 1;
            return;
        }
        self.win.lines += 1;
        let last_end = nodes.iter().map(|n| n.t1).max().unwrap_or(0);
        let count = nodes.len();
        nodes.sort_by_key(|n| std::cmp::Reverse(n.t1.saturating_sub(n.t0)));
        let mut top = String::new();
        for n in nodes.iter().take(3) {
            let _ = write!(
                top,
                "{} {:.1} ms (start {:+.1}, thread {} cpu {}{}); ",
                at(n.f),
                ms(n.t1.saturating_sub(n.t0)),
                sms(n.t0 as i64 - reft as i64),
                n.tid,
                n.cpu,
                if n.cpu >= SLOW_FIRST { " slow" } else { "" }
            );
        }
        let head = match enter {
            Some((_, ret, tid, _)) => format!("join {:.1} ms at {} (thread {tid})", ms(dur), site(ret)),
            None => format!(
                "instance {:.1} ms from launch (join in 0x142064e30 not hooked; includes main's frame-tail join)",
                ms(dur)
            ),
        };
        let pools = match enter {
            Some((.., p)) if p != 0 => format!("at the join's start {}", crate::joinwake::describe(p)),
            _ if crate::joinwake::pools_ok() => "at the join's start pools not read (not made yet)".to_string(),
            _ => "pools not read (their code is not the known bytes)".to_string(),
        };
        let node_part = if EACH.load(Relaxed) {
            format!("graph done {:.1} ms after its last node function ended; {count} nodes, longest: {top}", ms(t_done.saturating_sub(last_end)))
        } else {
            "per-node events off (LARP_GRAPH_NODES_EACH=1 for the node count and the longest three)".to_string()
        };
        tracing::info!(
            "graph nodes: long {head}: {}; {pools} (busy flag = running or woken not yet running; clear = asleep or about to sleep); \
             last: {what}, ran {:.1} ms, started {:+.1} ms after the {}, thread {} cpu {} ({}, pool {}) -> {}; launch {}; {node_part}",
            label(graph),
            ms(run),
            sms(start),
            if joined { "join began" } else { "launch" },
            e.tid,
            done_cpu,
            if slow { "slow" } else { "fast" },
            if done_pool == 0xff { "-".to_string() } else { done_pool.to_string() },
            if !known { "unknown" } else if late { "started late" } else { "ran long" },
            match launch {
                Some((t, ret)) => format!("{:+.1} ms from {}", sms(t as i64 - reft as i64), at(ret)),
                None => "not seen".into(),
            },
        );
    }

    fn summary(&self, s: &Stats, when: &str, extra: &str) {
        let mut by_graph: Vec<(&u64, &GAgg)> = s.graphs.iter().filter(|(_, a)| a.joins > 0 || a.long > 0).collect();
        by_graph.sort_by_key(|(_, a)| (std::cmp::Reverse(a.long), std::cmp::Reverse(a.max)));
        let mut g = String::new();
        for (graph, a) in by_graph.iter().take(8) {
            let _ = write!(
                g,
                "{} {}/{} over (max {:.1} ms, mean {:.1}); ",
                label(**graph),
                a.long,
                a.joins,
                ms(a.max),
                if a.joins > 0 { ms(a.join_ticks / a.joins) } else { 0.0 }
            );
        }
        let mut last: Vec<(&u64, &LastAgg)> = s.last.iter().collect();
        last.sort_by_key(|(f, a)| (std::cmp::Reverse(a.n), **f));
        let mut l = String::new();
        for (f, a) in last.iter().take(8) {
            let _ = write!(
                l,
                "{} x{} (ran long {}, started late {}, child {}, slow core {}, mean {:.1} ms); ",
                at(**f),
                a.n,
                a.ran_long,
                a.started_late,
                a.child,
                a.slow,
                ms(a.ticks / a.n.max(1))
            );
        }
        tracing::info!(
            "graph nodes (LARP_GRAPH_NODES=report, >= {} ms){when}: long joins {}: ran long {}, started late {}, unknown {}; held by a child \
             job {}; last on a slow core {}; by graph (over/joins): {g}last of the long joins by function: {l}joins with no wait {}, waits \
             not on nodes (reset job) {}, unpaired {}, long joins not printed {}{extra}",
            THRESH_MS.load(Relaxed),
            s.long,
            s.ran_long,
            s.started_late,
            s.unknown,
            s.child_held,
            s.last_slow,
            s.no_wait,
            s.reset_waits,
            s.unpaired,
            s.unprinted,
        );
    }

    /// Gathers the rings and handles every event older than the lag (all of
    /// them with `all`).
    fn pass(&mut self, all: bool) {
        let now = tsc();
        let rings: Vec<&'static Ring> = RINGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for r in &rings {
            r.drain(&mut self.pending);
        }
        let horizon = if all { u64::MAX } else { now.saturating_sub(LAG_MS * TPMS.load(Relaxed)) };
        self.pending.sort_by_key(Ev::at);
        let split = self.pending.partition_point(|e| e.at() < horizon);
        let ready: Vec<Ev> = self.pending.drain(..split).collect();
        for e in &ready {
            self.event(e);
        }
        if self.win_at.elapsed() >= WINDOW || all {
            let (mut events, mut cost, mut dropped) = (0, 0, 0);
            for r in &rings {
                events += r.events.load(Relaxed);
                cost += r.cost.load(Relaxed);
                dropped += r.dropped.load(Relaxed);
            }
            let secs = self.win_at.elapsed().as_secs_f64().max(1e-3);
            let extra = format!(
                "; events {:.0}/s, measured tail cost {:.0} us/s ({}), dropped {}, threads {}; left out: joins at the frame-long site \
                 0x1401dd91d {} (since the start), list2#5 [0x1499a9f80]",
                (events - self.win_events) as f64 / secs,
                ms(cost - self.win_cost) * 1000.0 / secs,
                if EACH.load(Relaxed) { "per-node events on; plus ~25 ns a node before the call" } else { "per-node events off" },
                dropped - self.win_dropped,
                rings.len(),
                SKIPPED_SITE.load(Relaxed),
            );
            if !all {
                let win = std::mem::take(&mut self.win);
                self.summary(&win, ": 5 s", &extra);
                self.total.merge(&win);
            }
            self.win_at = Instant::now();
            self.win_events = events;
            self.win_cost = cost;
            self.win_dropped = dropped;
        }
    }
}

/// The summary since the start (CRT exit, the title's main returning, the
/// lifecycle end); nothing when off.
pub fn at_exit() {
    if !ON.load(Relaxed) {
        return;
    }
    // Not `lock`: at a CRT exit our gathering thread may have been ended
    // while holding it.
    let mut tries = 0;
    let mut st = loop {
        match STATE.try_lock() {
            Ok(st) => break st,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) if tries < 30 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                tracing::info!("graph nodes: summary at exit skipped (the gathering state is held)");
                return;
            }
        }
    };
    let Some(s) = st.as_mut() else { return };
    s.pass(true);
    let win = std::mem::take(&mut s.win);
    s.total.merge(&win);
    let total = s.total.clone();
    s.summary(&total, ": summary at exit (since the start)", "");
}

// ---- placing ----

fn near_page(base: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    const GRANULE: usize = 0x1_0000;
    for k in 1..(1usize << 14) {
        let hint = base.checked_sub(k * GRANULE)?;
        // SAFETY: a fresh allocation at a free address, or null.
        let p = unsafe { VirtualAlloc(hint as *const _, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if !p.is_null() {
            return Some(p as usize);
        }
    }
    None
}

/// The node stub: `sub rsp,0x28; mov rcx,rbx; mov rax,routine; call rax;
/// add rsp,0x28; ret` (prologue 4 bytes).
fn node_stub(routine: u64) -> (Vec<u8>, u8) {
    let mut c = vec![0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xd9, 0x48, 0xb8];
    c.extend(routine.to_le_bytes());
    c.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
    (c, 4)
}

/// The job stub: `movzx ebp,[rbx+0xd]; movzx r13d,[rbx+0xb]; sub rsp,0x28;
/// mov rcx,rbx; mov rdx,rsi; mov rax,routine; call rax; add rsp,0x28; ret`
/// (prologue 13 bytes).
fn job_stub(routine: u64) -> (Vec<u8>, u8) {
    let mut c = vec![
        0x0f, 0xb6, 0x6b, 0x0d, 0x44, 0x0f, 0xb6, 0x6b, 0x0b, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xd9, 0x48, 0x89, 0xf2, 0x48, 0xb8,
    ];
    c.extend(routine.to_le_bytes());
    c.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
    (c, 13)
}

/// Puts `code` (whose prologue of `prolog` bytes ends in `sub rsp,0x28`) on
/// a page of ours near the image with unwind data, and a `call` to it over
/// the 14 bytes `expected` at `site` (the rest a 9-byte nop), after checking
/// them and the `after` bytes that follow.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
unsafe fn place_stub(base: usize, site: usize, expected: &[u8; 14], after: &[u8], code: &[u8], prolog: u8) -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::Debug::{IMAGE_RUNTIME_FUNCTION_ENTRY, IMAGE_RUNTIME_FUNCTION_ENTRY_0, RtlAddFunctionTable};
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
    // SAFETY: mapped image code (the caller's promise).
    let (found, next) = unsafe {
        (
            std::slice::from_raw_parts((base + site) as *const u8, expected.len()),
            std::slice::from_raw_parts((base + site + expected.len()) as *const u8, after.len()),
        )
    };
    if found != expected {
        return Err(format!("bytes are {found:02x?}, expected {expected:02x?}"));
    }
    if next != after {
        return Err(format!("the bytes after are {next:02x?}, expected {after:02x?}"));
    }
    if code.len() > 0x40 {
        return Err("stub too long".into());
    }
    let page = near_page(base).ok_or("no free page near the image")?;
    let rel = i32::try_from(page as i64 - ((base + site) as i64 + 5)).map_err(|_| "the stub is out of rel32 reach")?;
    // UNWIND_INFO: version 1, prologue `prolog` bytes, one code at its end:
    // UWOP_ALLOC_SMALL 0x28.
    let unwind: [u8; 8] = [0x01, prolog, 0x01, 0x00, prolog, 0x42, 0x00, 0x00];
    let entry = IMAGE_RUNTIME_FUNCTION_ENTRY {
        BeginAddress: 0,
        EndAddress: code.len() as u32,
        Anonymous: IMAGE_RUNTIME_FUNCTION_ENTRY_0 { UnwindInfoAddress: 0x40 },
    };
    // SAFETY: our fresh page: the stub at 0, the unwind data at 0x40, the
    // function entry at 0x80.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(unwind.as_ptr(), (page + 0x40) as *mut u8, unwind.len());
        ((page + 0x80) as *mut IMAGE_RUNTIME_FUNCTION_ENTRY).write(entry);
        let mut old = 0;
        if VirtualProtect(page as _, 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            return Err("VirtualProtect(stub) failed".into());
        }
        if !RtlAddFunctionTable((page + 0x80) as *const IMAGE_RUNTIME_FUNCTION_ENTRY, 1, page as u64) {
            tracing::warn!("graph nodes: a stub's unwind data was not registered");
        }
    }
    let mut new = vec![0xe8];
    new.extend(rel.to_le_bytes());
    new.extend([0x66, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00]);
    // SAFETY: the caller's promise; the bytes are checked again.
    unsafe { callhook::patch_bytes(base + site, expected, &new) }.map_err(|e| e.to_string())
}

/// Places the report if `LARP_GRAPH_NODES=report`; nothing otherwise. Only
/// for the known build; each place refused on a byte difference.
///
/// # Safety
/// `base` is the mapped title image and no title code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let nodes = match std::env::var("LARP_GRAPH_NODES").ok().as_deref().map(str::trim) {
        None | Some("") | Some("0") => false,
        Some("report") => true,
        Some(other) => {
            tracing::warn!("graph nodes (LARP_GRAPH_NODES={other}): not report; nothing placed");
            false
        }
    };
    // `LARP_JOIN_WAKE` (joinwake.rs) shares the join's entry hook.
    let wake = crate::joinwake::requested();
    if !nodes && wake == crate::joinwake::Mode::Off {
        return;
    }
    if !blake3_hex.eq_ignore_ascii_case(KNOWN_BLAKE3) {
        let text = format!(
            "graph nodes / join wake (LARP_GRAPH_NODES, LARP_JOIN_WAKE): refused: the image hash {blake3_hex} is not the known build's; nothing placed"
        );
        eprintln!("{text}");
        tracing::error!("{text}");
        return;
    }
    if let Some(v) = std::env::var("LARP_GRAPH_NODES_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        THRESH_MS.store(v.clamp(1, 1000), Relaxed);
    }
    EACH.store(std::env::var("LARP_GRAPH_NODES_EACH").is_ok_and(|v| v.trim() == "1"), Relaxed);
    let (t0, i0) = (tsc(), Instant::now());
    std::thread::sleep(Duration::from_millis(20));
    TPMS.store((tsc().wrapping_sub(t0) * 1000 / (i0.elapsed().as_micros() as u64).max(1)).max(1), Relaxed);
    BASE.store(base, Relaxed);
    let refused = |what: &str, off: usize, e: &str| {
        let text = format!("graph nodes / join wake: {what} at {:#x} refused ({e}); measured without it", PREFERRED as usize + off);
        eprintln!("{text}");
        tracing::warn!("{text}");
    };
    // SAFETY (every place below): the caller's promise; the bytes are
    // compared first.
    unsafe {
        // The pools' layout (read only; for the long line and the wake).
        crate::joinwake::verify_pools(base);
        // The join's entry, shared: its routine does each switch's part.
        let wait = callhook::hook_entry(base + WAIT_RESET, &WAIT_RESET_PROLOGUE, wait_entered);
        if let Err(e) = &wait {
            refused("TaskGraph_WaitAndReset entry", WAIT_RESET, &e.to_string());
            if wake != crate::joinwake::Mode::Off {
                let text = "join wake (LARP_JOIN_WAKE): refused: the join's entry is not hooked; nothing placed";
                eprintln!("{text}");
                tracing::warn!("{text}");
            }
        } else {
            crate::joinwake::setup(base, wake);
        }
        if !nodes {
            return;
        }
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
            pending: Vec::new(),
            graphs: HashMap::new(),
            win: Stats::default(),
            total: Stats::default(),
            win_at: Instant::now(),
            win_events: 0,
            win_cost: 0,
            win_dropped: 0,
        });
        // The graph's end first: without it nothing can be named.
        if let Err(e) = callhook::hook_entry(base + NODE_DONE, &NODE_DONE_PROLOGUE, done_entered) {
            refused("TaskGraph_NodeDone entry", NODE_DONE, &e.to_string());
            return;
        }
        let (code, prolog) = node_stub(node_run as unsafe extern "C-unwind" fn(u64) -> u64 as usize as u64);
        let node = place_stub(base, NODE_SITE, &NODE_BYTES, &NODE_AFTER, &code, prolog);
        if let Err(e) = &node {
            refused("the node call in Job_RunTaskGraphNode", NODE_SITE, e);
        }
        let (code, prolog) = job_stub(job_run as unsafe extern "C-unwind" fn(u64, u64) -> u64 as usize as u64);
        match place_stub(base, JOB_SITE, &JOB_BYTES, &JOB_AFTER, &code, prolog) {
            Ok(()) => JOB_HOOK.store(true, Relaxed),
            Err(e) => refused("the job call in Thread_JobWorker", JOB_SITE, &e),
        }
        if let Err(e) = callhook::hook_entry(base + LAUNCH, &LAUNCH_PROLOGUE, launch_entered) {
            refused("TaskGraph_Launch entry", LAUNCH, &e.to_string());
        }
        ON.store(true, Relaxed);
        tracing::info!(
            "graph nodes (LARP_GRAPH_NODES=report, threshold {} ms): placed: NodeDone 0x144e53a50, node call 0x140063e6a {}, job call              0x14221c28e {}, WaitAndReset 0x145098940 {}, Launch 0x14509b3e0; per-node events {}; pools' layout {}; report only (no              behaviour change); a `graph nodes: long` line per join over the threshold (at most {LINES_PER_WINDOW} per 5 s; joins at              0x1401dd91d and graph list2#5 left out), a summary every 5 s and at exit",
            THRESH_MS.load(Relaxed),
            if node.is_ok() { "yes" } else { "NO" },
            if JOB_HOOK.load(Relaxed) { "yes" } else { "NO" },
            if wait.is_ok() { "yes" } else { "NO" },
            if EACH.load(Relaxed) { "on (LARP_GRAPH_NODES_EACH=1)" } else { "off" },
            if crate::joinwake::pools_ok() { "checked" } else { "NOT the known bytes: pool states not read" },
        );
    }
    let _ = std::thread::Builder::new().name("larp-graph-nodes".into()).spawn(|| {
        below_normal();
        loop {
            std::thread::sleep(PASS);
            let step = std::panic::catch_unwind(|| {
                if let Ok(mut st) = STATE.lock()
                    && let Some(s) = st.as_mut()
                {
                    s.pass(false);
                }
            });
            if step.is_err() {
                let _ = std::panic::catch_unwind(|| tracing::warn!("graph nodes: the gathering thread panicked (caught); nothing more is printed"));
                return;
            }
        }
    });
}
