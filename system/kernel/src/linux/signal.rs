//! Signals of Linux programs.
//!
//! A handler runs on the program's stack (or its alternate signal stack)
//! with the frame Linux builds there: the return address of the program's
//! restorer, a `ucontext` with the registers, the signal mask and the FPU
//! state, and the `siginfo`. `rt_sigreturn` puts the registers back from it,
//! with whatever changes the handler made.
//!
//! A signal reaches a thread when the thread returns to user mode, after a
//! system call or on a timer interrupt, and wakes it from a blocking call:
//! the call fails with EINTR, or starts again after the handler if the
//! handler asked for SA_RESTART. Faults (bad memory, invalid instructions,
//! division by zero) become SIGSEGV, SIGBUS, SIGILL, SIGFPE or SIGTRAP for
//! a program that handles them, a seccomp filter can turn a system call into
//! a SIGSYS, a child's end sends SIGCHLD to its parent, and a write to a
//! pipe nobody reads sends SIGPIPE. Signals that nobody handles do what
//! Linux does by default: end
//! the process, stop it (SIGSTOP, and SIGTSTP, SIGTTIN, SIGTTOU unless
//! handled: every thread waits until SIGCONT or SIGKILL, and the parent
//! hears of it with SIGCHLD and wait4's WUNTRACED/WCONTINUED), or
//! nothing.

use super::{err, try_state, user_bytes, user_bytes_mut, with_state, with_state_of, LinuxState};
use crate::arch::{cpu, idt::TrapFrame};
use crate::task::{self, Tid};
use crate::user;
use alloc::collections::BTreeMap;
use core::sync::atomic::{AtomicUsize, Ordering};

const SIGHUP: u32 = 1;
const SIGINT: u32 = 2;
const SIGQUIT: u32 = 3;
const SIGILL: u32 = 4;
const SIGTRAP: u32 = 5;
const SIGABRT: u32 = 6;
const SIGBUS: u32 = 7;
const SIGFPE: u32 = 8;
const SIGKILL: u32 = 9;
const SIGSEGV: u32 = 11;
const SIGPIPE: u32 = 13;
const SIGTERM: u32 = 15;
const SIGCHLD: u32 = 17;
const SIGCONT: u32 = 18;
const SIGSTOP: u32 = 19;
const SIGTSTP: u32 = 20;
const SIGTTIN: u32 = 21;
const SIGTTOU: u32 = 22;
const SIGURG: u32 = 23;
const SIGWINCH: u32 = 28;
pub const SIGSYS: u32 = 31;

const SIG_DFL: u64 = 0;
const SIG_IGN: u64 = 1;
const SA_NOCLDSTOP: u64 = 1;
const SA_NOCLDWAIT: u64 = 2;
const SA_ONSTACK: u64 = 0x0800_0000;
const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
const SS_ONSTACK: u32 = 1;
const SS_DISABLE: u32 = 2;
const MINSIGSTKSZ: u64 = 2048;

const SI_USER: i32 = 0;
const SI_KERNEL: i32 = 0x80;
const SI_TKILL: i32 = -6;
const CLD_EXITED: i32 = 1;
const CLD_KILLED: i32 = 2;
const CLD_STOPPED: i32 = 5;
const CLD_CONTINUED: i32 = 6;

/// rt_sigsuspend, whose temporary mask goes back after the handler.
pub const SYS_RT_SIGSUSPEND: u64 = 130;

/// What a blocking call returns when a signal with a handler interrupts
/// it. The program never sees it: it becomes EINTR, or, with SA_RESTART,
/// the call starts again after the handler.
pub const ERESTART: i64 = 512;

const fn bit(sig: u32) -> u64 {
    1 << (sig - 1)
}

/// Signals that cannot be blocked or caught.
const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// sigaltstack: where a handler that asks for it (SA_ONSTACK) runs.
#[derive(Clone, Copy, Default)]
struct AltStack {
    sp: u64,
    flags: u32,
    size: u64,
}

impl AltStack {
    fn enabled(&self) -> bool {
        self.size != 0 && self.flags & SS_DISABLE == 0
    }

    fn contains(&self, sp: u64) -> bool {
        self.enabled() && sp > self.sp && self.sp.checked_add(self.size).is_some_and(|end| sp <= end)
    }
}

/// A thread's signal setup.
#[derive(Clone, Copy, Default)]
pub struct ThreadSig {
    mask: u64,
    altstack: AltStack,
    /// The mask to put back after the handler that ends rt_sigsuspend.
    saved: Option<u64>,
}

/// A signal sent and not yet taken.
#[derive(Clone, Copy)]
pub struct Pending {
    sig: u32,
    /// For that thread only (tgkill), or for any thread of the process.
    tid: Option<Tid>,
    /// The start of its siginfo (the rest is 0).
    info: [u8; 32],
}

/// Signals waiting in all processes: while there are none, returning to
/// user mode does not look.
static QUEUED: AtomicUsize = AtomicUsize::new(0);

/// The processes stopped by a stop signal (their threads wait on STOPS).
static STOPPED: crate::sync::IrqLock<alloc::collections::BTreeSet<u32>> = crate::sync::IrqLock::new(alloc::collections::BTreeSet::new());
/// How many there are: the fast path of every return to user mode.
static ANY_STOPPED: AtomicUsize = AtomicUsize::new(0);
static STOPS: crate::task::WaitQueue = crate::task::WaitQueue::new();

const STOP_SIGNALS: u64 = bit(SIGSTOP) | bit(SIGTSTP) | bit(SIGTTIN) | bit(SIGTTOU);

pub fn is_stopped(pid: u32) -> bool {
    ANY_STOPPED.load(Ordering::Relaxed) != 0 && STOPPED.lock().contains(&pid)
}

/// The calling thread's process is stopped: it waits until it goes on
/// (SIGCONT) or is ended.
fn park() {
    let pid = task::current_pid();
    if !is_stopped(pid) {
        return;
    }
    STOPS.wait_for(|| (!is_stopped(pid) || user::kill_requested()).then_some(()));
}

/// Process `pid` stops (true) or goes on: false if it already was so.
fn set_stopped(pid: u32, stop: bool) -> bool {
    let mut set = STOPPED.lock();
    let changed = if stop { set.insert(pid) } else { set.remove(&pid) };
    ANY_STOPPED.store(set.len(), Ordering::Relaxed);
    drop(set);
    if !stop && changed {
        STOPS.notify_all();
    }
    changed
}

/// A process is gone: it is no longer stopped.
pub fn forget_stopped(pid: u32) {
    set_stopped(pid, false);
}

/// The calling process stopped (`Some(sig)`) or went on (None): the wait
/// status its parent's wait4 sees, and SIGCHLD unless the parent said
/// SA_NOCLDSTOP.
fn tell_parent(pid: u32, stopped_by: Option<u32>) {
    let status = match stopped_by {
        Some(sig) => 0x7f | sig << 8,
        None => 0xffff,
    };
    let Some(parent) = user::job_event(pid, status) else { return };
    let seen = super::ns::local_in(parent, pid);
    let mut i = info(SIGCHLD, if stopped_by.is_some() { CLD_STOPPED } else { CLD_CONTINUED }, seen);
    i[24..28].copy_from_slice(&stopped_by.unwrap_or(SIGCONT).to_le_bytes());
    with_state_of(parent, |st| {
        if act(st, SIGCHLD).flags & SA_NOCLDSTOP == 0 {
            queue(st, SIGCHLD, None, i);
        }
    });
    SIGNALS.notify_all();
    user::wake_waiters();
    task::wake_process(parent);
}

/// The calling thread takes stop signal `sig` (its default action): the
/// process stops, the parent is told once, and the thread waits.
fn stop_here(sig: u32) {
    let pid = task::current_pid();
    if set_stopped(pid, true) {
        tell_parent(pid, Some(sig));
        // The other threads stop as they next come by (a tick, a call).
        task::wake_process(pid);
    }
    park();
}

fn info(sig: u32, code: i32, pid: u32) -> [u8; 32] {
    let mut b = [0; 32];
    b[0..4].copy_from_slice(&sig.to_le_bytes());
    b[8..12].copy_from_slice(&code.to_le_bytes());
    b[16..20].copy_from_slice(&pid.to_le_bytes());
    b
}

/// A signal's sigaction, as the kernel keeps it.
#[derive(Clone, Copy)]
struct Act {
    handler: u64,
    flags: u64,
    restorer: u64,
    mask: u64,
}

fn act(st: &LinuxState, sig: u32) -> Act {
    let a = &st.sigactions[sig as usize];
    let w = |i: usize| u64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap());
    Act { handler: w(0), flags: w(1), restorer: w(2), mask: w(3) }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Ignore,
    Terminate,
    Handle,
    Stop,
}

fn action(st: &LinuxState, sig: u32) -> Action {
    match sig {
        SIGKILL => return Action::Terminate,
        SIGSTOP => return Action::Stop,
        _ => {}
    }
    match act(st, sig).handler {
        SIG_IGN => Action::Ignore,
        SIG_DFL if matches!(sig, SIGTSTP | SIGTTIN | SIGTTOU) => Action::Stop,
        SIG_DFL if matches!(sig, SIGCHLD | SIGCONT | SIGURG | SIGWINCH) => Action::Ignore,
        SIG_DFL => Action::Terminate,
        _ => Action::Handle,
    }
}

fn mask_of(st: &LinuxState, tid: Tid) -> u64 {
    st.sigthreads.get(&tid).map_or(0, |t| t.mask)
}

fn thread(st: &mut LinuxState, tid: Tid) -> &mut ThreadSig {
    st.sigthreads.entry(tid).or_default()
}

/// Can thread `me` take `p` now?
fn takes(st: &LinuxState, me: Tid, p: &Pending) -> bool {
    p.tid.is_none_or(|t| t == me) && mask_of(st, me) & !UNBLOCKABLE & bit(p.sig) == 0
}

fn remove(st: &mut LinuxState, i: usize) -> Pending {
    QUEUED.fetch_sub(1, Ordering::Relaxed);
    st.pending.remove(i)
}

fn remove_where(st: &mut LinuxState, mut gone: impl FnMut(&Pending) -> bool) {
    let before = st.pending.len();
    st.pending.retain(|p| !gone(p));
    QUEUED.fetch_sub(before - st.pending.len(), Ordering::Relaxed);
}

fn queue(st: &mut LinuxState, sig: u32, tid: Option<Tid>, info: [u8; 32]) {
    let b = bit(sig);
    // An ignored signal is dropped, unless it is blocked: the program may
    // be about to take it with sigtimedwait.
    let blocked = match tid {
        Some(t) => mask_of(st, t) & b != 0,
        None => st.sigthreads.values().any(|t| t.mask & b != 0),
    };
    if action(st, sig) == Action::Ignore && !blocked {
        return;
    }
    // A stop and a SIGCONT cancel the one waiting before them.
    if sig == SIGCONT {
        remove_where(st, |p| STOP_SIGNALS & bit(p.sig) != 0);
    } else if STOP_SIGNALS & bit(sig) != 0 {
        remove_where(st, |p| p.sig == SIGCONT);
    }
    // Standard signals do not queue up; real-time ones (32 and up) do.
    if sig < 32 && st.pending.iter().any(|p| p.sig == sig && p.tid == tid) || st.pending.len() >= 1024 {
        return;
    }
    st.pending.push(Pending { sig, tid, info });
    QUEUED.fetch_add(1, Ordering::Relaxed);
}

/// The signals waiting in process `pid` and each thread's mask, in
/// words (the shell's `sigs`). None if it is not a Linux program.
pub fn describe(pid: u32) -> Option<alloc::vec::Vec<alloc::string::String>> {
    use alloc::format;
    with_state_of(pid, |st| {
        let mut out = alloc::vec::Vec::new();
        for (tid, t) in &st.sigthreads {
            out.push(format!("thread {tid}: mask {:#x}{}", t.mask, if t.saved.is_some() { " (sigsuspend)" } else { "" }));
        }
        for p in &st.pending {
            let to = p.tid.map_or_else(|| alloc::string::String::from("process"), |t| format!("thread {t}"));
            let action = match action(st, p.sig) {
                Action::Handle => "handled",
                Action::Ignore => "ignored",
                Action::Stop => "stops",
                Action::Terminate => "ends it",
            };
            out.push(format!("pending signal {} for {to} ({action})", p.sig));
        }
        out
    })
}

/// Sends `sig` with its siginfo (the first 32 bytes), from the kernel
/// itself (a timer). False if there is no such process.
pub(super) fn send_info(pid: u32, tid: Option<Tid>, sig: u32, info: [u8; 32]) -> bool {
    send(pid, tid, sig, info)
}

/// Sends `sig` to process `pid`, or to one of its threads. False if there
/// is no such process.
fn send(pid: u32, tid: Option<Tid>, sig: u32, info: [u8; 32]) -> bool {
    if !user::is_running(pid) {
        return false;
    }
    if sig == 0 {
        return true;
    }
    if sig == SIGKILL {
        user::kill_by_signal(pid, SIGKILL);
        set_stopped(pid, false);
        return true;
    }
    // SIGCONT goes on at once, whatever the process does with it (a
    // handler still runs after).
    if sig == SIGCONT && set_stopped(pid, false) {
        with_state_of(pid, |st| remove_where(st, |p| STOP_SIGNALS & bit(p.sig) != 0));
        tell_parent(pid, None);
    }
    if with_state_of(pid, |st| queue(st, sig, tid, info)).is_none() {
        // A justOS program: only the signals that end a process mean
        // something to it.
        if matches!(sig, SIGHUP | SIGINT | SIGQUIT | SIGTERM) {
            user::kill_one(pid);
        }
        return true;
    }
    // A thread waiting for a child should see the signal, and so should
    // the thread it is for, or any of the process's, in a blocking call,
    // and signalfd readers.
    SIGNALS.notify_all();
    user::wake_waiters();
    match tid {
        Some(t) => task::wake(t),
        None => task::wake_process(pid),
    }
    true
}

/// Ctrl+Z for a Linux program: SIGTSTP (it stops, unless it handles or
/// ignores it). False if `pid` is not a Linux program.
pub fn terminal_stop(pid: u32) -> bool {
    with_state_of(pid, |_| ()).is_some() && send(pid, None, SIGTSTP, info(SIGTSTP, SI_KERNEL, 0))
}

/// A background process group read the terminal: SIGTTIN for the whole
/// group (it stops, unless it handles the signal), or EIO if the reader
/// ignores or blocks it, or its group is orphaned.
pub fn tty_input() -> i64 {
    let me = task::current_tid();
    let pid = task::current_pid();
    let refused = with_state(|st| action(st, SIGTTIN) == Action::Ignore || mask_of(st, me) & bit(SIGTTIN) != 0);
    if refused {
        return -super::err::EIO;
    }
    let Some((pgid, _)) = user::group_of(pid) else { return -super::err::EIO };
    for id in user::group_members(pgid) {
        send(id, None, SIGTTIN, info(SIGTTIN, SI_KERNEL, 0));
    }
    -ERESTART
}

/// `fg` and `bg`: a stopped program goes on (SIGCONT).
pub fn resume(pid: u32) {
    send(pid, None, SIGCONT, info(SIGCONT, SI_KERNEL, 0));
}

/// Ends process `pid` (SIGKILL from the kernel).
pub fn kill(pid: u32) {
    send(pid, None, SIGKILL, info(SIGKILL, SI_KERNEL, 0));
}

/// Ctrl+C for a Linux program: one that handles SIGINT gets it, one that
/// ignores it carries on (true for both). False: it should stop.
pub fn interrupt(pid: u32) -> bool {
    with_state_of(pid, |st| match action(st, SIGINT) {
        Action::Terminate => false,
        _ => {
            queue(st, SIGINT, None, info(SIGINT, SI_KERNEL, 0));
            true
        }
    })
    .unwrap_or(false)
}

/// A child of `parent` ended with `code`: SIGCHLD for the parent. True if
/// the parent asked not to wait for its children (SIGCHLD ignored, or
/// SA_NOCLDWAIT): the child goes right away.
pub fn child_ended(parent: u32, child: u32, code: i64) -> bool {
    let killed = code < -128;
    let seen = super::ns::local_in(parent, child);
    let mut i = info(SIGCHLD, if killed { CLD_KILLED } else { CLD_EXITED }, seen);
    let status = if killed { (-code - 128) as u32 } else { code as u32 & 0xff };
    i[24..28].copy_from_slice(&status.to_le_bytes());
    let gone = with_state_of(parent, |st| {
        let a = act(st, SIGCHLD);
        queue(st, SIGCHLD, None, i);
        a.handler == SIG_IGN || a.flags & SA_NOCLDWAIT != 0
    })
    .unwrap_or(false);
    SIGNALS.notify_all();
    gone
}

/// A write to a pipe or socket that nobody reads any more: SIGPIPE for
/// the writing thread (by default it ends the process; the write fails
/// with EPIPE).
pub fn broken_pipe() {
    let me = task::current_tid();
    let pid = task::current_pid();
    try_state(|st| queue(st, SIGPIPE, Some(me), info(SIGPIPE, SI_USER, pid)));
}

// ----------------------------------------------------------------------------
// Taking signals

enum Check {
    Clear,
    /// A handler is to run.
    Run,
    /// The process ends, with this code.
    End(i64),
    /// The process stops (the signal is taken).
    Stop(u32),
}

/// What waits for the calling thread. Ignored signals in the way go.
fn check() -> Check {
    loop {
        if user::kill_requested() {
            return Check::End(-130);
        }
        park();
        if QUEUED.load(Ordering::Relaxed) == 0 {
            return Check::Clear;
        }
        let me = task::current_tid();
        let c = try_state(|st| loop {
            let Some(i) = st.pending.iter().position(|p| takes(st, me, p)) else { return Check::Clear };
            let sig = st.pending[i].sig;
            match action(st, sig) {
                Action::Ignore => {
                    remove(st, i);
                }
                Action::Stop => {
                    remove(st, i);
                    return Check::Stop(sig);
                }
                Action::Terminate => return Check::End(-(128 + sig as i64)),
                Action::Handle => return Check::Run,
            }
        })
        .unwrap_or(Check::Clear);
        match c {
            Check::Stop(sig) => stop_here(sig),
            c => return c,
        }
    }
}

fn end(code: i64) -> ! {
    if code == -(128 + SIGABRT as i64) {
        crate::println!("\x1b[91m{}: aborted\x1b[0m", user::current_name());
    }
    user::terminate(code)
}

/// For blocking calls, while they wait: ends the process if it is being
/// stopped or a signal ends it (after `before_end`), and returns the error
/// the call should fail with when a handler is to run.
pub fn interrupted_then(before_end: impl FnOnce()) -> Option<i64> {
    match check() {
        Check::Clear | Check::Stop(_) => None,
        Check::Run => Some(-ERESTART),
        Check::End(code) => {
            before_end();
            end(code)
        }
    }
}

pub fn interrupted() -> Option<i64> {
    interrupted_then(|| {})
}

/// Whether a signal (or a stop) is waiting for the calling thread, without
/// acting on it.
pub fn pending_here() -> bool {
    !matches!(check(), Check::Clear)
}

/// Before a thread of a Linux program returns to user mode: takes the
/// first signal it can and runs its handler, or its default action.
/// `syscall` is the system call returning (its result in `rax`), None
/// after an interrupt or rt_sigreturn.
pub fn deliver(frame: &mut TrapFrame, syscall: Option<u64>) {
    let restarting = syscall.is_some() && frame.rax as i64 == -ERESTART;
    if ANY_STOPPED.load(Ordering::Relaxed) != 0 {
        park();
    }
    if QUEUED.load(Ordering::Relaxed) == 0 && !restarting && syscall != Some(SYS_RT_SIGSUSPEND) {
        return;
    }
    enum Step {
        Nothing,
        End(i64),
        Stop(u32),
        Run(Pending, Act, u64, AltStack),
    }
    let me = task::current_tid();
    let step = try_state(|st| loop {
        let Some(i) = st.pending.iter().position(|p| takes(st, me, p)) else {
            // Nothing to run: a mask rt_sigsuspend set goes back.
            if let Some(t) = st.sigthreads.get_mut(&me) {
                if let Some(m) = t.saved.take() {
                    t.mask = m;
                }
            }
            return Step::Nothing;
        };
        let sig = st.pending[i].sig;
        match action(st, sig) {
            Action::Ignore => {
                remove(st, i);
            }
            Action::Stop => {
                remove(st, i);
                return Step::Stop(sig);
            }
            Action::Terminate => return Step::End(-(128 + sig as i64)),
            Action::Handle => {
                let p = remove(st, i);
                let a = act(st, sig);
                let t = thread(st, me);
                let now = t.mask;
                let restore = t.saved.take().unwrap_or(now);
                let alt = t.altstack;
                // The handler runs with its signal and its sa_mask blocked.
                t.mask = (now | a.mask | if a.flags & SA_NODEFER != 0 { 0 } else { bit(sig) }) & !UNBLOCKABLE;
                if a.flags & SA_RESETHAND != 0 {
                    st.sigactions[sig as usize] = [0; 32];
                }
                return Step::Run(p, a, restore, alt);
            }
        }
    })
    .unwrap_or(Step::Nothing);
    // Back to the `syscall` instruction, with the call number in rax.
    let restart = |frame: &mut TrapFrame| {
        if let Some(n) = syscall {
            frame.rax = n;
            frame.rip -= 2;
        }
    };
    match step {
        Step::Nothing => {
            if restarting {
                restart(frame);
            }
        }
        Step::End(code) => end(code),
        Step::Stop(sig) => {
            stop_here(sig);
            if restarting {
                restart(frame);
            }
            // Signals that came while it was stopped (SIGCONT's handler).
            deliver(frame, None);
        }
        Step::Run(p, a, restore, alt) => {
            if restarting {
                if a.flags & SA_RESTART != 0 {
                    restart(frame);
                } else {
                    frame.rax = (-err::EINTR) as u64;
                }
            }
            if setup_frame(frame, &p, &a, restore, alt, None).is_err() {
                crate::println!("\x1b[91m{}: no room on the stack for a signal\x1b[0m", user::current_name());
                user::terminate(-(128 + SIGSEGV as i64));
            }
        }
    }
}

/// A timer interrupt hit user mode: a signal waiting for this thread runs
/// now (a program in a loop that makes no system calls gets it too).
pub fn at_interrupt(frame: &mut TrapFrame) {
    if QUEUED.load(Ordering::Relaxed) == 0 && ANY_STOPPED.load(Ordering::Relaxed) == 0 {
        return;
    }
    cpu::enable_irq();
    deliver(frame, None);
    cpu::disable_irq();
}

/// A fault in user mode, for a Linux program that handles the signal it
/// becomes: true when its handler is set to run. False otherwise (no
/// handler, the signal blocked, not a Linux program): the program ends.
pub fn fault(frame: &mut TrapFrame, cr2: u64) -> bool {
    let (sig, code) = match frame.vector {
        0 => (SIGFPE, 1),       // FPE_INTDIV
        1 | 3 => (SIGTRAP, 1),  // TRAP_BRKPT
        6 => (SIGILL, 2),       // ILL_ILLOPN
        12 => (SIGBUS, SI_KERNEL),
        13 => (SIGSEGV, SI_KERNEL),
        14 => (SIGSEGV, if frame.error & 1 != 0 { 2 } else { 1 }), // SEGV_ACCERR, SEGV_MAPERR
        16 | 19 => (SIGFPE, 0),
        17 => (SIGBUS, 1), // BUS_ADRALN
        _ => return false,
    };
    let Some((a, restore, alt)) = take_now(sig) else { return false };
    let mut i = info(sig, code, 0);
    let addr = if frame.vector == 14 { cr2 } else { frame.rip };
    i[16..24].copy_from_slice(&addr.to_le_bytes());
    let p = Pending { sig, tid: Some(task::current_tid()), info: i };
    let trap = (frame.vector, frame.error, cr2);
    setup_frame(frame, &p, &a, restore, alt, Some(trap)).is_ok()
}

/// A seccomp filter turned system call `nr` into a SIGSYS (`data` is what
/// the filter added): the call did not run, and the handler sees it as it
/// was made, its number in rax and where it was made in the siginfo. False
/// when nothing handles it (no handler, or SIGSYS blocked): the process
/// ends, as on Linux.
pub fn seccomp_trap(frame: &mut TrapFrame, nr: u64, data: u32, arch: u32) -> bool {
    let Some((a, restore, alt)) = take_now(SIGSYS) else { return false };
    const SYS_SECCOMP: i32 = 1;
    let mut i = info(SIGSYS, SYS_SECCOMP, 0);
    i[4..8].copy_from_slice(&data.to_le_bytes()); // si_errno
    i[16..24].copy_from_slice(&frame.rip.to_le_bytes()); // si_call_addr
    i[24..28].copy_from_slice(&(nr as u32).to_le_bytes()); // si_syscall
    i[28..32].copy_from_slice(&arch.to_le_bytes()); // si_arch
    frame.rax = nr;
    let p = Pending { sig: SIGSYS, tid: Some(task::current_tid()), info: i };
    setup_frame(frame, &p, &a, restore, alt, None).is_ok()
}

/// A signal the calling thread raised itself, to be handled right away: its
/// action, the mask to put back and the alternate stack, with the mask for
/// the handler set. None if it has no handler or is blocked.
fn take_now(sig: u32) -> Option<(Act, u64, AltStack)> {
    let me = task::current_tid();
    try_state(|st| {
        if action(st, sig) != Action::Handle || mask_of(st, me) & bit(sig) != 0 {
            return None;
        }
        let a = act(st, sig);
        let t = thread(st, me);
        let restore = t.mask;
        let alt = t.altstack;
        t.mask = (restore | a.mask | if a.flags & SA_NODEFER != 0 { 0 } else { bit(sig) }) & !UNBLOCKABLE;
        if a.flags & SA_RESETHAND != 0 {
            st.sigactions[sig as usize] = [0; 32];
        }
        Some((a, restore, alt))
    })
    .flatten()
}

// ----------------------------------------------------------------------------
// The signal frame

/// Offsets in the frame: the restorer's address, then the ucontext (and
/// in it the registers), then the siginfo. The FPU state goes above.
const UC: u64 = 8;
const MC: u64 = UC + 40;
const INFO: u64 = 312;
const FRAME: u64 = 440;

/// The FPU state in a frame, as Linux lays it out: with XSAVE, the whole
/// standard-form area, described in the legacy area's software-reserved
/// bytes (464..512) and followed by a second magic number; a program (Wine,
/// glibc's makecontext users) reads the AVX registers there and may change
/// them for the return. Without XSAVE, the 512 FXSAVE bytes.
const FP_XSTATE_MAGIC1: u32 = 0x4650_5853;
const FP_XSTATE_MAGIC2: u32 = 0x4650_5845;
const UC_FP_XSTATE: u64 = 1;

fn fpu_frame_size() -> u64 {
    let size = crate::arch::cpu::fpu_size() as u64;
    if crate::arch::cpu::xcr0() != 0 { size + 4 } else { size }
}

/// The least stack a handler's frame takes, for AT_MINSIGSTKSZ.
pub fn min_frame() -> u64 {
    FRAME + 8 + fpu_frame_size() + 64
}

/// Builds the frame of `p`'s handler and points the registers at it.
fn setup_frame(frame: &mut TrapFrame, p: &Pending, a: &Act, restore: u64, alt: AltStack, trap: Option<(u64, u64, u64)>) -> Result<(), i64> {
    if a.handler >= user::USER_TOP {
        return Err(-err::EFAULT);
    }
    let on_alt = alt.contains(frame.rsp);
    let top = if a.flags & SA_ONSTACK != 0 && alt.enabled() && !on_alt {
        alt.sp.checked_add(alt.size).ok_or(-err::EFAULT)?
    } else {
        frame.rsp.checked_sub(128).ok_or(-err::EFAULT)? // below the red zone
    };
    let fpu_len = fpu_frame_size();
    let fp = top.checked_sub(fpu_len).ok_or(-err::EFAULT)? & !63;
    // As if called: rsp + 8 is 16-byte aligned at the handler's entry.
    let base = (fp.checked_sub(FRAME + 8).ok_or(-err::EFAULT)? & !15) + 8;
    let len = fp + fpu_len - base;
    super::mm::populate(base, len);
    let b = user_bytes_mut(base, len)?;
    b.fill(0);
    let put = |b: &mut [u8], at: u64, v: u64| b[at as usize..at as usize + 8].copy_from_slice(&v.to_le_bytes());
    put(b, 0, a.restorer);
    // uc_stack
    put(b, UC + 16, alt.sp);
    let ss_flags = if !alt.enabled() {
        SS_DISABLE
    } else if on_alt {
        SS_ONSTACK
    } else {
        0
    };
    b[(UC + 24) as usize..(UC + 28) as usize].copy_from_slice(&ss_flags.to_le_bytes());
    put(b, UC + 32, alt.size);
    // uc_mcontext, in the order of glibc's gregs
    let f = &*frame;
    let regs = [f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15, f.rdi, f.rsi, f.rbp, f.rbx, f.rdx, f.rax, f.rcx, f.rsp, f.rip, f.rflags];
    for (i, r) in regs.iter().enumerate() {
        put(b, MC + i as u64 * 8, *r);
    }
    b[(MC + 144) as usize..(MC + 146) as usize].copy_from_slice(&(f.cs as u16).to_le_bytes());
    b[(MC + 150) as usize..(MC + 152) as usize].copy_from_slice(&(f.ss as u16).to_le_bytes());
    if let Some((trapno, error, cr2)) = trap {
        put(b, MC + 152, error);
        put(b, MC + 160, trapno);
        put(b, MC + 176, cr2);
    }
    put(b, MC + 168, restore); // oldmask
    put(b, MC + 184, fp); // fpstate
    put(b, UC + 296, restore); // uc_sigmask
    b[INFO as usize..INFO as usize + 32].copy_from_slice(&p.info);
    let mut area = crate::arch::cpu::FpuArea::new();
    // SAFETY: `area` is 64-byte aligned kernel memory, zeroed, so an XSAVE
    // header's reserved part is clear. The FPU holds this thread's user state.
    unsafe { crate::arch::cpu::fpu_save(area.as_mut_ptr(), false) };
    let size = crate::arch::cpu::fpu_size();
    let f = &mut b[(fp - base) as usize..];
    f[..size].copy_from_slice(&area.bytes_mut()[..size]);
    let xcr0 = crate::arch::cpu::xcr0();
    if xcr0 != 0 {
        // XSAVE leaves out what is in its initial state. Written out, so a
        // handler finds every register in the frame: zeros are the initial
        // state of all of them but the x87 control word.
        let bv = u64::from_le_bytes(f[512..520].try_into().unwrap());
        if bv & 1 == 0 {
            f[0..2].copy_from_slice(&0x037Fu16.to_le_bytes());
        }
        f[512..520].copy_from_slice(&xcr0.to_le_bytes());
        f[464..468].copy_from_slice(&FP_XSTATE_MAGIC1.to_le_bytes());
        f[468..472].copy_from_slice(&(size as u32 + 4).to_le_bytes());
        f[472..480].copy_from_slice(&xcr0.to_le_bytes());
        f[480..484].copy_from_slice(&(size as u32).to_le_bytes());
        f[size..size + 4].copy_from_slice(&FP_XSTATE_MAGIC2.to_le_bytes());
        put(b, UC, UC_FP_XSTATE);
    }
    frame.rsp = base;
    frame.rip = a.handler;
    // Handlers are 64-bit code, whatever was running (32-bit Windows code
    // under Wine, say): rt_sigreturn goes back to the saved segment.
    frame.cs = crate::arch::gdt::USER_CODE as u64;
    frame.ss = crate::arch::gdt::USER_DATA as u64;
    frame.rdi = p.sig as u64;
    frame.rsi = base + INFO;
    frame.rdx = base + UC;
    frame.rax = 0;
    frame.rflags &= !(0x100 | 0x400 | 0x1_0000); // TF, DF, RF
    Ok(())
}

/// rt_sigreturn: the registers, mask and FPU state saved in the frame of
/// the handler that is returning (its restorer's `syscall` runs with the
/// stack pointer just past the return address, at the ucontext).
pub fn sys_rt_sigreturn(frame: &mut TrapFrame) {
    let Ok(b) = user_bytes(frame.rsp, 304) else { end(-(128 + SIGSEGV as i64)) };
    let r = |i: usize| u64::from_le_bytes(b[40 + i * 8..48 + i * 8].try_into().unwrap());
    let (rip, rsp) = (r(16), r(15));
    if rip >= user::USER_TOP || rsp >= user::USER_TOP {
        end(-(128 + SIGSEGV as i64));
    }
    frame.r8 = r(0);
    frame.r9 = r(1);
    frame.r10 = r(2);
    frame.r11 = r(3);
    frame.r12 = r(4);
    frame.r13 = r(5);
    frame.r14 = r(6);
    frame.r15 = r(7);
    frame.rdi = r(8);
    frame.rsi = r(9);
    frame.rbp = r(10);
    frame.rbx = r(11);
    frame.rdx = r(12);
    frame.rax = r(13);
    frame.rcx = r(14);
    frame.rsp = rsp;
    frame.rip = rip;
    // The code segment it was in: 64-bit, or the 32-bit one.
    let cs = u16::from_le_bytes(b[184..186].try_into().unwrap());
    frame.cs = if cs == crate::arch::gdt::USER_CODE32 { cs } else { crate::arch::gdt::USER_CODE } as u64;
    frame.ss = crate::arch::gdt::USER_DATA as u64;
    // Only the flags a program may change (arithmetic, direction, trap).
    const USER_FLAGS: u64 = 0x5_0DD5;
    frame.rflags = (frame.rflags & !USER_FLAGS) | (r(17) & USER_FLAGS);
    let fp = r(23);
    let mask = u64::from_le_bytes(b[296..304].try_into().unwrap());
    let me = task::current_tid();
    try_state(|st| thread(st, me).mask = mask & !UNBLOCKABLE);
    if fp != 0 {
        restore_fpu(fp);
    }
}

/// Loads the FPU state a returning handler's frame points at: an XSAVE
/// image if its magic numbers say so, else the 512 legacy bytes (and, with
/// XSAVE, every other component in its initial state). Checked first, as
/// a bad image would fault in the kernel: MXCSR's reserved bits cleared,
/// the header limited to the enabled components and not compacted.
fn restore_fpu(fp: u64) {
    let xcr0 = crate::arch::cpu::xcr0();
    let size = crate::arch::cpu::fpu_size();
    let Ok(legacy) = user_bytes(fp, 512) else { return };
    let mut area = crate::arch::cpu::FpuArea::new();
    let a = area.bytes_mut();
    a[..512].copy_from_slice(legacy);
    if xcr0 != 0 {
        let word = |at: usize| u32::from_le_bytes(a[at..at + 4].try_into().unwrap());
        let ext = word(464) == FP_XSTATE_MAGIC1 && word(480) as usize == size && word(468) as usize == size + 4;
        let full = if ext { user_bytes(fp, size as u64 + 4).ok() } else { None };
        let mut features = XFEATURES_LEGACY;
        if let Some(src) = full.filter(|src| u32::from_le_bytes(src[size..size + 4].try_into().unwrap()) == FP_XSTATE_MAGIC2) {
            a[512..size].copy_from_slice(&src[512..size]);
            let user = u64::from_le_bytes(a[472..480].try_into().unwrap());
            features |= u64::from_le_bytes(a[512..520].try_into().unwrap()) & user;
        }
        a[512..520].copy_from_slice(&(features & xcr0).to_le_bytes());
        a[520..576].fill(0);
    }
    let mxcsr = u32::from_le_bytes(a[24..28].try_into().unwrap()) & 0xffff;
    a[24..28].copy_from_slice(&mxcsr.to_le_bytes());
    // SAFETY: an aligned image of our own, made valid above.
    unsafe { crate::arch::cpu::fpu_restore(area.as_ptr()) };
}

/// x87 and SSE: what a frame without XSAVE data restores.
const XFEATURES_LEGACY: u64 = 0b11;

// ----------------------------------------------------------------------------
// System calls

fn read_set(ptr: u64) -> Result<u64, i64> {
    let b = user_bytes(ptr, 8)?;
    Ok(u64::from_le_bytes(b[..8].try_into().unwrap()))
}

pub fn sys_rt_sigaction(sig: u64, new: u64, old: u64, size: u64) -> i64 {
    if sig == 0 || sig > 64 || size != 8 {
        return -err::EINVAL;
    }
    let s = sig as u32;
    if new != 0 && (s == SIGKILL || s == SIGSTOP) {
        return -err::EINVAL;
    }
    let prev = with_state(|st| st.sigactions[sig as usize]);
    if old != 0 {
        match user_bytes_mut(old, 32) {
            Ok(b) => b.copy_from_slice(&prev),
            Err(e) => return e,
        }
    }
    if new != 0 {
        let new: [u8; 32] = match user_bytes(new, 32) {
            Ok(b) => b[..32].try_into().unwrap(),
            Err(e) => return e,
        };
        with_state(|st| {
            st.sigactions[sig as usize] = new;
            // A signal set to be ignored is dropped from the queue.
            if action(st, s) == Action::Ignore {
                remove_where(st, |p| p.sig == s);
            }
        });
    }
    0
}

pub fn sys_rt_sigprocmask(how: u64, set: u64, old: u64) -> i64 {
    let me = task::current_tid();
    let prev = with_state(|st| mask_of(st, me));
    if old != 0 {
        match user_bytes_mut(old, 8) {
            Ok(b) => b.copy_from_slice(&prev.to_le_bytes()),
            Err(e) => return e,
        }
    }
    if set != 0 {
        let v = match read_set(set) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let new = match how {
            0 => prev | v,
            1 => prev & !v,
            2 => v,
            _ => return -err::EINVAL,
        };
        // Signals it unblocks are delivered on the way out of this call.
        with_state(|st| thread(st, me).mask = new & !UNBLOCKABLE);
    }
    0
}

pub fn sys_rt_sigpending(set: u64) -> i64 {
    let me = task::current_tid();
    let bits = with_state(|st| st.pending.iter().filter(|p| p.tid.is_none_or(|t| t == me)).fold(0, |m, p| m | bit(p.sig)));
    match user_bytes_mut(set, 8) {
        Ok(b) => {
            b.copy_from_slice(&bits.to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

/// rt_sigsuspend: waits with a temporary mask until a handler is to run.
pub fn sys_rt_sigsuspend(set: u64) -> i64 {
    let new = match read_set(set) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let me = task::current_tid();
    with_state(|st| {
        let t = thread(st, me);
        t.saved = Some(t.mask);
        t.mask = new & !UNBLOCKABLE;
    });
    wait_for_handler()
}

pub fn sys_pause() -> i64 {
    wait_for_handler()
}

fn wait_for_handler() -> i64 {
    loop {
        if interrupted().is_some() {
            return -err::EINTR;
        }
        task::sleep_ms(10);
    }
}

/// rt_sigtimedwait: takes one of the signals in `set` (usually blocked)
/// without running a handler.
pub fn sys_rt_sigtimedwait(set: u64, info_ptr: u64, ts: u64) -> i64 {
    let want = match read_set(set) {
        Ok(v) => v & !UNBLOCKABLE,
        Err(e) => return e,
    };
    let deadline = if ts == 0 {
        None
    } else {
        let Ok(b) = user_bytes(ts, 16) else { return -err::EFAULT };
        let s = i64::from_le_bytes(b[0..8].try_into().unwrap()).max(0) as u64;
        let ns = i64::from_le_bytes(b[8..16].try_into().unwrap()).max(0) as u64;
        // Rounded up: a wait shorter than a millisecond still waits.
        Some(crate::time::uptime_ms().saturating_add(s.saturating_mul(1000)).saturating_add(ns.div_ceil(1_000_000)))
    };
    let me = task::current_tid();
    loop {
        let got = try_state(|st| {
            let i = st.pending.iter().position(|p| p.tid.is_none_or(|t| t == me) && want & bit(p.sig) != 0)?;
            Some(remove(st, i))
        })
        .flatten();
        if let Some(p) = got {
            if info_ptr != 0 {
                if let Ok(b) = user_bytes_mut(info_ptr, 128) {
                    b.fill(0);
                    b[..32].copy_from_slice(&p.info);
                }
            }
            return p.sig as i64;
        }
        if interrupted().is_some() {
            return -err::EINTR;
        }
        if deadline.is_some_and(|d| crate::time::uptime_ms() >= d) {
            return -err::EAGAIN;
        }
        task::sleep_ms(5);
    }
}

pub fn sys_sigaltstack(ss: u64, old: u64) -> i64 {
    let me = task::current_tid();
    let cur = with_state(|st| thread(st, me).altstack);
    if old != 0 {
        let Ok(b) = user_bytes_mut(old, 24) else { return -err::EFAULT };
        b.fill(0);
        b[0..8].copy_from_slice(&cur.sp.to_le_bytes());
        let flags = if cur.enabled() { 0 } else { SS_DISABLE };
        b[8..12].copy_from_slice(&flags.to_le_bytes());
        b[16..24].copy_from_slice(&cur.size.to_le_bytes());
    }
    if ss != 0 {
        let Ok(b) = user_bytes(ss, 24) else { return -err::EFAULT };
        let sp = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let flags = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let size = u64::from_le_bytes(b[16..24].try_into().unwrap());
        let new = if flags & SS_DISABLE != 0 {
            AltStack { sp: 0, flags: SS_DISABLE, size: 0 }
        } else if size < MINSIGSTKSZ {
            return -err::ENOMEM;
        } else if sp == 0 || sp.checked_add(size).is_none_or(|e| e > user::USER_TOP) {
            return -err::EFAULT;
        } else {
            AltStack { sp, flags: 0, size }
        };
        with_state(|st| thread(st, me).altstack = new);
    }
    0
}

pub fn sys_kill(pid: i64, sig: u64) -> i64 {
    // pid_t is an int: the upper half of the register is not part of it.
    let pid = pid as i32 as i64;
    if sig > 64 {
        return -err::EINVAL;
    }
    let me = task::current_pid();
    let group = match pid {
        // Every process: not something a program here gets to do.
        -1 => return 0,
        0 => user::group_of(me).map(|(g, _)| g),
        p if p < 0 => super::ns::global(p.unsigned_abs() as u32),
        _ => None,
    };
    if let Some(g) = group {
        // A process group: every process in it.
        let members = user::group_members(g);
        let mut sent = false;
        for id in members {
            sent |= send(id, None, sig as u32, info(sig as u32, SI_USER, super::ns::local_in(id, me)));
        }
        return if sent { 0 } else { -err::ESRCH };
    }
    let named = if pid <= 0 { None } else { super::ns::global(pid as u32) };
    let Some(target) = named else { return -err::ESRCH };
    if send(target, None, sig as u32, info(sig as u32, SI_USER, super::ns::local_in(target, me))) {
        0
    } else {
        -err::ESRCH
    }
}

/// tgkill and tkill (`tgid` 0): a signal for one thread.
pub fn sys_tgkill(tgid: i64, ltid: i64, sig: u64) -> i64 {
    if sig > 64 || ltid <= 0 {
        return -err::EINVAL;
    }
    let Some((pid, tid)) = super::ns::global(ltid as u32).and_then(thread_of) else { return -err::ESRCH };
    if tgid > 0 && super::ns::global(tgid as u32) != Some(pid) {
        return -err::ESRCH;
    }
    let me = super::ns::local_in(pid, task::current_pid());
    if send(pid, Some(tid), sig as u32, info(sig as u32, SI_TKILL, me)) {
        0
    } else {
        -err::ESRCH
    }
}

/// A Linux thread id's process and kernel thread (see `thread::linux_tid`).
pub(super) fn thread_of(ltid: u32) -> Option<(u32, Tid)> {
    if ltid > 100_000 {
        let t = ltid - 100_000;
        Some((task::pid_of(t)?, t))
    } else {
        Some((ltid, user::main_thread_of(ltid)?))
    }
}

// ----------------------------------------------------------------------------
// Threads and processes

/// A new thread starts with its creator's mask and no alternate stack.
pub fn thread_started(tid: Tid) {
    let me = task::current_tid();
    with_state(|st| {
        let mask = mask_of(st, me);
        st.sigthreads.insert(tid, ThreadSig { mask, ..Default::default() });
    });
}

/// A thread ends: signals for it alone go with it.
pub fn thread_ended(st: &mut LinuxState, tid: Tid) {
    st.sigthreads.remove(&tid);
    remove_where(st, |p| p.tid == Some(tid));
}

/// A process's Linux state goes, with the signals it had not taken.
pub fn forgotten(st: &LinuxState) {
    QUEUED.fetch_sub(st.pending.len(), Ordering::Relaxed);
}

/// The signal setup of a fork child's thread `child`: the caller's mask
/// and alternate stack. Pending signals stay with the parent.
pub fn forked(st: &LinuxState, me: Tid, child: Tid) -> BTreeMap<Tid, ThreadSig> {
    let mut t = st.sigthreads.get(&me).copied().unwrap_or_default();
    t.saved = None;
    BTreeMap::from([(child, t)])
}

/// execve: the mask stays, the alternate stack goes.
pub fn exec(st: &mut LinuxState, me: Tid) {
    let mask = mask_of(st, me);
    st.sigthreads.clear();
    st.sigthreads.insert(me, ThreadSig { mask, ..Default::default() });
}

// ----------------------------------------------------------------------------
// signalfd

/// Told whenever a signal is queued: signalfd readers wait on it.
pub static SIGNALS: crate::task::WaitQueue = crate::task::WaitQueue::new();

const SFD_SIZE: usize = 128;

/// signalfd: the signals in its mask that wait for the process reading it
/// (or for the reading thread), read as signalfd_siginfo records instead
/// of being delivered. Programs block those signals first.
pub struct SignalFd {
    mask: core::sync::atomic::AtomicU64,
}

pub fn sys_signalfd4(fd: i32, set: u64, size: u64, flags: u32) -> i64 {
    use super::fd::{Desc, Kind, O_CLOEXEC, O_NONBLOCK};
    if size != 8 || flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return -err::EINVAL;
    }
    let mask = match read_set(set) {
        Ok(m) => m & !UNBLOCKABLE,
        Err(e) => return e,
    };
    if fd != -1 {
        // A new mask for one there is.
        return match super::fd::get(fd) {
            Some(d) => match &d.kind {
                Kind::Signal(s) => {
                    s.mask.store(mask, Ordering::Relaxed);
                    SIGNALS.notify_all();
                    fd as i64
                }
                _ => -err::EINVAL,
            },
            None => -err::EBADF,
        };
    }
    let s = alloc::sync::Arc::new(SignalFd { mask: core::sync::atomic::AtomicU64::new(mask) });
    super::fd::install(Desc::new(Kind::Signal(s), flags & O_NONBLOCK), flags & O_CLOEXEC != 0)
}

impl SignalFd {
    fn wants(&self, me: Tid, p: &Pending) -> bool {
        p.tid.is_none_or(|t| t == me) && self.mask.load(Ordering::Relaxed) & bit(p.sig) != 0
    }

    pub fn ready(&self) -> bool {
        let me = task::current_tid();
        try_state(|st| st.pending.iter().any(|p| self.wants(me, p))).unwrap_or(false)
    }

    pub fn read(&self, d: &super::fd::Desc, buf: &mut [u8]) -> i64 {
        if buf.len() < SFD_SIZE {
            return -err::EINVAL;
        }
        let me = task::current_tid();
        loop {
            let mut n = 0;
            while n + SFD_SIZE <= buf.len() {
                let got = try_state(|st| {
                    let i = st.pending.iter().position(|p| self.wants(me, p))?;
                    Some(remove(st, i))
                })
                .flatten();
                let Some(p) = got else { break };
                siginfo_record(&p, &mut buf[n..n + SFD_SIZE]);
                n += SFD_SIZE;
            }
            if n > 0 {
                return n as i64;
            }
            if let Err(e) = super::fd::wait_until(d, || self.ready()) {
                return e;
            }
        }
    }
}

/// A signalfd_siginfo from what a signal carries (a siginfo's start).
fn siginfo_record(p: &Pending, out: &mut [u8]) {
    let i = &p.info;
    out.fill(0);
    out[0..4].copy_from_slice(&p.sig.to_le_bytes());
    out[4..12].copy_from_slice(&i[4..12]); // errno, code
    out[12..20].copy_from_slice(&i[16..24]); // pid, uid
    if p.sig == SIGCHLD {
        out[40..44].copy_from_slice(&i[24..28]); // status
    } else {
        out[44..48].copy_from_slice(&i[24..28]); // int
        out[48..56].copy_from_slice(&i[24..32]); // ptr
    }
}
