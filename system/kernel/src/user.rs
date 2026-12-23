//! User programs: processes, their address spaces and the system calls.
//!
//! A program is a position-independent ELF image (`.app`). Each process has
//! its own address space (the kernel half is shared), one thread, a table of
//! handles and a current folder. System calls arrive through `int 0x80`; see
//! `justdk::syscall` for the interface.
//!
//! Two other kinds of program run here too: Linux programs (any other ELF
//! file), which talk to [`crate::linux`] through `syscall`, and Windows
//! programs (`.exe`), which `winrun.app` loads and runs, and Android apps
//! and Java programs (`.apk`, `.dex`, `.jar`), which `dalvik.app` runs.
//!
//! A process started from an installed app carries that app's identity
//! ([`crate::sandbox::App`]); its file and port calls are checked against
//! the app's sandbox, and files it picked in the system picker are kept in
//! `picked`.

use crate::arch::{cpu, gdt, idt::TrapFrame};
use crate::fs::{self, Path};
use crate::mem::{self, frame, paging, PAGE_SIZE};
use crate::sync::IrqLock;
use crate::task::{self, Tid, WaitQueue};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::c_void;
use justdk::syscall::{self as sys, Error};

const STACK_PAGES: u64 = 64;
pub(crate) const USER_TOP: u64 = 0x0000_7FFF_FFFF_F000;
const MAX_HANDLES: usize = 64;

enum Handle {
    File {
        path: Path,
        pos: u64,
        write: bool,
    },
    /// A port of [`crate::ipc`]: one this process owns (and receives
    /// from), or a right to send to another.
    Port {
        id: u32,
        own: bool,
    },
}

impl Handle {
    fn file(&mut self) -> Result<(&Path, &mut u64, bool), Error> {
        match self {
            Handle::File { path, pos, write } => Ok((path, pos, *write)),
            Handle::Port { .. } => Err(Error::BadHandle),
        }
    }

    /// Gives back what the handle held.
    fn release(self) {
        match self {
            Handle::Port { id, own: true } => crate::ipc::close(id),
            Handle::Port { id, own: false } => crate::ipc::drop_sender(id),
            Handle::File { .. } => {}
        }
    }
}

/// Which system call interface a process uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Native,
    Linux,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    Exited(i64),
}

struct Process {
    name: String,
    cr3: u64,
    tid: Tid,
    /// Every thread of the process (the first one included).
    threads: Vec<Tid>,
    /// The exit code once one thread ended the whole process, while the
    /// others are still stopping.
    exit_code: Option<i64>,
    handles: Vec<Option<Handle>>,
    heap_next: u64,
    fs: SharedFs,
    state: State,
    kill: bool,
    /// A thread of it is in execve: the others leave (as if stopped, but
    /// the process goes on), and it waits until it is the only one.
    exec_by: Option<Tid>,
    /// A stop or a continue its parent has not collected with wait4 yet
    /// (the wait status: 0x7f | sig << 8, or 0xffff).
    wait_event: Option<u32>,
    /// The app it runs as, in its sandbox (None: a system program).
    app: Option<crate::sandbox::App>,
    /// Files the user chose for it in the file picker (and may it write).
    picked: Vec<(Path, bool)>,
    /// The program file it was started from.
    exe: Path,
    /// The Linux process that made it with fork or vfork, which may wait
    /// for it (None: started by justOS, waited for with [`wait`]).
    parent: Option<u32>,
    /// A vfork child running in its parent's memory until it execs or
    /// ends (the memory is not its own to free).
    shared_vm: bool,
    /// Its parent ended first: no one will wait for it.
    orphan: bool,
    /// The job it belongs to, as a Linux process group in a terminal: the
    /// pid of the program justOS started, which the processes it made
    /// inherit; 0 after `setsid` (a daemon, off the terminal).
    job: u32,
    /// Its Linux process group (setpgid): its own pid at first, inherited
    /// on fork.
    pgid: u32,
    /// Its session: 0 for the terminal's (where justOS starts programs,
    /// none of them leading it, as a shell's children do not), or the pid
    /// of the process that called setsid. Inherited on fork.
    sid: u32,
    /// The name a Linux program gave its first thread (PR_SET_NAME).
    label: Option<String>,
    /// A Linux program (or one a Linux program forked): the sandbox asks
    /// for its devices under the name the desktop gives it.
    linux: bool,
}

/// Where a process's paths start: its current folder and, after a Linux
/// chroot, the folder it was shut into (a Linux path; None: the whole
/// volume), with the folders bind-mounted into its tree. Linux processes
/// made with CLONE_FS share one; a fork gets a copy.
struct FsView {
    cwd: Path,
    root: Option<String>,
    /// Bind mounts: (where, what), both Linux paths of the whole tree.
    binds: Vec<(String, String)>,
}

impl FsView {
    fn copy(&self) -> SharedFs {
        alloc::sync::Arc::new(IrqLock::new(FsView { cwd: self.cwd.clone(), root: self.root.clone(), binds: self.binds.clone() }))
    }
}

type SharedFs = alloc::sync::Arc<IrqLock<FsView>>;

fn new_fs(cwd: Path, root: Option<String>) -> SharedFs {
    alloc::sync::Arc::new(IrqLock::new(FsView { cwd, root, binds: Vec::new() }))
}

/// Set once any process has been shut into a folder or bound one: until
/// then no path needs to be looked at for it.
static CHROOTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

static PROCS: IrqLock<BTreeMap<u32, Process>> = IrqLock::new(BTreeMap::new());
static NEXT_PID: IrqLock<u32> = IrqLock::new(1);
static FOREGROUND: IrqLock<Option<u32>> = IrqLock::new(None);
/// The terminal's foreground process group inside the foreground job, once
/// a program picked one with tcsetpgrp (None: the group of the job's first
/// program).
static TTY_PGRP: IrqLock<Option<u32>> = IrqLock::new(None);
static EXITED: WaitQueue = WaitQueue::new();

/// Programs whose console output is kept (`SPAWN_CAPTURE`): each process
/// to the program that was started that way, its own or an ancestor.
static CAPTURE: IrqLock<BTreeMap<u32, u32>> = IrqLock::new(BTreeMap::new());
/// What those programs wrote, by the program started with the flag: the
/// process that started it (only it reads it) and the bytes not read yet.
static CAPTURED: IrqLock<BTreeMap<u32, (u32, Vec<u8>)>> = IrqLock::new(BTreeMap::new());
/// Processes in a `SPAWN` with `SPAWN_CAPTURE`: the program they start
/// keeps its output from its first instruction.
static CAPTURING: IrqLock<Vec<u32>> = IrqLock::new(Vec::new());
/// The most kept for one program; what comes after is dropped.
const CAPTURE_MAX: usize = 8 << 20;

/// Console output of the current process: kept when it was started with
/// `SPAWN_CAPTURE` (true), else for the caller to show (false).
pub(crate) fn captured(data: &[u8]) -> bool {
    let me = task::current_pid();
    let Some(root) = CAPTURE.lock().get(&me).copied() else {
        return false;
    };
    if let Some((_, kept)) = CAPTURED.lock().get_mut(&root) {
        let room = CAPTURE_MAX.saturating_sub(kept.len());
        kept.extend_from_slice(&data[..data.len().min(room)]);
    }
    true
}

/// Is the current process starting a program whose output is kept (or is
/// its own output kept)? Then a justScript program prints, not opens a window.
fn capturing() -> bool {
    let me = task::current_pid();
    CAPTURING.lock().contains(&me) || CAPTURE.lock().contains_key(&me)
}

/// A new process `child` of the current one: its output goes where its
/// parent's goes.
fn inherit_capture(child: u32) {
    let me = task::current_pid();
    if CAPTURING.lock().contains(&me) {
        CAPTURED.lock().insert(child, (me, Vec::new()));
        CAPTURE.lock().insert(child, child);
        return;
    }
    let mut map = CAPTURE.lock();
    if let Some(root) = map.get(&me).copied() {
        map.insert(child, root);
    }
}

/// Process `pid` has ended: it no longer writes, and what was kept for it
/// of the programs it started is dropped.
fn drop_capture(pid: u32) {
    CAPTURE.lock().remove(&pid);
    CAPTURED.lock().retain(|_, (owner, _)| *owner != pid);
}

pub(crate) fn fs_error(e: fs::Error) -> Error {
    match e {
        fs::Error::NotFound => Error::NotFound,
        fs::Error::Exists => Error::Exists,
        fs::Error::NotDir => Error::NotDir,
        fs::Error::IsDir => Error::IsDir,
        fs::Error::NotEmpty => Error::NotEmpty,
        fs::Error::NoSpace | fs::Error::NoNodes | fs::Error::TooFragmented => Error::NoSpace,
        fs::Error::NameTooLong | fs::Error::InvalidName => Error::InvalidName,
        fs::Error::ReadOnly => Error::ReadOnly,
        fs::Error::Corrupt | fs::Error::Io => Error::Io,
        fs::Error::Loop => Error::NotFound,
    }
}

/// Where a program name points: `edit` -> `sys:/apps/edit.app`, else
/// `edit.exe` there (Windows), `edit.apk` (Android) or `edit` (Linux);
/// paths are taken as they are.
pub fn find_program(name: &str, cwd: &Path) -> Option<Path> {
    let lower = name.to_ascii_lowercase();
    if name.contains(':') || name.contains('/') || lower.ends_with(".app") || lower.ends_with(".exe") || is_android(name) || is_script(name)
    {
        let p = Path::parse(name, cwd).ok()?;
        return fs::stat(&p).ok().filter(|s| s.kind == justfs::Kind::File).map(|_| p);
    }
    [".app", ".exe", ".apk", ""].iter().find_map(|ext| {
        let p = fs::abs(&alloc::format!("sys:/apps/{lower}{ext}")).ok()?;
        fs::stat(&p).ok().filter(|s| s.kind == justfs::Kind::File).map(|_| p)
    })
}

/// The folders of Debian's PATH, where the programs of Debian packages are
/// (those of the system and those installed later with dpkg).
const LINUX_PATH: [&str; 4] = ["sys:/usr/local/bin", "sys:/usr/bin", "sys:/usr/sbin", "sys:/usr/games"];

/// A Linux program by its name, in Debian's PATH (`hello` ->
/// `sys:/usr/bin/hello`). The shell looks here last, after its own
/// commands and the programs in `sys:/apps`.
pub fn find_linux_program(name: &str) -> Option<Path> {
    if name.is_empty() || name.contains([':', '/']) {
        return None;
    }
    LINUX_PATH.iter().find_map(|dir| {
        let p = fs::abs(&alloc::format!("{dir}/{name}")).ok()?;
        fs::stat(&p).ok().filter(|s| s.kind == justfs::Kind::File).map(|_| p)
    })
}

/// Android apps and Java programs in DEX form, which `dalvik` runs.
fn is_android(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".apk") || lower.ends_with(".dex") || lower.ends_with(".jar")
}

/// justScript programs: sources (`.as`, the old `.arcs`), packages (`.arc`,
/// or a file that starts with `ARC\0`) and projects the Negozio installed
/// (`.asp`, a zip), which `justscript` runs.
pub fn is_script(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".as") || lower.ends_with(".arcs") || lower.ends_with(".arc") || lower.ends_with(".asp")
}

/// The program that runs justScript programs (system/apps/justscript).
pub const SCRIPT_RUNNER: &str = "sys:/apps/justscript.app";
const WINDOWS_RUNNER: &str = "sys:/apps/winrun.app";
const ANDROID_RUNNER: &str = "sys:/apps/dalvik.app";
/// The Android Translation Layer, once the store has installed it: real
/// Android apps (layouts, resources, native code) open with it in place of
/// `dalvik` (tools/linux/atl.sh, tools/linux/atl/atl-run.c).
const ATL_RUNNER: &str = "sys:/opt/android/atl-run";

struct Start {
    image: Vec<u8>,
    args: String,
    kind: Kind,
    /// The program file (Linux programs see it as /proc/self/exe).
    exe: String,
    /// Variables for this program alone ("NAME=value"; "NAME=" takes a
    /// default away), see [`spawn_env`].
    env: Vec<String>,
}

/// A path as one argument, quoted if it has spaces.
fn quoted(path: &Path) -> String {
    let file = alloc::format!("{path}");
    if file.contains(char::is_whitespace) {
        alloc::format!("\"{file}\"")
    } else {
        file
    }
}

/// The app a new program runs as: its own, if it is an installed app;
/// else the app of the program starting it, so an app cannot leave its
/// sandbox by starting another program. An app starts in its own folder.
fn app_for(path: &Path, cwd: Path) -> (Option<crate::sandbox::App>, Path) {
    if let Some(app) = crate::sandbox::for_program(path) {
        let home = crate::sandbox::prepare(&app).unwrap_or(cwd);
        return (Some(app), home);
    }
    (current_app(), cwd)
}

/// Starts a program. Returns its process id.
pub fn spawn(path: &Path, args: &str, cwd: Path) -> Result<u32, Error> {
    spawn_env(path, args, cwd, Vec::new())
}

/// Starts a program with variables of its own in its environment (a Linux
/// program; "NAME=value" sets one, "NAME=" leaves a default out). The
/// programs it starts get them too. Returns its process id.
pub fn spawn_env(path: &Path, args: &str, cwd: Path, env: Vec<String>) -> Result<u32, Error> {
    spawn_with(path, args, cwd, env, false)
}

/// [`spawn_env`] for a program the person starts from the desktop: a Linux
/// program runs as a user, not as root ([`crate::linux::ns::as_user`]).
pub fn spawn_desktop(path: &Path, args: &str, cwd: Path, mut env: Vec<String>) -> Result<u32, Error> {
    // The user's name, as /etc/passwd has it, unless the program sets its own.
    for (name, value) in [("USER", "user"), ("LOGNAME", "user")] {
        if !env.iter().any(|v| v.split_once('=').map(|(n, _)| n) == Some(name)) {
            env.push(alloc::format!("{name}={value}"));
        }
    }
    spawn_with(path, args, cwd, env, true)
}

fn spawn_with(path: &Path, args: &str, cwd: Path, env: Vec<String>, as_user: bool) -> Result<u32, Error> {
    // One level, as Linux: an interpreter that is a script itself is not
    // followed further.
    match script(path, args)? {
        Some((interpreter, args)) => spawn_file(&interpreter, &args, cwd, env, as_user),
        None => spawn_file(path, args, cwd, env, as_user),
    }
}

fn spawn_file(path: &Path, args: &str, cwd: Path, env: Vec<String>, as_user: bool) -> Result<u32, Error> {
    let name = path.name();
    let (app, cwd) = app_for(path, cwd);
    let mut magic = [0u8; 4];
    fs::read_at(path, 0, &mut magic).map_err(fs_error)?;
    if name.to_ascii_lowercase().ends_with(".apk") {
        if let Some(atl) = fs::abs(ATL_RUNNER).ok().filter(|p| fs::exists(p)) {
            // `atl-run <app.apk> <args>`, a Linux program, under the app's name.
            let image = fs::read_file(&atl).map_err(fs_error)?;
            let shown = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            let file = crate::linux::show_path(path);
            let file = if file.contains(char::is_whitespace) { alloc::format!("\"{file}\"") } else { file };
            return start(image, String::from(shown), &alloc::format!("{file} {args}"), cwd, Kind::Linux, &atl, app, env, as_user);
        }
    }
    let runner = if magic[..2] == *b"MZ" {
        Some(WINDOWS_RUNNER)
    } else if magic == *b"dex\n" || is_android(name) {
        Some(ANDROID_RUNNER)
    } else if magic == *b"ARC\0" || is_script(name) {
        Some(SCRIPT_RUNNER)
    } else {
        None
    };
    if let Some(runner) = runner {
        // `winrun <file> <args>` or `dalvik <file> <args>`, under the
        // program's own name. A justScript program started this way (from
        // the desktop or Files) has no terminal: `justscript --window`
        // writes what it prints in a window of its own (the shell runs it
        // with [`run_script_foreground`]).
        let runner = fs::abs(runner).map_err(fs_error)?;
        let image = fs::read_file(&runner).map_err(fs_error)?;
        let shown = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let flag = if runner.name() == "justscript.app" && !capturing() { "--window " } else { "" };
        return start(image, String::from(shown), &alloc::format!("{flag}{} {args}", quoted(path)), cwd, Kind::Native, path, app, env, as_user);
    }
    let image = fs::read_file(path).map_err(fs_error)?;
    let kind = if name.to_ascii_lowercase().ends_with(".app") { Kind::Native } else { Kind::Linux };
    let shown = if kind == Kind::Native { &name[..name.len() - 4] } else { name };
    start(image, String::from(shown), args, cwd, kind, path, app, env, as_user)
}

/// A script that starts with `#!` (Debian's packages bring many, in Perl,
/// Python or sh: cowsay, for one) runs as Linux does it: its interpreter,
/// with the optional argument of that line, then the script's own Linux
/// path, then the arguments. The interpreter is looked up on the script's
/// volume. None for anything else.
fn script(path: &Path, args: &str) -> Result<Option<(Path, String)>, Error> {
    let mut head = [0u8; 256];
    let n = fs::read_at(path, 0, &mut head).map_err(fs_error)?;
    if n < 3 || head[..2] != *b"#!" {
        return Ok(None);
    }
    let line = head[2..n].split(|&b| b == b'\n').next().unwrap_or_default();
    let line = core::str::from_utf8(line).map_err(|_| Error::BadProgram)?.trim();
    let (interpreter, extra) = line.split_once(char::is_whitespace).map_or((line, ""), |(i, a)| (i, a.trim()));
    if !interpreter.starts_with('/') {
        return Err(Error::BadProgram);
    }
    let program = Path::parse(interpreter, &Path::root(&path.volume)).map_err(fs_error)?;
    let inner = crate::linux::show_path(path);
    let file = if inner.contains(char::is_whitespace) { alloc::format!("\"{inner}\"") } else { inner };
    let mut all = String::new();
    for part in [extra, &file, args] {
        if !part.is_empty() {
            all.push_str(if all.is_empty() { "" } else { " " });
            all.push_str(part);
        }
    }
    Ok(Some((program, all)))
}

#[allow(clippy::too_many_arguments)]
fn start(
    image: Vec<u8>,
    name: String,
    args: &str,
    cwd: Path,
    kind: Kind,
    exe: &Path,
    app: Option<crate::sandbox::App>,
    env: Vec<String>,
    as_user: bool,
) -> Result<u32, Error> {
    if image.len() < 64 || &image[..4] != b"\x7fELF" {
        return Err(Error::BadProgram);
    }
    let cr3 = paging::new_address_space().ok_or(Error::NoMemory)?;
    let pid = next_pid();
    PROCS.lock().insert(
        pid,
        Process {
            name: name.clone(),
            cr3,
            tid: 0,
            threads: Vec::new(),
            exit_code: None,
            handles: Vec::new(),
            heap_next: sys::USER_HEAP_BASE,
            fs: new_fs(cwd, None),
            state: State::Running,
            kill: false,
            exec_by: None,
            wait_event: None,
            app,
            picked: Vec::new(),
            exe: exe.clone(),
            parent: None,
            shared_vm: false,
            orphan: false,
            job: pid,
            pgid: pid,
            sid: 0,
            label: None,
            linux: kind == Kind::Linux,
        },
    );
    inherit_capture(pid);
    let start = Box::into_raw(Box::new(Start { image, args: String::from(args), kind, exe: alloc::format!("{exe}"), env }));
    match task::spawn_suspended(&name, user_start, start as *mut c_void, cr3, pid) {
        Some(tid) => {
            if let Some(p) = PROCS.lock().get_mut(&pid) {
                p.tid = tid;
                p.threads.push(tid);
            }
            if as_user && kind == Kind::Linux {
                crate::linux::ns::as_user(pid);
            }
            task::wake_new(tid);
            Ok(pid)
        }
        None => {
            // SAFETY: the thread was not created; take the box back.
            drop(unsafe { Box::from_raw(start) });
            PROCS.lock().remove(&pid);
            paging::free_address_space(cr3);
            Err(Error::NoMemory)
        }
    }
}

fn next_pid() -> u32 {
    let mut n = NEXT_PID.lock();
    let pid = *n;
    *n += 1;
    pid
}

/// fork and vfork: a new process whose first thread resumes user mode with
/// the registers of `child` (the caller's, with the return value and stack
/// set). It gets a copy of the caller's memory, or, with `share_vm`, the
/// caller's memory itself until it execs or ends (the caller then waits in
/// [`wait_vfork`]). With `share_fs` (CLONE_FS) the two share their current
/// folder and chroot folder, else the child gets a copy. Returns the
/// child's pid and thread, created suspended: wake it with
/// [`task::wake_new`] once its Linux state is set up.
pub(crate) fn fork(child: TrapFrame, fs: u64, share_vm: bool, share_fs: bool) -> Result<(u32, Tid), Error> {
    let me = task::current_pid();
    let (name, cr3, view, app, picked, exe, heap_next, job, pgid, sid) = {
        let procs = PROCS.lock();
        let p = procs.get(&me).ok_or(Error::Unknown)?;
        (p.name.clone(), p.cr3, p.fs.clone(), p.app.clone(), p.picked.clone(), p.exe.clone(), p.heap_next, p.job, p.pgid, p.sid)
    };
    let view = if share_fs {
        view
    } else {
        let v = view.lock();
        v.copy()
    };
    let child_cr3 = if share_vm { cr3 } else { paging::copy_address_space(cr3).ok_or(Error::NoMemory)? };
    let pid = next_pid();
    PROCS.lock().insert(
        pid,
        Process {
            name: name.clone(),
            cr3: child_cr3,
            tid: 0,
            threads: Vec::new(),
            exit_code: None,
            handles: Vec::new(),
            heap_next,
            fs: view,
            state: State::Running,
            kill: false,
            exec_by: None,
            wait_event: None,
            app,
            picked,
            exe,
            parent: Some(me),
            shared_vm: share_vm,
            orphan: false,
            job,
            pgid,
            sid,
            label: None,
            // Only Linux programs fork.
            linux: true,
        },
    );
    inherit_capture(pid);
    let arg = Box::into_raw(Box::new(ThreadStart { frame: child, fs, segs: own_segments(), fpu: own_fpu() }));
    match task::spawn_suspended(&name, thread_start, arg as *mut c_void, child_cr3, pid) {
        Some(tid) => {
            if let Some(p) = PROCS.lock().get_mut(&pid) {
                p.tid = tid;
                p.threads.push(tid);
            }
            Ok((pid, tid))
        }
        None => {
            // SAFETY: not handed to any thread; take it back.
            drop(unsafe { Box::from_raw(arg) });
            PROCS.lock().remove(&pid);
            if !share_vm {
                paging::free_address_space(child_cr3);
            }
            Err(Error::NoMemory)
        }
    }
}

/// The parent of a vfork child: waits until the child execs or ends.
pub(crate) fn wait_vfork(child: u32) {
    EXITED.wait_for(|| match PROCS.lock().get(&child) {
        Some(p) if p.shared_vm && p.state == State::Running => None,
        _ => Some(()),
    });
}

/// Writes `data` at `addr` in another process's memory (fork's
/// CLONE_CHILD_SETTID). Pages it never touched are left alone.
pub(crate) fn write_in(pid: u32, addr: u64, data: &[u8]) {
    let procs = PROCS.lock();
    let Some(cr3) = procs.get(&pid).map(|p| p.cr3).filter(|&c| c != 0) else { return };
    for (i, b) in data.iter().enumerate() {
        let Some(at) = addr.checked_add(i as u64) else { return };
        if at >= USER_TOP {
            return;
        }
        // A page fork left to both processes gets copied first; a file's
        // page that the child still shares is left alone (unlikely there).
        if paging::entry_in(cr3, at).is_some_and(|e| e & paging::WRITE == 0) && paging::unshare_in(cr3, at & !(PAGE_SIZE - 1)) != Some(true)
        {
            continue;
        }
        if let Some(phys) = paging::translate_in(cr3, at) {
            // SAFETY: a user page of that process, reached through the
            // direct map.
            unsafe { *(mem::phys_to_virt(phys) as *mut u8) = *b };
        }
    }
}

/// Is the calling thread its process's only one (as execve needs)?
pub(crate) fn only_thread() -> bool {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).is_some_and(|p| p.threads.len() <= 1)
}

/// execve from a process with several threads: the others end, wherever
/// they are (in user mode at the next timer tick, in a blocking call as
/// they leave it, as when the process is stopped, see [`kill_requested`]),
/// and the caller, once alone, becomes the process's main thread, as on
/// Linux. Err if the process is being stopped meanwhile, or another thread
/// got to execve first: the caller then ends as its syscall returns.
pub(crate) fn end_other_threads() -> Result<(), Error> {
    let pid = task::current_pid();
    let me = task::current_tid();
    {
        let mut procs = PROCS.lock();
        let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
        if p.kill || p.exec_by.is_some_and(|t| t != me) {
            return Err(Error::Cancelled);
        }
        p.exec_by = Some(me);
    }
    task::wake_process(pid);
    EXITED.notify_all();
    let r = EXITED.wait_for(|| {
        let procs = PROCS.lock();
        let p = procs.get(&pid)?;
        if p.kill {
            return Some(Err(Error::Cancelled));
        }
        (p.threads.iter().all(|&t| t == me)).then_some(Ok(()))
    });
    let was_main = {
        let mut procs = PROCS.lock();
        let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
        p.exec_by = None;
        let was_main = p.tid == me;
        if r.is_ok() {
            p.tid = me;
        }
        was_main
    };
    if r.is_ok() && !was_main {
        crate::linux::thread::became_main(me);
    }
    r
}

/// Is the calling thread one that has to leave because another one of its
/// process is in execve?
fn leaving_for_exec(p: &Process, me: Tid) -> bool {
    p.exec_by.is_some_and(|t| t != me)
}

/// The threads of the calling process.
pub(crate) fn threads() -> Vec<Tid> {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).map(|p| p.threads.clone()).unwrap_or_default()
}

/// execve: the calling process gets a fresh, empty address space and the
/// new program's name. The old memory is freed (or, for a vfork child,
/// left to the parent, which stops waiting). The caller loads the program.
pub(crate) fn exec_address_space(name: &str, exe: &Path) -> Result<(), Error> {
    let pid = task::current_pid();
    let new = paging::new_address_space().ok_or(Error::NoMemory)?;
    let (old, shared) = {
        let mut procs = PROCS.lock();
        let Some(p) = procs.get_mut(&pid) else {
            paging::free_address_space(new);
            return Err(Error::Unknown);
        };
        p.name = String::from(name);
        p.label = None;
        p.exe = exe.clone();
        (core::mem::replace(&mut p.cr3, new), core::mem::replace(&mut p.shared_vm, false))
    };
    task::enter_address_space(new);
    if shared {
        EXITED.notify_all();
    } else {
        paging::free_address_space(old);
    }
    Ok(())
}

/// Starts the program just loaded by exec: user mode at `entry` with the
/// stack at `rsp` and every other register cleared.
pub(crate) fn start_loaded(entry: u64, rsp: u64) -> ! {
    // A new program has none of the old one's segments.
    let on = cpu::irq_save();
    gdt::set_segments(&gdt::Segments::default());
    let (_, gs) = crate::arch::syscall::user_bases();
    crate::arch::syscall::set_user_bases(0, gs);
    cpu::irq_restore(on);
    // Nor its FPU state: as on Linux, execve starts from the initial one
    // (FCW 0x037F, MXCSR 0x1F80, the vector registers cleared).
    let init = cpu::FpuArea::new();
    // SAFETY: an aligned initial image of our own.
    unsafe { cpu::fpu_restore(init.as_ptr()) };
    drop(init);
    // SAFETY: the program was just loaded into this address space.
    unsafe { enter_user(entry, rsp, 0, 0) }
}

/// The Linux parent of the calling process (1, as for an orphan, if none).
pub(crate) fn parent_pid() -> u32 {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).and_then(|p| p.parent).unwrap_or(1)
}

/// What /proc shows of a running process: its name, its parent (as
/// [`parent_pid`] says) and how many threads it has.
/// A Linux program named its thread `tid`: when that is the process's
/// first thread, that is the name the activity monitor shows ("notepad.exe"
/// for Wine's processes instead of "wine64"). The program's own name stays
/// what the system goes by.
pub(crate) fn rename_if_first(tid: Tid, name: &str) {
    if let Some(p) = PROCS.lock().get_mut(&task::current_pid()) {
        if p.tid == tid && !name.is_empty() {
            p.label = Some(String::from(name));
        }
    }
}

pub(crate) fn proc_info(pid: u32) -> Option<(String, u32, usize)> {
    PROCS.lock().get(&pid).filter(|p| p.state == State::Running).map(|p| (p.name.clone(), p.parent.unwrap_or(1), p.threads.len()))
}

/// wait4: a child of the calling process that has ended (`want`: that one,
/// or any), removed from the table with its exit code. Ok(None) with
/// `nohang` when children are still running; Err(NotFound) if there are
/// none; Err(Cancelled) if the caller is being stopped.
/// What wait_child found.
pub(crate) enum Waited {
    /// The child ended with this code (and is gone).
    Exited(i64),
    /// It stopped or went on: this wait status.
    Job(u32),
}

/// A Linux child stopped or went on (`status` as wait4 reports it): its
/// parent, which can now collect it.
pub(crate) fn job_event(pid: u32, status: u32) -> Option<u32> {
    let parent = {
        let mut procs = PROCS.lock();
        let p = procs.get_mut(&pid)?;
        p.wait_event = Some(status);
        p.parent
    };
    EXITED.notify_all();
    parent
}

/// waitid's option to look at a child without taking it.
pub(crate) const WNOWAIT: u32 = 0x0100_0000;

/// Waits for a child of the calling process to end, or (with `jobs`: 2
/// for stops, 8 for continues, as wait4's WUNTRACED and WCONTINUED) to
/// stop or go on.
pub(crate) fn wait_child(want: Option<u32>, nohang: bool, jobs: u32, stop: impl Fn() -> bool) -> Result<Option<(u32, Waited)>, Error> {
    let me = task::current_pid();
    EXITED.wait_for(|| {
        let mut procs = PROCS.lock();
        let tid = task::current_tid();
        if procs.get(&me).is_some_and(|p| p.kill || leaving_for_exec(p, tid)) {
            return Some(Err(Error::Cancelled));
        }
        let mut any = false;
        let mut ended = None;
        for (&id, p) in procs.iter() {
            if p.parent != Some(me) || want.is_some_and(|w| w != id) {
                continue;
            }
            any = true;
            if let State::Exited(code) = p.state {
                ended = Some((id, Waited::Exited(code)));
                break;
            }
            let wanted = |s: u32| if s == 0xffff { jobs & 8 != 0 } else { jobs & 2 != 0 };
            if let Some(s) = p.wait_event.filter(|&s| wanted(s)) {
                ended = Some((id, Waited::Job(s)));
                break;
            }
        }
        match ended {
            Some((id, Waited::Exited(code))) => {
                if jobs & WNOWAIT == 0 {
                    procs.remove(&id);
                }
                Some(Ok(Some((id, Waited::Exited(code)))))
            }
            Some((id, Waited::Job(s))) => {
                if let Some(p) = procs.get_mut(&id).filter(|_| jobs & WNOWAIT == 0) {
                    p.wait_event = None;
                }
                Some(Ok(Some((id, Waited::Job(s)))))
            }
            None if !any => Some(Err(Error::NotFound)),
            None if nohang => Some(Ok(None)),
            None => {
                // A signal for the caller (it was woken by `wake_waiters`):
                // as on Linux, only once no child is ready (the SIGCHLD of
                // the child it then finds must not hide it).
                drop(procs);
                stop().then_some(Err(Error::Cancelled))
            }
        }
    })
}

/// A process ended: its ended children go (no one will wait for them now),
/// its running ones become orphans, and it goes too if its own parent is
/// no longer there to wait for it, or will not (`reap`).
fn settle(pid: u32, reap: bool) {
    let mut procs = PROCS.lock();
    let mut released = Vec::new();
    let children: Vec<u32> = procs.iter().filter(|(_, p)| p.parent == Some(pid)).map(|(&id, _)| id).collect();
    for id in children {
        if procs.get(&id).is_some_and(|p| matches!(p.state, State::Exited(_))) {
            procs.remove(&id);
            released.push(id);
        } else if let Some(p) = procs.get_mut(&id) {
            p.parent = None;
            p.orphan = true;
        }
    }
    let gone = reap
        || procs.get(&pid).is_some_and(|p| {
            // Nobody waits for an orphan: it goes as soon as it ends.
            p.orphan || p.parent.is_some_and(|parent| !procs.get(&parent).is_some_and(|q| q.state == State::Running))
        });
    if gone {
        procs.remove(&pid);
        released.push(pid);
    }
    drop(procs);
    for id in released {
        crate::linux::released(id);
    }
}

/// Maps `pages` fresh user pages at `virt` in the running address space.
pub(crate) fn map_user(virt: u64, pages: u64) -> Option<()> {
    let bytes = pages.checked_mul(PAGE_SIZE)?;
    let end = virt.checked_add(bytes)?;
    if virt == 0 || end > USER_TOP {
        return None;
    }
    let cr3 = cpu::read_cr3();
    for i in 0..pages {
        let Some(phys) = frame::alloc() else {
            for j in 0..i {
                if let Some(p) = paging::unmap_in(cr3, virt + j * PAGE_SIZE) {
                    frame::free(p);
                }
            }
            return None;
        };
        if paging::map_in(cr3, virt + i * PAGE_SIZE, phys, paging::USER | paging::WRITE).is_none() {
            frame::free(phys);
            for j in 0..i {
                if let Some(p) = paging::unmap_in(cr3, virt + j * PAGE_SIZE) {
                    frame::free(p);
                }
            }
            return None;
        }
    }
    Some(())
}

/// First code of every process thread (already in the new address space).
unsafe extern "C" fn user_start(arg: *mut c_void) {
    // SAFETY: the Box leaked by spawn, used once.
    let start = unsafe { Box::from_raw(arg as *mut Start) };
    let (entry, rsp, rdi, rsi) = match start.kind {
        Kind::Native => native_image(&start),
        Kind::Linux => match crate::linux::load(&start.image, &current_name(), &start.args, &start.exe, &start.env) {
            Ok((entry, rsp)) => (entry, rsp, 0, 0),
            Err(e) => {
                crate::println!("\x1b[91m{}: {}\x1b[0m", current_name(), e.as_str());
                terminate(-(e as i64));
            }
        },
    };
    drop(start);
    // SAFETY: the entry point and stack were just set up in this address space.
    unsafe { enter_user(entry, rsp, rdi, rsi) }
}

/// Loads a justOS program; returns its entry, stack and the two arguments
/// of its entry function (the argument text and its length).
fn native_image(start: &Start) -> (u64, u64, u64, u64) {
    let loaded = crate::driver::elf::load_with(&start.image, |pages| map_user(sys::USER_BASE, pages).map(|_| sys::USER_BASE), |_| {});
    let image = match loaded {
        Ok(i) => i,
        Err(e) => {
            crate::println!("\x1b[91m{}: {e}\x1b[0m", current_name());
            terminate(-(Error::BadProgram as i64));
        }
    };
    let stack_bottom = sys::USER_STACK_TOP - STACK_PAGES * PAGE_SIZE;
    if map_user(stack_bottom, STACK_PAGES).is_none() {
        terminate(-(Error::NoMemory as i64));
    }
    // Arguments at the top of the stack.
    let args = start.args.as_bytes();
    let args_at = (sys::USER_STACK_TOP - args.len() as u64 - 1) & !15;
    // SAFETY: the stack pages were just mapped in this address space.
    unsafe { core::ptr::copy_nonoverlapping(args.as_ptr(), args_at as *mut u8, args.len()) };
    let rsp = args_at - 8; // as if called: rsp % 16 == 8 at entry
    (image.entry, rsp, args_at, args.len() as u64)
}

/// Jumps to ring 3, with every other register cleared.
///
/// # Safety
/// `entry` and `rsp` must be mapped user memory of the running address space.
pub(crate) unsafe fn enter_user(entry: u64, rsp: u64, rdi: u64, rsi: u64) -> ! {
    // SAFETY: guaranteed by the caller. `swapgs` makes the thread's user GS
    // base active, as the return path of a trap would.
    unsafe {
        core::arch::asm!(
            "cli",
            "swapgs",
            "push {ss}",
            "push {rsp}",
            "push 0x202",
            "push {cs}",
            "push {rip}",
            "xor eax, eax",
            "xor ebx, ebx",
            "xor ecx, ecx",
            "xor edx, edx",
            "xor ebp, ebp",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "xor r10d, r10d",
            "xor r11d, r11d",
            "xor r12d, r12d",
            "xor r13d, r13d",
            "xor r14d, r14d",
            "xor r15d, r15d",
            "iretq",
            ss = in(reg) gdt::USER_DATA as u64,
            rsp = in(reg) rsp,
            cs = in(reg) gdt::USER_CODE as u64,
            rip = in(reg) entry,
            in("rdi") rdi,
            in("rsi") rsi,
            options(noreturn)
        );
    }
}

/// The name of process `pid` ("" when there is none).
pub(crate) fn name_of(pid: u32) -> String {
    PROCS.lock().get(&pid).map(|p| p.name.clone()).unwrap_or_default()
}

pub(crate) fn current_name() -> String {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).map(|p| p.name.clone()).unwrap_or_default()
}

/// Whether the calling process runs a justScript program (its file is the
/// program, run by [`SCRIPT_RUNNER`]).
pub(crate) fn current_is_script() -> bool {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).is_some_and(|p| is_script(p.exe.name()))
}

/// Ends the calling process. With other threads still running, they are
/// told to stop; the last one out frees the address space.
pub(crate) fn terminate(code: i64) -> ! {
    let pid = task::current_pid();
    let me = task::current_tid();
    let mut handles = Vec::new();
    // Another thread is in execve: only this one ends.
    let for_exec = {
        let mut procs = PROCS.lock();
        match procs.get_mut(&pid) {
            Some(p) if !p.kill && leaving_for_exec(p, me) => {
                let was_main = p.tid == me;
                p.threads.retain(|&t| t != me);
                Some(was_main)
            }
            _ => None,
        }
    };
    if let Some(was_main) = for_exec {
        crate::linux::thread::left_for_exec(me, was_main);
        EXITED.notify_all();
        task::exit();
    }
    let last = {
        let mut procs = PROCS.lock();
        match procs.get_mut(&pid) {
            Some(p) => {
                let code = *p.exit_code.get_or_insert(code);
                p.threads.retain(|&t| t != me);
                if p.threads.is_empty() {
                    p.state = State::Exited(code);
                    handles = core::mem::take(&mut p.handles);
                    let cr3 = core::mem::replace(&mut p.cr3, 0);
                    // A vfork child's memory is its parent's.
                    Some(if core::mem::replace(&mut p.shared_vm, false) { 0 } else { cr3 })
                } else {
                    p.kill = true;
                    None
                }
            }
            None => Some(0),
        }
    };
    match last {
        Some(cr3) => {
            for h in handles.into_iter().flatten() {
                h.release();
            }
            // Ports made by the kernel on the process's behalf, too.
            for id in crate::ipc::owned_by(pid) {
                crate::ipc::close(id);
            }
            teardown(pid, cr3)
        }
        None => {
            // The others stop as they leave their blocking calls.
            task::wake_process(pid);
            task::exit()
        }
    }
}

/// The calling thread ends; the process goes on if it has others.
pub(crate) fn exit_thread(code: i64) -> ! {
    let pid = task::current_pid();
    let me = task::current_tid();
    let last = {
        let mut procs = PROCS.lock();
        match procs.get_mut(&pid) {
            Some(p) => {
                p.threads.retain(|&t| t != me);
                p.threads.is_empty()
            }
            None => true,
        }
    };
    if last {
        terminate(code);
    }
    // A thread in execve may be waiting for this one.
    EXITED.notify_all();
    task::exit()
}

fn teardown(pid: u32, cr3: u64) -> ! {
    cpu::disable_irq();
    // Descriptors (sockets, pipes) are closed before the memory goes.
    cpu::enable_irq();
    HTTP_LEFT.lock().retain(|(p, _)| *p != pid);
    crate::linux::forget(pid);
    crate::linux::signal::forget_stopped(pid);
    cpu::disable_irq();
    if cr3 != 0 {
        task::leave_address_space();
        paging::free_address_space(cr3);
    }
    crate::gui::window::process_ended(pid);
    // A Linux parent hears of it (SIGCHLD), and may have said not to wait.
    let ended = PROCS.lock().get(&pid).and_then(|p| match p.state {
        State::Exited(code) => p.parent.map(|parent| (parent, code)),
        State::Running => None,
    });
    let reap = ended.is_some_and(|(parent, code)| crate::linux::signal::child_ended(parent, pid, code));
    drop_capture(pid);
    settle(pid, reap);
    EXITED.notify_all();
    // Those who wait on a pidfd.
    crate::linux::signal::SIGNALS.notify_all();
    task::exit();
}

/// Whether there is a process `pid`, running or ended and not waited for.
pub(crate) fn known(pid: u32) -> bool {
    PROCS.lock().contains_key(&pid)
}

/// The first thread of the calling process.
pub(crate) fn main_thread() -> Option<Tid> {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).map(|p| p.tid)
}

struct ThreadStart {
    frame: TrapFrame,
    fs: u64,
    /// The segments of the thread that made it, which it starts with.
    segs: gdt::Segments,
    /// Its x87/SSE/AVX state, likewise: as on Linux, a new thread or
    /// process keeps the rounding mode and the rest of MXCSR and the x87
    /// control word (POSIX: the floating-point environment is inherited).
    fpu: cpu::FpuArea,
}

/// The calling thread's segments, for the thread or process it makes.
fn own_segments() -> gdt::Segments {
    let on = cpu::irq_save();
    let s = gdt::segments();
    cpu::irq_restore(on);
    s
}

/// The calling thread's FPU state, for the thread or process it makes.
fn own_fpu() -> cpu::FpuArea {
    let mut a = cpu::FpuArea::new();
    // SAFETY: our own aligned area of fpu_size bytes, written only here
    // (so no XSAVEOPT). In a system call the FPU holds the caller's user
    // state: the kernel is soft-float, and a switch in between saves and
    // loads it whole.
    unsafe { cpu::fpu_save(a.as_mut_ptr(), false) };
    a
}

/// Starts another thread in the calling process, resuming user mode with
/// the registers of `frame` (a copy of the parent's, as `clone` makes it).
/// The thread is created suspended: wake it with [`task::wake_new`].
pub(crate) fn spawn_thread(frame: TrapFrame, fs: u64) -> Result<Tid, Error> {
    let pid = task::current_pid();
    let (cr3, name) = {
        let procs = PROCS.lock();
        let p = procs.get(&pid).ok_or(Error::Unknown)?;
        if p.kill || p.exec_by.is_some() {
            return Err(Error::Unknown);
        }
        (p.cr3, p.name.clone())
    };
    if PROCS.lock().get(&pid).map_or(0, |p| p.threads.len()) >= 512 {
        return Err(Error::NoMemory);
    }
    let arg = Box::into_raw(Box::new(ThreadStart { frame, fs, segs: own_segments(), fpu: own_fpu() }));
    match task::spawn_suspended(&name, thread_start, arg as *mut c_void, cr3, pid) {
        Some(tid) => {
            if let Some(p) = PROCS.lock().get_mut(&pid) {
                p.threads.push(tid);
            }
            Ok(tid)
        }
        None => {
            // SAFETY: not handed to any thread; take it back.
            drop(unsafe { Box::from_raw(arg) });
            Err(Error::NoMemory)
        }
    }
}

unsafe extern "C" fn thread_start(arg: *mut c_void) {
    // SAFETY: the Box leaked by spawn_thread, used once.
    let start = unsafe { Box::from_raw(arg as *mut ThreadStart) };
    let frame = start.frame;
    let on = cpu::irq_save();
    gdt::set_segments(&start.segs);
    let (_, gs) = crate::arch::syscall::user_bases();
    crate::arch::syscall::set_user_bases(start.fs, gs);
    cpu::irq_restore(on);
    // SAFETY: an aligned image fpu_save wrote on this processor model.
    unsafe { cpu::fpu_restore(start.fpu.as_ptr()) };
    drop(start);
    // SAFETY: the frame holds user-mode registers of this address space.
    unsafe { resume_user(&frame) }
}

/// Returns to user mode with every register from `frame`, through the
/// common trap return path.
///
/// # Safety
/// `frame` must describe user code and stack of the running address space.
unsafe fn resume_user(frame: &TrapFrame) -> ! {
    let mut f = *frame;
    f.cs = gdt::USER_CODE as u64;
    f.ss = gdt::USER_DATA as u64;
    f.rflags |= 0x200;
    extern "C" {
        fn trap_return();
    }
    // SAFETY: `f` lives on this kernel stack; with interrupts off, rsp is
    // pointed at it and trap_return pops it and leaves with iretq.
    unsafe {
        core::arch::asm!(
            "cli",
            "mov rsp, {f}",
            "jmp {ret}",
            f = in(reg) &f as *const TrapFrame,
            ret = sym trap_return,
            options(noreturn)
        );
    }
}

// ----------------------------------------------------------------------------
// Process control for the shell

/// Waits for a process to end and returns its exit code.
pub fn wait(pid: u32) -> Option<i64> {
    let code = EXITED.wait_for(|| match PROCS.lock().get(&pid) {
        Some(p) => match p.state {
            State::Exited(c) => Some(Some(c)),
            State::Running => None,
        },
        None => Some(None),
    });
    PROCS.lock().remove(&pid);
    crate::linux::released(pid);
    code
}

/// How a program run in the foreground gave the terminal back.
pub enum Ran {
    /// It ended with this code.
    Ended(i64),
    /// Ctrl+Z (or a stop signal) stopped it: `fg` brings it back.
    Stopped(u32),
}

/// Waits for program `pid` in the foreground (it reads the keyboard, Ctrl+C
/// and Ctrl+Z reach it) until it ends or stops.
pub fn wait_foreground(pid: u32) -> Ran {
    *TTY_PGRP.lock() = None;
    *FOREGROUND.lock() = Some(pid);
    let ran = EXITED.wait_for(|| match PROCS.lock().get(&pid) {
        Some(p) => match p.state {
            State::Exited(c) => Some(Ran::Ended(c)),
            State::Running if crate::linux::signal::is_stopped(pid) => Some(Ran::Stopped(pid)),
            State::Running => None,
        },
        None => Some(Ran::Ended(-1)),
    });
    *FOREGROUND.lock() = None;
    *TTY_PGRP.lock() = None;
    if let Ran::Ended(_) = ran {
        PROCS.lock().remove(&pid);
        crate::linux::released(pid);
    }
    ran
}

/// Runs a program in the foreground: Ctrl+C stops it, Ctrl+Z (Linux
/// programs) suspends it.
pub fn run_foreground(path: &Path, args: &str, cwd: Path) -> Result<Ran, Error> {
    let pid = spawn(path, args, cwd)?;
    Ok(wait_foreground(pid))
}

/// Runs a justScript program in the foreground of the terminal: what it
/// prints goes there, and it reads the lines typed there.
pub fn run_script_foreground(path: &Path, args: &str, cwd: Path) -> Result<Ran, Error> {
    let runner = fs::abs(SCRIPT_RUNNER).map_err(fs_error)?;
    let image = fs::read_file(&runner).map_err(fs_error)?;
    let name = path.name();
    let shown = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let (app, cwd) = app_for(path, cwd);
    let pid = start(image, String::from(shown), &alloc::format!("{} {args}", quoted(path)), cwd, Kind::Native, path, app, Vec::new(), false)?;
    Ok(wait_foreground(pid))
}

/// Runs a Linux program in the foreground under a chosen `argv0`. Multi-call
/// programs such as BusyBox pick which tool to be from `argv[0]`, so this is
/// how the shell runs `ls` out of a single `busybox` image.
pub fn run_applet_foreground(path: &Path, argv0: &str, args: &str, cwd: Path) -> Result<Ran, Error> {
    let image = fs::read_file(path).map_err(fs_error)?;
    let pid = start(image, String::from(argv0), args, cwd, Kind::Linux, path, current_app(), Vec::new(), false)?;
    Ok(wait_foreground(pid))
}

/// Whether a process reads the terminal: in the foreground job (the program
/// the shell runs or one it made, orphans too) and in its foreground
/// process group. Only those read the keyboard as a terminal: the rest are
/// background jobs, as the processes a program left behind are once it
/// ended, and must not take the keys typed for the shell.
pub fn in_foreground(pid: u32) -> bool {
    let Some(fg) = *FOREGROUND.lock() else { return false };
    let group = TTY_PGRP.lock().unwrap_or(fg);
    PROCS.lock().get(&pid).is_some_and(|p| p.job == fg && p.pgid == group)
}

/// In the foreground job (in any of its groups).
pub fn in_job(pid: u32) -> bool {
    let Some(fg) = *FOREGROUND.lock() else { return false };
    PROCS.lock().get(&pid).is_some_and(|p| p.job == fg)
}

/// In the foreground job but not in the terminal's foreground process
/// group: a job a shell put in the background, which gets SIGTTIN when it
/// reads the terminal.
pub fn in_background_group(pid: u32) -> bool {
    let Some(fg) = *FOREGROUND.lock() else { return false };
    let group = TTY_PGRP.lock().unwrap_or(fg);
    PROCS.lock().get(&pid).is_some_and(|p| p.job == fg && p.pgid != group)
}

/// setsid: the calling process leaves its job and the terminal, as daemons
/// do (Wine's server), and leads a new session and process group. EPERM
/// (None) if it leads a group with other processes in it (a program
/// justOS started leads its own group, as a shell's would, but may still
/// call it while alone in it).
pub fn leave_job() -> Option<u32> {
    let me = task::current_pid();
    let mut procs = PROCS.lock();
    if procs.get(&me)?.pgid == me && procs.iter().any(|(&id, p)| id != me && p.pgid == me && p.state == State::Running) {
        return None;
    }
    let p = procs.get_mut(&me)?;
    p.job = 0;
    p.pgid = me;
    p.sid = me;
    Some(me)
}

/// A process's group and session (the terminal's is told as its job's
/// first program, which a Linux shell would lead).
pub fn group_of(pid: u32) -> Option<(u32, u32)> {
    PROCS.lock().get(&pid).map(|p| (p.pgid, if p.sid != 0 { p.sid } else if p.job != 0 { p.job } else { pid }))
}

/// The running processes of group `pgid`.
pub fn group_members(pgid: u32) -> Vec<u32> {
    PROCS.lock().iter().filter(|(_, p)| p.pgid == pgid && p.state == State::Running).map(|(&id, _)| id).collect()
}

/// setpgid: `pid` (the caller or a child of it, in its session) joins or
/// makes group `pgid`. Err: EPERM (true) or ESRCH (false).
pub fn set_group(pid: u32, pgid: u32) -> Result<(), bool> {
    let me = task::current_pid();
    let mut procs = PROCS.lock();
    let (sid, job) = procs.get(&me).map(|p| (p.sid, p.job)).ok_or(false)?;
    let target = procs.get(&pid).ok_or(false)?;
    if pid != me && target.parent != Some(me) {
        return Err(false);
    }
    // A session leader keeps its group; a group to join must be in the
    // same session.
    if target.sid != sid || target.sid == pid {
        return Err(true);
    }
    if pgid != pid && !procs.values().any(|p| p.pgid == pgid && p.sid == sid && p.job == job) {
        return Err(true);
    }
    procs.get_mut(&pid).ok_or(false)?.pgid = pgid;
    Ok(())
}

/// tcsetpgrp from a process of the foreground job: which of its groups
/// reads the terminal. False if the caller is not in it or the group is
/// not in its session.
pub fn set_tty_group(pgid: u32) -> bool {
    let me = task::current_pid();
    let Some(fg) = *FOREGROUND.lock() else { return false };
    let ok = {
        let procs = PROCS.lock();
        procs.get(&me).is_some_and(|p| p.job == fg && procs.values().any(|q| q.pgid == pgid && q.sid == p.sid && q.job == p.job))
    };
    if ok {
        *TTY_PGRP.lock() = Some(pgid);
    }
    ok
}

/// tcgetpgrp: the terminal's foreground group (the job's first program's
/// until one is picked), or the caller's own with no foreground job.
pub fn tty_group() -> u32 {
    let me = task::current_pid();
    let group = TTY_PGRP.lock().or(*FOREGROUND.lock());
    group.or_else(|| group_of(me).map(|(g, _)| g)).unwrap_or(me)
}

/// Ctrl+Z: SIGTSTP for the foreground program and the processes it made,
/// if it is a Linux program (justOS's own cannot be suspended: the key goes
/// to them). Returns whether it was sent.
pub fn suspend_foreground() -> bool {
    let Some(pid) = *FOREGROUND.lock() else { return false };
    let tree = {
        let procs = PROCS.lock();
        let mut tree = Vec::new();
        let mut todo = alloc::vec![pid];
        while let Some(id) = todo.pop() {
            if procs.get(&id).is_some_and(|p| p.state == State::Running) {
                tree.push(id);
            }
            todo.extend(procs.iter().filter(|(_, c)| c.parent == Some(id)).map(|(&c, _)| c));
        }
        // Once a shell picked the terminal's group, the keys are for it.
        if let Some(g) = *TTY_PGRP.lock() {
            tree.retain(|id| procs.get(id).is_some_and(|p| p.pgid == g));
        }
        tree
    };
    if TTY_PGRP.lock().is_some() {
        let mut any = false;
        for id in tree {
            any |= crate::linux::signal::terminal_stop(id);
        }
        return any;
    }
    if !crate::linux::signal::terminal_stop(pid) {
        return false;
    }
    for id in tree.into_iter().filter(|&id| id != pid) {
        crate::linux::signal::terminal_stop(id);
    }
    true
}

/// Ctrl+C: the foreground program and the processes it made stop, except
/// Linux programs that handle SIGINT (they get it) or ignore it. Returns
/// whether there was a foreground program.
pub fn interrupt_foreground() -> bool {
    let Some(pid) = *FOREGROUND.lock() else { return false };
    let tree = {
        let procs = PROCS.lock();
        let mut tree = Vec::new();
        let mut todo = alloc::vec![pid];
        while let Some(id) = todo.pop() {
            if procs.get(&id).is_some_and(|p| p.state == State::Running) {
                tree.push(id);
            }
            todo.extend(procs.iter().filter(|(_, c)| c.parent == Some(id)).map(|(&c, _)| c));
        }
        // Once a shell picked the terminal's group, the keys are for it.
        if let Some(g) = *TTY_PGRP.lock() {
            tree.retain(|id| procs.get(id).is_some_and(|p| p.pgid == g));
        }
        tree
    };
    if tree.is_empty() {
        return false;
    }
    let stop: Vec<u32> = tree.into_iter().filter(|&id| !crate::linux::signal::interrupt(id)).collect();
    {
        let mut procs = PROCS.lock();
        for &id in &stop {
            if let Some(p) = procs.get_mut(&id) {
                p.kill = true;
            }
        }
    }
    for id in stop {
        task::wake_process(id);
    }
    EXITED.notify_all();
    true
}

/// Asks a process to stop, with the processes it made (fork) and theirs.
pub fn kill(pid: u32) -> bool {
    let mut killed = Vec::new();
    let found = {
        let mut procs = PROCS.lock();
        let found = procs.get(&pid).is_some_and(|p| p.state == State::Running);
        let mut todo = alloc::vec![pid];
        while let Some(id) = todo.pop() {
            if let Some(p) = procs.get_mut(&id) {
                if p.state == State::Running {
                    p.kill = true;
                    killed.push(id);
                }
            }
            todo.extend(procs.iter().filter(|(_, c)| c.parent == Some(id)).map(|(&c, _)| c));
        }
        found
    };
    // Their threads in blocking calls look at it now, and so do those
    // waiting for children or for a vfork child.
    for id in killed {
        crate::freeze::forget(id);
        task::wake_process(id);
    }
    EXITED.notify_all();
    found
}

/// Is the calling thread to stop: its process is being stopped, or
/// another thread of it is in execve (then [`terminate`] ends only it).
pub(crate) fn kill_requested() -> bool {
    let pid = task::current_pid();
    let me = task::current_tid();
    PROCS.lock().get(&pid).is_some_and(|p| p.kill || leaving_for_exec(p, me))
}

/// Is `pid` a running process?
pub(crate) fn is_running(pid: u32) -> bool {
    PROCS.lock().get(&pid).is_some_and(|p| p.state == State::Running)
}

/// How a process that ended did end, if it has (it stays until waited for).
pub(crate) fn exit_code(pid: u32) -> Option<i64> {
    match PROCS.lock().get(&pid)?.state {
        State::Exited(c) => Some(c),
        State::Running => None,
    }
}

/// Stops one process (SIGKILL), not the ones it made.
pub(crate) fn kill_one(pid: u32) {
    kill_with(pid, None);
}

/// Stops process `pid` as signal `sig` does: its parent sees it ended by
/// that signal (SIGKILL, not the SIGINT a plain stop reports).
pub(crate) fn kill_by_signal(pid: u32, sig: u32) {
    kill_with(pid, Some(-(128 + sig as i64)));
}

fn kill_with(pid: u32, code: Option<i64>) {
    if let Some(p) = PROCS.lock().get_mut(&pid) {
        if p.state == State::Running {
            p.kill = true;
            if p.exit_code.is_none() {
                p.exit_code = code;
            }
        }
    }
    // A stopped or frozen program goes on, to end.
    crate::linux::signal::forget_stopped(pid);
    crate::freeze::forget(pid);
    task::wake_process(pid);
    EXITED.notify_all();
}

/// Wakes the threads waiting for a child, to look at their signals.
pub(crate) fn wake_waiters() {
    EXITED.notify_all();
}

/// The first thread of a running process.
pub(crate) fn main_thread_of(pid: u32) -> Option<Tid> {
    PROCS.lock().get(&pid).filter(|p| p.state == State::Running).map(|p| p.tid)
}

/// Called on timer interrupts (of every processor): a program in user mode
/// that is being stopped stops, and a Linux program gets the signal
/// waiting for it.
pub fn check_kill(frame: &mut TrapFrame) {
    if !frame.is_user() {
        return;
    }
    if kill_requested() {
        cpu::enable_irq();
        terminate(-130);
    }
    // A frozen program waits here, out of its code, until it is thawed.
    if crate::freeze::count() != 0 {
        cpu::enable_irq();
        crate::freeze::hold();
        if kill_requested() {
            terminate(-130);
        }
        cpu::disable_irq();
    }
    crate::linux::signal::at_interrupt(frame);
    cpu::disable_irq();
}

/// Process `pid` and the ones it started (and theirs), those running.
pub(crate) fn tree(pid: u32) -> Vec<u32> {
    let procs = PROCS.lock();
    let mut tree = Vec::new();
    let mut todo = alloc::vec![pid];
    while let Some(id) = todo.pop() {
        if tree.contains(&id) {
            continue;
        }
        if procs.get(&id).is_some_and(|p| p.state == State::Running) {
            tree.push(id);
        }
        todo.extend(procs.iter().filter(|(_, c)| c.parent == Some(id)).map(|(&c, _)| c));
    }
    tree
}

pub fn count() -> usize {
    PROCS.lock().values().filter(|p| p.state == State::Running).count()
}

/// Whether a running process was started from the program file `exe`
/// (an app being updated waits until it is closed).
pub fn running(exe: &Path) -> bool {
    let same = |p: &Path| p.volume.eq_ignore_ascii_case(&exe.volume) && p.inner.eq_ignore_ascii_case(&exe.inner);
    PROCS.lock().values().any(|p| p.state == State::Running && same(&p.exe))
}

// ----------------------------------------------------------------------------
// User memory

/// Checks that `len` bytes at `ptr` are mapped user memory of the running
/// process and returns them.
pub(crate) fn user_slice<'a>(ptr: u64, len: u64) -> Result<&'a mut [u8], Error> {
    if len == 0 {
        return Ok(&mut []);
    }
    let end = ptr.checked_add(len).ok_or(Error::BadAddress)?;
    if ptr == 0 || end > USER_TOP {
        return Err(Error::BadAddress);
    }
    // Pages a Linux program reserved but never touched are made now.
    crate::linux::mm::populate(ptr, len);
    let cr3 = cpu::read_cr3();
    let mut page = mem::align_down(ptr, PAGE_SIZE);
    while page < end {
        if !paging::user_accessible(cr3, page) {
            return Err(Error::BadAddress);
        }
        page += PAGE_SIZE;
    }
    // SAFETY: every page of the range is mapped for user access in the
    // current address space. Other threads of the process may write to it
    // too, as they could on Linux; the kernel only copies bytes.
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
}

/// Checks that `len` bytes at `ptr` are mapped *writable* user memory of the
/// running process (resolving valid copy-on-write pages) and returns them.
pub(crate) fn user_slice_mut<'a>(ptr: u64, len: u64) -> Result<&'a mut [u8], Error> {
    if len == 0 {
        return Ok(&mut []);
    }
    let end = ptr.checked_add(len).ok_or(Error::BadAddress)?;
    if ptr == 0 || end > USER_TOP {
        return Err(Error::BadAddress);
    }
    crate::linux::mm::populate(ptr, len);
    let cr3 = cpu::read_cr3();
    let mut page = mem::align_down(ptr, PAGE_SIZE);
    while page < end {
        let mut e = paging::entry_in(cr3, page).ok_or(Error::BadAddress)?;
        if e & (paging::PRESENT | paging::USER) != (paging::PRESENT | paging::USER) {
            return Err(Error::BadAddress);
        }
        if e & paging::WRITE == 0 {
            if !crate::linux::mm::fault(page, true) {
                return Err(Error::BadAddress);
            }
            e = paging::entry_in(cr3, page).ok_or(Error::BadAddress)?;
            if e & (paging::PRESENT | paging::USER | paging::WRITE) != (paging::PRESENT | paging::USER | paging::WRITE) {
                return Err(Error::BadAddress);
            }
        }
        page += PAGE_SIZE;
    }
    // SAFETY: every page of the range is mapped user-writable in the current
    // address space.
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
}

/// Reads a NUL-terminated string (as C and Linux pass them), up to `max`
/// bytes. Only the bytes before the NUL need to be mapped and valid UTF-8.
pub(crate) fn user_cstr(ptr: u64, max: u64) -> Result<String, Error> {
    if ptr == 0 {
        return Err(Error::BadAddress);
    }
    let cr3 = cpu::read_cr3();
    let mut out = Vec::new();
    let mut at = ptr;
    while (out.len() as u64) < max {
        if at < USER_TOP && !paging::user_accessible(cr3, mem::align_down(at, PAGE_SIZE)) {
            crate::linux::mm::populate(at, 1);
        }
        if at >= USER_TOP || !paging::user_accessible(cr3, mem::align_down(at, PAGE_SIZE)) {
            return Err(Error::BadAddress);
        }
        // SAFETY: the page holding `at` is mapped for user access.
        let b = unsafe { *(at as *const u8) };
        if b == 0 {
            return String::from_utf8(out).map_err(|_| Error::InvalidName);
        }
        out.push(b);
        at += 1;
    }
    Err(Error::InvalidName)
}

pub(crate) fn user_str<'a>(ptr: u64, len: u64) -> Result<&'a str, Error> {
    if len > 4096 {
        return Err(Error::InvalidName);
    }
    core::str::from_utf8(user_slice(ptr, len)?).map_err(|_| Error::InvalidName)
}

fn user_path(ptr: u64, len: u64) -> Result<Path, Error> {
    let text = user_str(ptr, len)?;
    Path::parse(text, &cwd()?).map_err(fs_error)
}

/// `path`, if the calling process's sandbox lets it change it.
fn writable(path: Path) -> Result<Path, Error> {
    crate::sandbox::check(&path, true).map(|_| path)
}

/// The current folder of the calling process.
pub(crate) fn cwd() -> Result<Path, Error> {
    let view = my_fs().ok_or(Error::Unknown)?;
    let cwd = view.lock().cwd.clone();
    Ok(cwd)
}

pub(crate) fn set_cwd(path: Path) {
    if let Some(view) = my_fs() {
        view.lock().cwd = path;
    }
}

fn my_fs() -> Option<SharedFs> {
    let pid = task::current_pid();
    PROCS.lock().get(&pid).map(|p| p.fs.clone())
}

/// The folder the calling process was shut into with chroot (a Linux path),
/// if any.
pub(crate) fn root() -> Option<String> {
    if !CHROOTED.load(core::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let view = my_fs()?;
    let root = view.lock().root.clone();
    root
}

/// The bind mounts of the calling process's view: (where, what).
pub(crate) fn binds() -> Vec<(String, String)> {
    if !CHROOTED.load(core::sync::atomic::Ordering::Relaxed) {
        return Vec::new();
    }
    my_fs().map(|v| v.lock().binds.clone()).unwrap_or_default()
}

/// mount(MS_BIND): `what` is seen at `at` from now on, by the caller and
/// those sharing its view, and by the children it makes.
pub(crate) fn add_bind(at: String, what: String) {
    CHROOTED.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(view) = my_fs() {
        let mut v = view.lock();
        v.binds.retain(|(w, _)| *w != at);
        v.binds.push((at, what));
    }
}

/// umount: takes the bind mount at `at` away; false if there is none.
pub(crate) fn remove_bind(at: &str) -> bool {
    let Some(view) = my_fs() else { return false };
    let mut v = view.lock();
    let n = v.binds.len();
    v.binds.retain(|(w, _)| w != at);
    v.binds.len() != n
}

/// chroot: shuts the calling process (and those sharing its fs view) into
/// `root`, a Linux path.
pub(crate) fn set_root(root: String) {
    CHROOTED.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(view) = my_fs() {
        view.lock().root = Some(root);
    }
}

/// unshare(CLONE_FS): the calling process gets a copy of the view it
/// shares.
pub(crate) fn unshare_fs() {
    let pid = task::current_pid();
    let mut procs = PROCS.lock();
    if let Some(p) = procs.get_mut(&pid) {
        let copy = p.fs.lock().copy();
        p.fs = copy;
    }
}

/// Is `[addr, addr + len)` a page-aligned range of the user half?
fn user_range(addr: u64, len: u64) -> Result<u64, Error> {
    let pages = len.max(1).div_ceil(PAGE_SIZE);
    let end = pages.checked_mul(PAGE_SIZE).and_then(|b| addr.checked_add(b)).ok_or(Error::BadAddress)?;
    if addr == 0 || !addr.is_multiple_of(PAGE_SIZE) || end > USER_TOP {
        return Err(Error::BadAddress);
    }
    Ok(pages)
}

/// Maps fresh pages at a fixed address, if none of them is in use.
pub(crate) fn map_fixed(addr: u64, len: u64) -> Result<(), Error> {
    let pages = user_range(addr, len)?;
    let cr3 = cpu::read_cr3();
    if (0..pages).any(|i| paging::translate_in(cr3, addr + i * PAGE_SIZE).is_some()) {
        return Err(Error::Exists);
    }
    map_user(addr, pages).ok_or(Error::NoMemory)
}

/// Unmaps and frees the user pages of a range (gaps are skipped).
pub(crate) fn unmap_range(addr: u64, len: u64) -> Result<(), Error> {
    let pages = user_range(addr, len)?;
    let cr3 = cpu::read_cr3();
    let mut freed = Vec::new();
    for i in 0..pages {
        let virt = addr + i * PAGE_SIZE;
        if paging::user_accessible(cr3, virt) {
            if let Some(phys) = paging::unmap_in(cr3, virt) {
                freed.push(phys);
            }
        }
    }
    // Other threads of the program may still reach them through their TLBs.
    crate::arch::smp::shootdown_user(cr3);
    for phys in freed {
        frame::free(phys);
    }
    Ok(())
}

/// Sets the FS or GS base of the calling thread.
pub(crate) fn set_tls(which: u64, base: u64) -> Result<(), Error> {
    if base >= USER_TOP {
        return Err(Error::BadAddress);
    }
    let (fs, gs) = crate::arch::syscall::user_bases();
    match which {
        sys::TLS_FS => crate::arch::syscall::set_user_bases(base, gs),
        sys::TLS_GS => crate::arch::syscall::set_user_bases(fs, base),
        _ => return Err(Error::Unknown),
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// System calls

pub(crate) fn key_code(ev: crate::dev::input::KeyEvent) -> u64 {
    use crate::dev::input::Key;
    let code = match ev.key {
        Key::Char(c) => c as u32,
        Key::Enter => sys::KEY_ENTER,
        Key::Backspace => sys::KEY_BACKSPACE,
        Key::Delete => sys::KEY_DELETE,
        Key::Tab => sys::KEY_TAB,
        Key::Escape => sys::KEY_ESCAPE,
        Key::Up => sys::KEY_UP,
        Key::Down => sys::KEY_DOWN,
        Key::Left => sys::KEY_LEFT,
        Key::Right => sys::KEY_RIGHT,
        Key::Home => sys::KEY_HOME,
        Key::End => sys::KEY_END,
        Key::PageUp => sys::KEY_PAGE_UP,
        Key::PageDown => sys::KEY_PAGE_DOWN,
        Key::Insert => sys::KEY_INSERT,
        Key::F(n) => sys::KEY_F + n as u32,
        // The desktop keeps these for itself.
        Key::PrintScreen
        | Key::Lock
        | Key::Overview
        | Key::PrevDesktop
        | Key::NextDesktop
        | Key::VolumeUp
        | Key::VolumeDown
        | Key::Mute
        | Key::PlayPause
        | Key::NextTrack
        | Key::PrevTrack
        | Key::Super => 0,
    };
    let mut v = code as u64;
    if ev.ctrl {
        v |= sys::MOD_CTRL;
    }
    if ev.alt {
        v |= sys::MOD_ALT;
    }
    if ev.shift {
        v |= sys::MOD_SHIFT;
    }
    v
}

fn with_handle<T>(h: u64, f: impl FnOnce(&mut Handle) -> T) -> Result<T, Error> {
    let pid = task::current_pid();
    let mut procs = PROCS.lock();
    let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
    let slot = h.checked_sub(1).and_then(|i| p.handles.get_mut(i as usize)).ok_or(Error::BadHandle)?;
    slot.as_mut().map(f).ok_or(Error::BadHandle)
}

/// Puts a handle in the calling process's table; returns its number.
fn install(handle: Handle) -> Result<u64, Error> {
    let pid = task::current_pid();
    let mut procs = PROCS.lock();
    let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
    let slot = match p.handles.iter().position(|h| h.is_none()) {
        Some(i) => i,
        None if p.handles.len() < MAX_HANDLES => {
            p.handles.push(None);
            p.handles.len() - 1
        }
        None => return Err(Error::NoMemory),
    };
    p.handles[slot] = Some(handle);
    Ok(slot as u64 + 1)
}

/// The port behind a handle, and whether the process owns it.
fn port_of(h: u64) -> Result<(u32, bool), Error> {
    with_handle(h, |h| match h {
        Handle::Port { id, own } => Ok((*id, *own)),
        Handle::File { .. } => Err(Error::BadHandle),
    })?
}

/// The page tables of process `pid`.
pub(crate) fn cr3_of(pid: u32) -> Option<u64> {
    PROCS.lock().get(&pid).map(|p| p.cr3).filter(|&c| c != 0)
}

/// The Linux process that made process `pid` with fork or vfork.
pub(crate) fn parent_of(pid: u32) -> Option<u32> {
    PROCS.lock().get(&pid).and_then(|p| p.parent)
}

/// The app process `pid` runs as.
pub(crate) fn app_of(pid: u32) -> Option<crate::sandbox::App> {
    PROCS.lock().get(&pid).and_then(|p| p.app.clone())
}

/// The app the calling thread's process runs as.
pub(crate) fn current_app() -> Option<crate::sandbox::App> {
    app_of(task::current_pid())
}

/// Lets process `pid` use a file outside its sandbox: one the user chose for
/// it in the picker (`write`: and save over it) or dropped on its window.
/// Nothing to do for a program without a sandbox.
pub(crate) fn grant(pid: u32, path: Path, write: bool) {
    if let Some(p) = PROCS.lock().get_mut(&pid) {
        if p.app.is_some() && p.picked.len() < 256 && !p.picked.iter().any(|(q, w)| *q == path && (*w || !write)) {
            p.picked.push((path, write));
        }
    }
}

/// The calling process's sandbox: its app and the files picked for it
/// (None: no sandbox).
pub(crate) fn sandbox() -> Option<(crate::sandbox::App, Vec<(Path, bool)>)> {
    let pid = task::current_pid();
    let procs = PROCS.lock();
    let p = procs.get(&pid)?;
    Some((p.app.clone()?, p.picked.clone()))
}

/// Is process `pid` still running?
pub(crate) fn alive(pid: u32) -> bool {
    PROCS.lock().get(&pid).is_some_and(|p| p.state == State::Running)
}

/// Is process `pid` a Linux program?
pub(crate) fn is_linux(pid: u32) -> bool {
    PROCS.lock().get(&pid).is_some_and(|p| p.linux)
}

/// The program file process `pid` runs.
pub(crate) fn exe_of(pid: u32) -> Option<Path> {
    PROCS.lock().get(&pid).map(|p| p.exe.clone())
}

/// The name process `pid`'s first thread goes by: a Linux program may set
/// it (Wine names it after the Windows program, "notepad.exe").
pub(crate) fn thread_name(pid: u32) -> Option<String> {
    let tid = PROCS.lock().get(&pid).map(|p| p.tid)?;
    task::name_of(tid)
}

/// The process a run of a program is counted from, for the answers that
/// last as long as it ("Solo questa volta", a first "Non consentire"):
/// for a Linux program the one justOS started (Firefox's first process,
/// which its others come from), for a justOS program the process itself.
pub(crate) fn run_of(pid: u32) -> u32 {
    let procs = PROCS.lock();
    let Some(p) = procs.get(&pid) else { return pid };
    if !p.linux {
        return pid;
    }
    if p.job != 0 && procs.get(&p.job).is_some_and(|j| j.state == State::Running) {
        return p.job;
    }
    // Off its job (setsid): the oldest of its parents still running.
    let mut top = pid;
    for _ in 0..64 {
        match procs.get(&top).and_then(|p| p.parent).filter(|up| procs.get(up).is_some_and(|q| q.state == State::Running && q.linux)) {
            Some(up) => top = up,
            None => break,
        }
    }
    top
}

/// Process `pid` and the ones it came from (its parents, and its job), for
/// finding the window a question about it belongs to.
pub(crate) fn lineage(pid: u32) -> Vec<u32> {
    let procs = PROCS.lock();
    let mut v = alloc::vec![pid];
    let mut at = pid;
    while let Some(up) = procs.get(&at).and_then(|p| p.parent) {
        if v.contains(&up) || v.len() >= 64 {
            break;
        }
        v.push(up);
        at = up;
    }
    if let Some(job) = procs.get(&pid).map(|p| p.job).filter(|j| *j != 0 && !v.contains(j)) {
        v.push(job);
    }
    v
}

/// `APP_ENTER`: the calling process becomes `app`, for good.
fn enter_app(app: crate::sandbox::App) -> Result<(), Error> {
    let pid = task::current_pid();
    if let Some(cur) = app_of(pid) {
        return if cur.id == app.id { Ok(()) } else { Err(Error::Denied) };
    }
    let home = crate::sandbox::prepare(&app).ok_or(Error::Io)?;
    let mut procs = PROCS.lock();
    let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
    match &p.app {
        // Another thread was first.
        Some(cur) if cur.id != app.id => Err(Error::Denied),
        Some(_) => Ok(()),
        None => {
            p.app = Some(app);
            p.fs.lock().cwd = home;
            Ok(())
        }
    }
}

/// The name of a process (0 is the kernel).
pub(crate) fn process_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return Some(String::from("kernel"));
    }
    PROCS.lock().get(&pid).map(|p| p.name.clone())
}

fn call(n: u64, a: [u64; 5]) -> Result<u64, Error> {
    match n {
        sys::WRITE => {
            let data = user_slice(a[1], a[2])?;
            if a[0] == sys::CONSOLE {
                if !captured(data) {
                    crate::print!("{}", String::from_utf8_lossy(data));
                }
                return Ok(a[2]);
            }
            let (path, pos, write) = with_handle(a[0], |h| h.file().map(|(path, pos, write)| (path.clone(), *pos, write)))??;
            if !write {
                return Err(Error::ReadOnly);
            }
            // All of it, 1 MiB at a time: the kernel's copy stays small, and
            // a caller never gets a short write it would not retry.
            let mut done = 0;
            for chunk in data.chunks(1 << 20) {
                let chunk = chunk.to_vec();
                if let Err(e) = fs::write_at(&path, pos + done as u64, &chunk) {
                    // What was written stays written, as on Linux.
                    return if done > 0 { Ok(done as u64) } else { Err(fs_error(e)) };
                }
                done += chunk.len();
                with_handle(a[0], |h| h.file().map(|(_, pos, _)| *pos += chunk.len() as u64))??;
            }
            Ok(done as u64)
        }
        sys::READ => {
            let (path, pos) = with_handle(a[0], |h| h.file().map(|(path, pos, _)| (path.clone(), *pos)))??;
            let want = (a[2] as usize).min(1 << 20);
            let _ = user_slice_mut(a[1], want as u64)?;
            let mut tmp = alloc::vec![0u8; want];
            let n = fs::read_at(&path, pos, &mut tmp).map_err(fs_error)?;
            let buf = user_slice_mut(a[1], n as u64)?;
            buf.copy_from_slice(&tmp[..n]);
            with_handle(a[0], |h| h.file().map(|(_, pos, _)| *pos += n as u64))??;
            Ok(n as u64)
        }
        sys::READ_KEY => {
            let until = if a[0] == u64::MAX { u64::MAX } else { crate::time::uptime_ms().saturating_add(a[0]) };
            loop {
                if let Some(ev) = crate::dev::input::try_read_key() {
                    return Ok(key_code(ev));
                }
                if kill_requested() {
                    terminate(-130);
                }
                if crate::time::uptime_ms() >= until {
                    return Ok(0);
                }
                task::sleep_ms(5);
            }
        }
        sys::OPEN => {
            let path = user_path(a[0], a[1])?;
            let mode = a[2];
            crate::sandbox::check(&path, mode != sys::MODE_READ)?;
            match fs::stat(&path) {
                Ok(st) if st.kind == justfs::Kind::Dir => return Err(Error::IsDir),
                Ok(_) => {
                    if mode == sys::MODE_WRITE {
                        fs::write_file(&path, &[]).map_err(fs_error)?;
                    }
                }
                Err(fs::Error::NotFound) if mode != sys::MODE_READ => fs::write_file(&path, &[]).map_err(fs_error)?,
                Err(e) => return Err(fs_error(e)),
            }
            let pos = if mode == sys::MODE_APPEND { fs::stat(&path).map(|s| s.size).unwrap_or(0) } else { 0 };
            install(Handle::File { path, pos, write: mode != sys::MODE_READ })
        }
        sys::CLOSE => {
            let pid = task::current_pid();
            let h = {
                let mut procs = PROCS.lock();
                let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
                let slot = a[0].checked_sub(1).and_then(|i| p.handles.get_mut(i as usize)).ok_or(Error::BadHandle)?;
                slot.take().ok_or(Error::BadHandle)?
            };
            h.release();
            Ok(0)
        }
        sys::SEEK => with_handle(a[0], |h| h.file().map(|(_, pos, _)| *pos = a[1]))?.map(|_| 0),
        sys::FILE_SIZE => {
            let path = with_handle(a[0], |h| h.file().map(|(path, _, _)| path.clone()))??;
            fs::stat(&path).map(|s| s.size).map_err(fs_error)
        }
        sys::PORT_CREATE => {
            let name = user_str(a[0], a[1])?;
            // An app names its ports after itself: it cannot pose as the
            // system's services or another app's.
            if let Some(app) = current_app() {
                if !name.is_empty() && name != app.id && !name.strip_prefix(app.id.as_str()).is_some_and(|r| r.starts_with('.')) {
                    return Err(Error::Denied);
                }
            }
            let id = crate::ipc::create(task::current_pid(), (!name.is_empty()).then_some(name))?;
            install(Handle::Port { id, own: true }).inspect_err(|_| crate::ipc::close(id))
        }
        sys::PORT_LOOKUP => {
            let id = crate::ipc::lookup(user_str(a[0], a[1])?)?;
            install(Handle::Port { id, own: false }).inspect_err(|_| crate::ipc::drop_sender(id))
        }
        sys::PORT_SEND => {
            let id = port_of(a[0])?.0;
            let data = user_slice(a[1], a[2].min(sys::PORT_MSG_MAX + 1))?.to_vec();
            crate::ipc::send(id, data, task::current_pid(), None).map(|_| 0)
        }
        sys::PORT_RECV => {
            let (id, own) = port_of(a[0])?;
            if !own {
                return Err(Error::BadHandle);
            }
            // Check the buffers before taking a message off the queue.
            let _ = user_slice_mut(a[1], a[2])?;
            let _ = user_slice_mut(a[4], 24)?;
            let timeout = (a[3] != sys::FOREVER).then_some(a[3]);
            let m = crate::ipc::recv(id, task::current_pid(), timeout, &kill_requested)?;
            let reply = match m.reply {
                Some(r) => install(Handle::Port { id: r, own: false }).inspect_err(|_| crate::ipc::drop_sender(r)).unwrap_or(0),
                None => 0,
            };
            let buf = user_slice_mut(a[1], a[2])?;
            let n = m.data.len().min(buf.len());
            buf[..n].copy_from_slice(&m.data[..n]);
            let info = user_slice_mut(a[4], 24)?;
            for (i, w) in [m.data.len() as u64, m.sender as u64, reply].iter().enumerate() {
                info[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
            }
            Ok(n as u64)
        }
        sys::PORT_CALL => {
            let id = port_of(a[0])?.0;
            let data = user_slice(a[1], a[2].min(sys::PORT_MSG_MAX + 1))?.to_vec();
            let _ = user_slice_mut(a[3], a[4])?;
            let answer = crate::ipc::call(id, data, task::current_pid(), None, &kill_requested)?;
            let buf = user_slice_mut(a[3], a[4])?;
            let n = answer.len().min(buf.len());
            buf[..n].copy_from_slice(&answer[..n]);
            Ok(answer.len() as u64)
        }
        sys::PROC_NAME => {
            let name = process_name(a[0] as u32).ok_or(Error::NotFound)?;
            let buf = user_slice_mut(a[1], a[2])?;
            let n = name.len().min(buf.len());
            buf[..n].copy_from_slice(&name.as_bytes()[..n]);
            Ok(name.len() as u64)
        }
        sys::APP_ID => {
            let id = current_app().ok_or(Error::NotFound)?.id;
            let buf = user_slice_mut(a[0], a[1])?;
            let n = id.len().min(buf.len());
            buf[..n].copy_from_slice(&id.as_bytes()[..n]);
            Ok(id.len() as u64)
        }
        sys::APP_ENTER => {
            let id = user_str(a[0], a[1])?;
            let name = user_str(a[2], a[3])?.trim();
            if !crate::sandbox::valid_id(id) || name.chars().count() > 64 {
                return Err(Error::InvalidName);
            }
            let name = if name.is_empty() { id } else { name };
            enter_app(crate::sandbox::App { id: id.to_ascii_lowercase(), name: name.to_string(), icon: String::from("window") }).map(|_| 0)
        }
        sys::PICK_FILE => {
            let save = a[0] == sys::PICK_SAVE;
            let suggested = user_str(a[1], a[2])?.to_string();
            let _ = user_slice_mut(a[3], a[4])?;
            if !crate::gui::active() {
                return Err(Error::Unknown);
            }
            let who = current_app().map(|a| a.name).unwrap_or_else(current_name);
            let chosen = crate::gui::pick_file(&who, save, &suggested).ok_or(Error::Cancelled)?;
            let path = fs::abs(&chosen).map_err(fs_error)?;
            // What the user chose, the app may use (and save over).
            grant(task::current_pid(), path, true);
            let buf = user_slice_mut(a[3], a[4])?;
            let n = chosen.len().min(buf.len());
            buf[..n].copy_from_slice(&chosen.as_bytes()[..n]);
            Ok(chosen.len() as u64)
        }
        sys::LIST_DIR => {
            let path = user_path(a[0], a[1])?;
            crate::sandbox::check(&path, false)?;
            let mut text = String::new();
            for (e, st) in fs::list_dir(&path).map_err(fs_error)? {
                let kind = if st.kind == justfs::Kind::Dir { 'd' } else { 'f' };
                text.push_str(&alloc::format!("{}\t{}\t{}\n", e.name, kind, st.size));
            }
            let buf = user_slice_mut(a[2], a[3])?;
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            Ok(text.len() as u64)
        }
        sys::REMOVE => fs::remove(&writable(user_path(a[0], a[1])?)?).map(|_| 0).map_err(fs_error),
        sys::MAKE_DIR => fs::make_dir(&writable(user_path(a[0], a[1])?)?).map(|_| 0).map_err(fs_error),
        sys::RENAME => {
            let from = writable(user_path(a[0], a[1])?)?;
            let to = writable(user_path(a[2], a[3])?)?;
            fs::rename(&from, &to).map(|_| 0).map_err(fs_error)
        }
        sys::UPTIME => Ok(crate::time::uptime_ms()),
        sys::SLEEP => {
            task::sleep_ms(a[0].min(3_600_000));
            Ok(0)
        }
        sys::NOW => Ok(crate::time::now()),
        sys::YIELD => {
            task::yield_now();
            Ok(0)
        }
        sys::SPAWN => {
            let name = user_str(a[0], a[1])?.to_string();
            let args = user_str(a[2], a[3])?.to_string();
            let cwd = cwd()?;
            // Then Debian's programs, by name, as the Terminal finds them.
            let path = find_program(&name, &cwd).or_else(|| find_linux_program(&name)).ok_or(Error::NotFound)?;
            crate::sandbox::check(&path, false)?;
            if current_app().is_some() {
                if !path.name().to_ascii_lowercase().ends_with(".app") || script(&path, &args)?.is_some() {
                    return Err(Error::Denied);
                }
            }
            let capture = a[4] & sys::SPAWN_CAPTURE != 0;
            let me = task::current_pid();
            if capture {
                CAPTURING.lock().push(me);
            }
            let pid = spawn(&path, &args, cwd);
            if capture {
                let mut v = CAPTURING.lock();
                if let Some(i) = v.iter().position(|&p| p == me) {
                    v.swap_remove(i);
                }
            }
            pid.map(u64::from)
        }
        sys::ENV => {
            let name = user_str(a[0], a[1])?;
            let value = crate::linux::env_var(name).ok_or(Error::NotFound)?;
            let buf = user_slice_mut(a[2], a[3])?;
            let n = value.len().min(buf.len());
            buf[..n].copy_from_slice(&value.as_bytes()[..n]);
            Ok(value.len() as u64)
        }
        sys::PROC_OUTPUT => {
            let me = task::current_pid();
            let buf = user_slice_mut(a[1], a[2])?;
            let mut map = CAPTURED.lock();
            let (owner, kept) = map.get_mut(&(a[0] as u32)).ok_or(Error::NotFound)?;
            if *owner != me {
                return Err(Error::NotFound);
            }
            let n = kept.len().min(buf.len());
            buf[..n].copy_from_slice(&kept[..n]);
            kept.drain(..n);
            Ok(n as u64)
        }
        sys::WAIT => wait(a[0] as u32).map(|c| c as u64).ok_or(Error::NotFound),
        sys::MAP => {
            let pages = a[0].max(1).div_ceil(PAGE_SIZE);
            if pages > 1 << 18 {
                return Err(Error::NoMemory);
            }
            let bytes = pages.checked_mul(PAGE_SIZE).ok_or(Error::NoMemory)?;
            let limit = (sys::USER_STACK_TOP - STACK_PAGES * PAGE_SIZE).min(USER_TOP);
            let pid = task::current_pid();
            let at = {
                let mut procs = PROCS.lock();
                let p = procs.get_mut(&pid).ok_or(Error::Unknown)?;
                let at = p.heap_next;
                let end = at.checked_add(bytes).ok_or(Error::NoMemory)?;
                if end > limit {
                    return Err(Error::NoMemory);
                }
                p.heap_next = end;
                at
            };
            map_user(at, pages).ok_or(Error::NoMemory)?;
            Ok(at)
        }
        sys::SYSINFO => {
            let out = user_slice_mut(a[0], (sys::SYSINFO_WORDS * 8) as u64)?;
            let (free, total) = frame::stats();
            let devs = crate::dev::list();
            let words = [
                total,
                free,
                crate::time::uptime_ms(),
                task::list().len() as u64,
                count() as u64,
                devs.len() as u64,
                devs.iter().filter(|d| d.has_driver()).count() as u64,
                crate::dev::block::list().iter().filter(|d| d.parent.is_none()).count() as u64,
            ];
            for (i, w) in words.iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
            }
            Ok(sys::SYSINFO_WORDS as u64)
        }
        sys::SCREEN => {
            let (cols, rows) = crate::console::size();
            Ok((cols as u64) << 32 | rows as u64)
        }
        sys::GET_CWD => {
            let pid = task::current_pid();
            let view = PROCS.lock().get(&pid).map(|p| p.fs.clone()).ok_or(Error::Unknown)?;
            let cwd = view.lock().cwd.to_string();
            let buf = user_slice_mut(a[0], a[1])?;
            let n = cwd.len().min(buf.len());
            buf[..n].copy_from_slice(&cwd.as_bytes()[..n]);
            Ok(cwd.len() as u64)
        }
        sys::SET_CWD => {
            let path = user_path(a[0], a[1])?;
            crate::sandbox::check(&path, false)?;
            if !fs::is_dir(&path) {
                return Err(Error::NotDir);
            }
            set_cwd(path);
            Ok(0)
        }
        sys::SET_TLS => set_tls(a[0], a[1]).map(|_| 0),
        sys::MAP_AT => map_fixed(a[0], a[1]).map(|_| a[0]),
        sys::WIN_CREATE => {
            let title = user_str(a[0], a[1])?.to_string();
            let (w, h) = ((a[2] >> 32) as i32, (a[2] & 0xFFFF_FFFF) as i32);
            crate::gui::window::create(task::current_pid(), &title, w, h, a[3])
        }
        sys::WIN_PRESENT => {
            use crate::gui::window::{MAX_H, MAX_SCALE, MAX_W};
            let (w, h) = ((a[2] >> 32) as i64, (a[2] & 0xFFFF_FFFF) as i64);
            let scale = a[3].clamp(1, MAX_SCALE as u64) as i64;
            if !(1..=MAX_W as i64 * scale).contains(&w) || !(1..=MAX_H as i64 * scale).contains(&h) || a[3] > MAX_SCALE as u64 {
                return Err(Error::BadAddress);
            }
            let pixels = user_slice(a[1], (w * h * 4) as u64)?;
            crate::gui::window::present(task::current_pid(), a[0], pixels, w as i32, h as i32, scale as i32).map(|_| 0)
        }
        sys::WIN_SCALE => crate::gui::window::scale(task::current_pid(), a[0]),
        sys::THEME => Ok(crate::gui::window::theme()),
        sys::WIN_EVENT => {
            let _ = user_slice_mut(a[1], 32)?;
            match crate::gui::window::next_event(task::current_pid(), a[0], a[2])? {
                Some(ev) => {
                    let out = user_slice_mut(a[1], 32)?;
                    for (i, w) in ev.iter().enumerate() {
                        out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
                    }
                    Ok(1)
                }
                None => Ok(0),
            }
        }
        sys::WIN_CLOSE => crate::gui::window::close(task::current_pid(), a[0]).map(|_| 0),
        sys::WIN_DROPPED => {
            let text = crate::gui::window::dropped(task::current_pid(), a[0])?;
            let buf = user_slice_mut(a[1], a[2])?;
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            Ok(text.len() as u64)
        }
        sys::WIN_TITLE => {
            let title = user_str(a[1], a[2])?.to_string();
            crate::gui::window::set_title(task::current_pid(), a[0], &title).map(|_| 0)
        }
        sys::WIN_SIDEBAR => crate::gui::window::set_sidebar(task::current_pid(), a[0], a[1]).map(|_| 0),
        sys::WIN_MENU => {
            let text = user_str(a[1], a[2].min(16 << 10))?.to_string();
            crate::gui::window::set_menus(task::current_pid(), a[0], &text).map(|_| 0)
        }
        sys::HTTP => {
            if a[1] > 16 << 20 {
                return Err(Error::TooLarge);
            }
            let req = user_slice(a[0], a[1])?.to_vec();
            let _ = user_slice_mut(a[2], a[3])?;
            if !crate::sandbox::device_allowed(task::current_pid(), "network") {
                return Err(Error::Denied);
            }
            let reply = http_request(&req)?;
            let buf = user_slice_mut(a[2], a[3])?;
            let n = reply.len().min(buf.len());
            buf[..n].copy_from_slice(&reply[..n]);
            let len = reply.len() as u64;
            let mut left = HTTP_LEFT.lock();
            left.retain(|(pid, _)| *pid != task::current_pid());
            if n < reply.len() {
                left.push((task::current_pid(), reply));
            }
            Ok(len)
        }
        sys::HTTP_READ => {
            let pid = task::current_pid();
            let reply = {
                let mut left = HTTP_LEFT.lock();
                let i = left.iter().position(|(p, _)| *p == pid).ok_or(Error::NotFound)?;
                if left[i].1.len() as u64 > a[1] {
                    return Err(Error::TooLarge);
                }
                left.remove(i).1
            };
            let buf = user_slice_mut(a[0], a[1])?;
            buf[..reply.len()].copy_from_slice(&reply);
            Ok(reply.len() as u64)
        }
        sys::UNMAP => unmap_range(a[0], a[1]).map(|_| 0),
        _ => Err(Error::Unknown),
    }
}

pub fn syscall(frame: &mut TrapFrame) {
    if !frame.is_user() {
        frame.rax = (-(Error::Unknown as i64)) as u64;
        return;
    }
    // In a Linux program `int 0x80` is Linux's 32-bit system call gate.
    if crate::linux::try_state(|_| ()).is_some() {
        crate::linux::syscall32(frame);
        return;
    }
    // System calls may block or take long: let interrupts in.
    cpu::enable_irq();
    let n = frame.rax;
    if n == sys::EXIT {
        terminate(frame.rdi as i64);
    }
    let args = [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8];
    frame.rax = match call(n, args) {
        Ok(v) => v,
        Err(e) => (-(e as i64)) as u64,
    };
    if kill_requested() {
        terminate(-130);
    }
    crate::freeze::hold();
    if kill_requested() {
        terminate(-130);
    }
    cpu::disable_irq();
}

pub fn fault(frame: &mut TrapFrame, what: &str) {
    // A page a Linux program reserved and touches for the first time.
    if frame.vector == 14 && crate::linux::mm::fault(cpu::read_cr2(), frame.error & 2 != 0) {
        return;
    }
    let cr2 = cpu::read_cr2();
    cpu::enable_irq();
    let extra = match frame.vector {
        14 if crate::linux::try_state(|_| ()).is_some() => {
            alloc::format!(" (address {cr2:#x}, {}, error {:#x})", crate::linux::mm::area_at(task::current_pid(), cr2), frame.error)
        }
        14 => alloc::format!(" (address {cr2:#x})"),
        // An invalid opcode: the bytes from the one before it, to tell which.
        6 => match user_slice(frame.rip.wrapping_sub(1), 9) {
            Ok(b) => alloc::format!(" (bytes {:02x?})", &b[..]),
            Err(_) => String::new(),
        },
        _ => String::new(),
    };
    // Where, in a Linux program: the library and the offset in it.
    let place = match crate::linux::mm::describe(task::current_pid(), frame.rip) {
        p if p.starts_with('(') => alloc::format!("{:#x}", frame.rip),
        p => alloc::format!("{:#x} ({p})", frame.rip),
    };
    // A Linux program may handle it (SIGSEGV and the like); the journal
    // says where it was all the same.
    // A stack overflow (the fault just by the stack pointer): the return
    // addresses on the stack say which calls went round, for the journal.
    let mut calls = String::new();
    if frame.vector == 14 && cr2.abs_diff(frame.rsp) < 0x10000 {
        // The faulting push leaves rsp inside the guard area itself: start
        // the scan at the first readable page above it.
        let mut start = frame.rsp;
        let mut slice = user_slice(start, 8 * 1024);
        for _ in 0..4 {
            if slice.is_ok() { break; }
            start = (start | 0xfff) + 1;
            slice = user_slice(start, 8 * 1024);
        }
        if slice.is_ok() {
            // Up to 8 MiB above it (a whole default Windows stack), so deep
            // recursion, or a frame that takes most of the stack, shows where it began:
            // a repeat of the call just before is counted, and past the first
            // frames a call already listed is left out.
            let pid = task::current_pid();
            // Each with how far above the stack pointer it was first seen (KiB),
            // so a frame that takes megabytes shows as a jump in the offsets.
            let mut seen: Vec<(String, usize, u64)> = Vec::new();
            // Past the first 40, the outermost calls (where the thread
            // began the recursion), and how much of the stack was read.
            let mut outer: Vec<(String, u64)> = Vec::new();
            let mut read_kib = 0u64;
            // How often each call is on the whole stack: a recursion that
            // goes round through several libraries shows as the calls with
            // the highest counts.
            let mut counts: Vec<(String, u32)> = Vec::new();
            // Zero words per MiB (a big buffer left mostly empty shows as
            // whole megabytes of zeros), and addresses in code no file
            // backs (a JIT's, which a recursion through it pushes over and
            // over): value, count, first offset in KiB, start of its area.
            let mut zeros = [0u32; 8];
            let mut jit: Vec<(u64, u32, u64, u64)> = Vec::new();
            // 32-bit code (a WoW64 Windows program) pushes 4-byte return
            // addresses: read the stack in words of the code's size.
            let size = if frame.cs == u64::from(crate::arch::gdt::USER_CODE32) { 4 } else { 8 };
            for chunk in 0..1024u64 {
                let Ok(words) = user_slice(start + chunk * 8 * 1024, 8 * 1024) else { break };
                read_kib += 8;
                for (i, w) in words.chunks_exact(size).enumerate() {
                    let at = (chunk * 8 * 1024 + (i * size) as u64) / 1024;
                    let mut b = [0u8; 8];
                    b[..size].copy_from_slice(w);
                    let v = u64::from_le_bytes(b);
                    if v == 0 {
                        zeros[(at / 1024) as usize] += 1;
                    }
                    if v < 0x10000 || v >= 0x8000_0000_0000 {
                        continue;
                    }
                    let d = crate::linux::mm::describe(pid, v);
                    if d.starts_with('(') || d.starts_with("0x") || !d.contains('+') {
                        if let Some(area) = crate::linux::mm::anon_code(pid, v) {
                            if let Some(j) = jit.iter().position(|e| e.0 == v) {
                                jit[j].1 += 1;
                            } else if jit.len() < 64 {
                                jit.push((v, 1, at, area));
                            }
                        }
                        continue;
                    }
                    if let Some(i) = counts.iter().position(|(s, _)| *s == d) {
                        counts[i].1 += 1;
                    } else if counts.len() < 96 {
                        counts.push((d.clone(), 1));
                    }
                    if seen.len() >= 40 {
                        if !seen.iter().any(|(s, _, _)| *s == d) && !outer.iter().any(|(s, _)| *s == d) {
                            if outer.len() >= 16 {
                                outer.remove(0);
                            }
                            outer.push((d, at));
                        }
                        continue;
                    }
                    if let Some(last) = seen.last_mut() {
                        if last.0 == d {
                            last.1 += 1;
                            continue;
                        }
                    }
                    if seen.len() >= 8 && seen.iter().any(|(s, _, _)| *s == d) {
                        continue;
                    }
                    seen.push((d, 1, at));
                }
            }
            for (d, n, at) in &seen {
                calls.push_str(if calls.is_empty() { "; stack: " } else { " < " });
                calls.push_str(d);
                if *n > 1 {
                    calls.push_str(&alloc::format!(" x{n}"));
                }
                calls.push_str(&alloc::format!(" @{at}K"));
                if calls.len() > 1500 {
                    break;
                }
            }
            if !outer.is_empty() {
                calls.push_str(" ... outer:");
                for (d, at) in &outer {
                    calls.push_str(&alloc::format!(" {d}@{at}K"));
                }
            }
            counts.sort_by(|a, b| b.1.cmp(&a.1));
            if counts.first().is_some_and(|c| c.1 > 4) {
                calls.push_str(" ... most:");
                for (d, n) in counts.iter().take(10).filter(|c| c.1 > 1) {
                    calls.push_str(&alloc::format!(" {d} x{n}"));
                }
            }
            if !jit.is_empty() {
                jit.sort_by(|a, b| b.1.cmp(&a.1));
                calls.push_str(" ... run-time code:");
                for (v, n, at, area) in jit.iter().take(8) {
                    calls.push_str(&alloc::format!(" {v:#x} (area {area:#x}) x{n} @{at}K"));
                }
            }
            let words_mib = 1024 * 1024 / size as u32;
            calls.push_str(" ... zero words per MiB:");
            for (m, z) in zeros.iter().enumerate().take(read_kib.div_ceil(1024) as usize) {
                calls.push_str(&alloc::format!(" {m}:{}%", z * 100 / words_mib));
            }
            calls.push_str(&alloc::format!(" ({read_kib} KiB read)"));
        }
    }
    if crate::linux::signal::fault(frame, cr2) {
        crate::debug!(
            "linux",
            "{} (process {}, thread {}): {what} at {place}{extra}, to its handler{calls}",
            current_name(),
            task::current_pid(),
            task::current_tid()
        );
        cpu::disable_irq();
        return;
    }
    crate::println!("\x1b[91m{} stopped: {what} at {place}{extra}\x1b[0m", current_name());
    if let Some(title) = crate::gui::window::title_of(task::current_pid()) {
        crate::gui::notify(&title, "L'app si è chiusa per un errore.", "window");
    }
    terminate(-139);
}

/// A running program, for the activity monitor.
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    /// The name to show: the one the program gave itself, or `name`.
    pub label: String,
    /// Memory of its own, in bytes (what ending it gives back).
    pub memory: u64,
    /// Pages it shares with others: mapped files, shared memory.
    pub shared: u64,
}

/// The running programs, without their memory (counting it walks their
/// page tables: [`processes_with_memory`]).
pub fn processes() -> Vec<ProcInfo> {
    PROCS
        .lock()
        .iter()
        .filter(|(_, p)| p.state == State::Running)
        .map(|(&pid, p)| ProcInfo {
            pid,
            name: p.name.clone(),
            label: p.label.clone().unwrap_or_else(|| p.name.clone()),
            memory: 0,
            shared: 0,
        })
        .collect()
}

/// The memory of process `pid`: its own and what it shares, in bytes.
pub fn memory_of(pid: u32) -> (u64, u64) {
    let procs = PROCS.lock();
    let cr3 = procs.get(&pid).filter(|p| !p.shared_vm).map_or(0, |p| p.cr3);
    if cr3 == 0 {
        (0, 0)
    } else {
        crate::mem::paging::resident(cr3)
    }
}

/// The running programs and the memory each has.
pub fn processes_with_memory() -> Vec<ProcInfo> {
    let procs = PROCS.lock();
    procs
        .iter()
        .filter(|(_, p)| p.state == State::Running)
        .map(|(&pid, p)| {
            // A vfork child runs in its parent's memory: none of it is its own.
            let (memory, shared) = if p.shared_vm || p.cr3 == 0 { (0, 0) } else { crate::mem::paging::resident(p.cr3) };
            let name = p.name.clone();
            let label = p.label.clone().unwrap_or_else(|| name.clone());
            ProcInfo { pid, label, name, memory, shared }
        })
        .collect()
}

/// Replies of `HTTP` too long for the program's buffer, until `HTTP_READ`.
static HTTP_LEFT: IrqLock<Vec<(u32, Vec<u8>)>> = IrqLock::new(Vec::new());

/// Sends a request in `HTTP`'s text form and gives the reply in the same
/// form (status line, headers, empty line, body).
fn http_request(req: &[u8]) -> Result<Vec<u8>, Error> {
    let split = req.windows(2).position(|w| w == b"\n\n").ok_or(Error::InvalidName)?;
    let head = core::str::from_utf8(&req[..split]).map_err(|_| Error::InvalidName)?;
    let mut lines = head.split('\n');
    let (method, url) = lines.next().and_then(|l| l.split_once(' ')).ok_or(Error::InvalidName)?;
    if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")
        || !(url.starts_with("http://") || url.starts_with("https://"))
    {
        return Err(Error::InvalidName);
    }
    let pairs: Vec<(&str, &str)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim(), v.trim())).collect();
    let body = &req[split + 2..];
    let request = crate::net::http::Request { method, url, headers: &pairs, body: (!body.is_empty() || method != "GET").then_some(body) };
    let res = crate::net::http::fetch(&request, &mut |_, _| !kill_requested()).map_err(|_| Error::Io)?;
    let mut out = alloc::format!("{}\n", res.status).into_bytes();
    for (k, v) in &res.headers {
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.push(b'\n');
    }
    out.push(b'\n');
    out.extend_from_slice(&res.body);
    Ok(out)
}
