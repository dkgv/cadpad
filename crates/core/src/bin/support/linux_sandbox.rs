//! Linux worker sandbox. The guardian prepares the policy before it starts the
//! worker; the worker's child process applies it to itself between fork and
//! exec, after the anchor has split off. Guardian and anchor stay outside.
//!
//! - Landlock limits files: read the runtime, source and system libraries,
//!   write only the cache, execute only the worker and its dynamic loader.
//! - seccomp allows the system calls a single multithreaded computation needs.
//!   Sockets, new processes, tracing, signals to other processes and metadata
//!   changes, which Landlock does not cover, are refused.
//!
//! Any missing piece is an error: the worker is then never executed.
use std::{
    ffi::{CStr, CString, OsStr, OsString},
    io,
    mem::size_of,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

/// Roots named by the app on the guardian's command line.
#[derive(Default)]
pub struct Roots {
    runtime: Option<PathBuf>,
    cache: Option<PathBuf>,
    source: Option<PathBuf>,
}
impl Roots {
    /// Consume one `--sandbox-*` flag and its value. `false` leaves other
    /// flags to the caller.
    pub fn accept(
        &mut self,
        flag: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
    ) -> io::Result<bool> {
        let slot = match flag.to_str() {
            Some("--sandbox-runtime") => &mut self.runtime,
            Some("--sandbox-cache") => &mut self.cache,
            Some("--sandbox-source") => &mut self.source,
            _ => return Ok(false),
        };
        let path = args.next().map(PathBuf::from).filter(|p| p.is_absolute());
        match path {
            Some(path) if slot.is_none() => *slot = Some(path),
            _ => return Err(invalid("Invalid sandbox root")),
        }
        Ok(true)
    }
    /// Install the policy on `command`. Without any root the caller asked for
    /// the trusted-test bypass; an incomplete set is an error.
    pub fn apply(self, command: &mut Command, executable: &Path) -> io::Result<()> {
        match (self.runtime, self.cache, self.source) {
            (None, None, None) => Ok(()),
            (Some(runtime), Some(cache), source) => {
                install(command, executable, &runtime, &cache, source.as_deref())
            }
            _ => Err(invalid("Incomplete sandbox roots")),
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

mod access {
    pub const EXECUTE: u64 = 1 << 0;
    pub const WRITE_FILE: u64 = 1 << 1;
    pub const READ_FILE: u64 = 1 << 2;
    pub const READ_DIR: u64 = 1 << 3;
    pub const REMOVE_DIR: u64 = 1 << 4;
    pub const REMOVE_FILE: u64 = 1 << 5;
    pub const MAKE_DIR: u64 = 1 << 7;
    pub const MAKE_REG: u64 = 1 << 8;
    /// Every right of the first Landlock version (Linux 5.13).
    pub const VERSION_1: u64 = (1 << 13) - 1;
    pub const REFER: u64 = 1 << 13;
    pub const TRUNCATE: u64 = 1 << 14;
    pub const IOCTL_DEV: u64 = 1 << 15;

    /// Rights that apply to a file itself; the kernel rejects others on files.
    pub const FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;
    pub const READ: u64 = READ_FILE | READ_DIR;
    pub const WRITE: u64 =
        READ | WRITE_FILE | REMOVE_DIR | REMOVE_FILE | MAKE_DIR | MAKE_REG | REFER | TRUNCATE;
}

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
}
// The kernel ABI structure is packed; the descriptor directly follows the mask.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}
const CREATE_RULESET_VERSION: libc::c_ulong = 1;
const RULE_PATH_BENEATH: libc::c_ulong = 1;

/// Rights known to a Landlock version. Asking an older kernel for a newer
/// right fails, so the policy only names what this kernel can enforce. What
/// version 1 leaves out is covered elsewhere: moves between directories are
/// always refused there, and the seccomp filter refuses `truncate` by path.
fn handled(version: i64) -> u64 {
    let mut rights = access::VERSION_1;
    if version >= 2 {
        rights |= access::REFER;
    }
    if version >= 3 {
        rights |= access::TRUNCATE;
    }
    if version >= 5 {
        rights |= access::IOCTL_DEV;
    }
    rights
}

struct Ruleset {
    fd: OwnedFd,
    handled: u64,
}
impl Ruleset {
    fn new() -> io::Result<Self> {
        // SAFETY: the version query takes no attributes and only returns a number.
        let version = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                CREATE_RULESET_VERSION,
            )
        };
        if version < 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this Linux kernel does not provide Landlock, which Cadpad needs to isolate model builds. Use Linux 5.13 or later with Landlock enabled",
            ));
        }
        let handled = handled(version);
        let attr = RulesetAttr {
            handled_access_fs: handled,
        };
        // SAFETY: attr is live and its exact size is passed. Success returns a
        // new close-on-exec descriptor owned here.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                size_of::<RulesetAttr>(),
                0 as libc::c_ulong,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: the kernel just returned this descriptor.
            fd: unsafe { OwnedFd::from_raw_fd(fd as i32) },
            handled,
        })
    }
    fn allow(&self, path: &Path, rights: u64) -> io::Result<()> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        allow_raw(self.fd.as_raw_fd(), &path, rights & self.handled)
    }
    /// System files differ between distributions; an absent one grants nothing.
    fn allow_present(&self, path: &str, rights: u64) -> io::Result<()> {
        match self.allow(Path::new(path), rights) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Async-signal-safe: system calls and stack data only.
fn allow_raw(ruleset: i32, path: &CStr, mut rights: u64) -> io::Result<()> {
    // SAFETY: path is NUL-terminated, stat is fully written on success, and the
    // descriptor is closed on every path after it was opened.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut stat = std::mem::zeroed::<libc::stat>();
        let mut result = libc::fstat(fd, &mut stat) as i64;
        if result == 0 {
            if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
                rights &= access::FILE;
            }
            let rule = PathBeneathAttr {
                allowed_access: rights,
                parent_fd: fd,
            };
            result = libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset,
                RULE_PATH_BENEATH,
                &rule as *const PathBeneathAttr,
                0 as libc::c_ulong,
            );
        }
        let error = io::Error::last_os_error();
        libc::close(fd);
        if result != 0 { Err(error) } else { Ok(()) }
    }
}

/// The dynamic loader named by a 64-bit little-endian ELF executable. The
/// kernel executes it on the worker's behalf, so it needs the execute right.
fn elf_interpreter(executable: &Path) -> io::Result<Option<PathBuf>> {
    use std::io::{Read, Seek, SeekFrom};
    let malformed = || invalid("The worker is not a supported ELF executable");
    let mut file = std::fs::File::open(executable)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if header[..6] != *b"\x7fELF\x02\x01" {
        return Err(malformed());
    }
    let u16_at = |bytes: &[u8], at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u64_at =
        |bytes: &[u8], at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let (offset, entry, count) = (
        u64_at(&header, 32),
        u16_at(&header, 54),
        u16_at(&header, 56),
    );
    if entry != 56 {
        return Err(malformed());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut table = vec![0u8; usize::from(entry) * usize::from(count)];
    file.read_exact(&mut table)?;
    const PT_INTERP: [u8; 4] = 3u32.to_le_bytes();
    let Some(segment) = table.chunks_exact(56).find(|p| p[..4] == PT_INTERP) else {
        return Ok(None);
    };
    let (offset, length) = (u64_at(segment, 8), u64_at(segment, 32));
    if !(2..=4096).contains(&length) {
        return Err(malformed());
    }
    let mut name = vec![0u8; length as usize];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut name)?;
    let name = CStr::from_bytes_until_nul(&name).map_err(|_| malformed())?;
    Ok(Some(PathBuf::from(OsStr::from_bytes(name.to_bytes()))))
}

fn install(
    command: &mut Command,
    executable: &Path,
    runtime: &Path,
    cache: &Path,
    source: Option<&Path>,
) -> io::Result<()> {
    let ruleset = Ruleset::new()?;
    ruleset.allow(runtime, access::READ)?;
    ruleset.allow(executable, access::READ | access::EXECUTE)?;
    if let Some(loader) = elf_interpreter(executable)? {
        ruleset.allow(&loader, access::READ | access::EXECUTE)?;
    }
    if let Some(source) = source {
        ruleset.allow(source, access::READ)?;
    }
    ruleset.allow(cache, access::WRITE)?;
    for directory in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/usr/share/zoneinfo",
        "/nix/store",
        // Read by available_parallelism and the C library's processor count.
        "/sys/fs/cgroup",
        "/sys/devices/system/cpu",
    ] {
        ruleset.allow_present(directory, access::READ)?;
    }
    for file in ["/etc/ld.so.cache", "/etc/localtime"] {
        ruleset.allow_present(file, access::READ)?;
    }
    for device in ["/dev/zero", "/dev/random", "/dev/urandom"] {
        ruleset.allow_present(device, access::READ)?;
    }
    ruleset.allow_present(
        "/dev/null",
        access::READ | access::WRITE_FILE | access::TRUNCATE,
    )?;

    let (mut filter, own_pid) = seccomp::filter()?;
    let handled = ruleset.handled;
    // SAFETY: the hook only makes system calls and writes into memory that was
    // allocated before the fork.
    unsafe {
        command.pre_exec(move || {
            let ruleset = ruleset.fd.as_raw_fd();
            // The worker's own process entry only exists now. It holds its
            // control group (CPU quota) and its own memory map.
            allow_raw(ruleset, c"/proc/self", access::READ & handled)?;
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(
                    libc::SYS_landlock_restrict_self,
                    ruleset,
                    0 as libc::c_ulong,
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            // exec keeps the process ID, so signals can be limited to it.
            filter[own_pid].k = libc::getpid() as u32;
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_mut_ptr(),
            };
            if libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program as *const libc::sock_fprog,
                0,
                0,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// Allow-list system call filter, as classic BPF over `struct seccomp_data`.
mod seccomp {
    use std::io;

    const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JUMP_EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const JUMP_ABOVE: u16 = (libc::BPF_JMP | libc::BPF_JGT | libc::BPF_K) as u16;
    const JUMP_ANY_BIT: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
    const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;

    const NUMBER: u32 = 0;
    const ARCHITECTURE: u32 = 4;
    /// Low half of argument `index`; both supported targets are little-endian.
    const fn argument(index: u32) -> u32 {
        16 + 8 * index
    }
    const fn refuse(error: i32) -> u32 {
        libc::SECCOMP_RET_ERRNO | error as u32
    }

    #[cfg(target_arch = "x86_64")]
    const AUDIT_ARCHITECTURE: Option<u32> = Some(0xc000_003e);
    #[cfg(target_arch = "aarch64")]
    const AUDIT_ARCHITECTURE: Option<u32> = Some(0xc000_00b7);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const AUDIT_ARCHITECTURE: Option<u32> = None;

    /// Highest number the list below was reviewed against. Newer calls, and the
    /// x32 calls above them, report "not implemented" so that a newer C library
    /// falls back to the call it replaces.
    const LAST_REVIEWED: u32 = 462;

    const ALLOWED: &[libc::c_long] = &[
        // Files. Landlock decides which.
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_pread64,
        libc::SYS_pwrite64,
        libc::SYS_openat,
        libc::SYS_close,
        libc::SYS_close_range,
        libc::SYS_lseek,
        libc::SYS_fstat,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_statfs,
        libc::SYS_fstatfs,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_readlinkat,
        libc::SYS_getdents64,
        libc::SYS_getcwd,
        libc::SYS_mkdirat,
        libc::SYS_unlinkat,
        libc::SYS_renameat2,
        libc::SYS_ftruncate,
        libc::SYS_fsync,
        libc::SYS_fdatasync,
        libc::SYS_copy_file_range,
        libc::SYS_sendfile,
        libc::SYS_fadvise64,
        libc::SYS_dup,
        libc::SYS_dup3,
        libc::SYS_ppoll,
        // Memory.
        libc::SYS_brk,
        libc::SYS_mmap,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_mprotect,
        libc::SYS_madvise,
        // Threads, time and the process itself.
        libc::SYS_execve,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_futex,
        libc::SYS_set_robust_list,
        libc::SYS_set_tid_address,
        libc::SYS_rseq,
        libc::SYS_membarrier,
        libc::SYS_sched_yield,
        libc::SYS_sched_getaffinity,
        libc::SYS_nanosleep,
        libc::SYS_clock_nanosleep,
        libc::SYS_clock_gettime,
        libc::SYS_clock_getres,
        libc::SYS_gettimeofday,
        libc::SYS_getrandom,
        libc::SYS_getpid,
        libc::SYS_getppid,
        libc::SYS_gettid,
        libc::SYS_getuid,
        libc::SYS_geteuid,
        libc::SYS_getgid,
        libc::SYS_getegid,
        libc::SYS_getrusage,
        libc::SYS_sysinfo,
        libc::SYS_uname,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_restart_syscall,
        // Calls that aarch64 never had.
        #[cfg(target_arch = "x86_64")]
        libc::SYS_open,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_stat,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_lstat,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_access,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_readlink,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_mkdir,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_rmdir,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_unlink,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_rename,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_dup2,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_poll,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_time,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_arch_prctl,
        // Superseded by renameat2, but still what some C libraries call.
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        libc::SYS_renameat,
    ];
    /// Calls limited to one of a few values of one argument.
    const LIMITED: &[(libc::c_long, u32, &[u32])] = &[
        // Thread names, and names for the allocator's memory.
        (libc::SYS_prctl, 0, &[libc::PR_SET_NAME as u32, 0x5356_4d41]),
        // No F_SETOWN or F_SETSIG: those direct signals at other processes.
        (
            libc::SYS_fcntl,
            1,
            &[
                libc::F_DUPFD as u32,
                libc::F_DUPFD_CLOEXEC as u32,
                libc::F_GETFD as u32,
                libc::F_SETFD as u32,
                libc::F_GETFL as u32,
                libc::F_SETFL as u32,
            ],
        ),
        (
            libc::SYS_ioctl,
            1,
            &[libc::TCGETS as u32, libc::FIOCLEX as u32],
        ),
        // Its own limits only. Raising a hard limit needs a privilege it lacks.
        (libc::SYS_prlimit64, 0, &[0]),
    ];

    const fn statement(code: u16, k: u32) -> libc::sock_filter {
        libc::sock_filter {
            code,
            jt: 0,
            jf: 0,
            k,
        }
    }
    const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
        libc::sock_filter { code, jt, jf, k }
    }

    /// The program and the index of the instruction whose constant must become
    /// the worker's process ID.
    pub fn filter() -> io::Result<(Vec<libc::sock_filter>, usize)> {
        let architecture = AUDIT_ARCHITECTURE.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Cadpad cannot isolate model builds on this processor type",
            )
        })?;
        let allow = statement(RETURN, libc::SECCOMP_RET_ALLOW);
        let mut program = vec![
            statement(LOAD, ARCHITECTURE),
            jump(JUMP_EQUAL, architecture, 1, 0),
            statement(RETURN, libc::SECCOMP_RET_KILL_PROCESS),
            statement(LOAD, NUMBER),
            jump(JUMP_ABOVE, LAST_REVIEWED, 0, 1),
            statement(RETURN, refuse(libc::ENOSYS)),
            // Its flags are behind a pointer, out of a filter's reach. The C
            // library then uses clone, whose flags are checked below.
            jump(JUMP_EQUAL, libc::SYS_clone3 as u32, 0, 1),
            statement(RETURN, refuse(libc::ENOSYS)),
        ];
        for number in ALLOWED {
            program.push(jump(JUMP_EQUAL, *number as u32, 0, 1));
            program.push(allow);
        }
        for (number, index, values) in LIMITED {
            // Skip this block for other calls: load, compare each, refuse.
            program.push(jump(JUMP_EQUAL, *number as u32, 0, 2 + 2 * values.len() as u8));
            program.push(statement(LOAD, argument(*index)));
            for value in *values {
                program.push(jump(JUMP_EQUAL, *value, 0, 1));
                program.push(allow);
            }
            program.push(statement(RETURN, refuse(libc::EPERM)));
        }
        // New threads, never new processes.
        program.extend([
            jump(JUMP_EQUAL, libc::SYS_clone as u32, 0, 4),
            statement(LOAD, argument(0)),
            jump(JUMP_ANY_BIT, libc::CLONE_THREAD as u32, 0, 1),
            allow,
            statement(RETURN, refuse(libc::EPERM)),
        ]);
        // abort() signals the calling thread of this process.
        program.extend([
            jump(JUMP_EQUAL, libc::SYS_tgkill as u32, 0, 4),
            statement(LOAD, argument(0)),
            jump(JUMP_EQUAL, u32::MAX, 0, 1),
            allow,
            statement(RETURN, refuse(libc::EPERM)),
        ]);
        let own_pid = program.len() - 3;
        program.push(statement(RETURN, refuse(libc::EPERM)));
        Ok((program, own_pid))
    }
}
