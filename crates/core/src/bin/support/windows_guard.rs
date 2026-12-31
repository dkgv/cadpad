//! Windows lifetime owner and sandbox of one CAD process.
//!
//! The worker runs in an AppContainer without capabilities for the network and
//! in a Job Object that allows one process. The job closes with this guardian,
//! and the app keeps the guardian in a job of its own, so neither a crash of the
//! app nor of the guardian leaves a worker behind.
//!
//! Access is granted to container identities that nobody else uses:
//! - The container is named after the cache directory, so a worker reaches only
//!   its own cache. The grant sits on that directory and its source and
//!   disappears with them. The guardian owns the temporary profile.
//! - Runtime files are granted to one Cadpad capability, once per installation.
use crate::worker_limits::{self, Limits, REPORT_EXIT_CODE, REPORT_PREFIX, Report};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, INVALID_HANDLE_VALUE,
            LocalFree, SetHandleInformation, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::{
            ACL,
            Authorization::{
                DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetExplicitEntriesFromAclW,
                GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
                TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
            },
            DACL_SECURITY_INFORMATION, DeriveCapabilitySidsFromName, EqualSid, FreeSid,
            Isolation::{
                CreateAppContainerProfile, DeleteAppContainerProfile,
                DeriveAppContainerSidFromAppContainerName,
            },
            PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
        },
        Storage::FileSystem::{
            DELETE, FILE_APPEND_DATA, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
        },
        System::{
            Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
            JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP,
                JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
                JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
                JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
                JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_BASIC_UI_RESTRICTIONS,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
                JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            SystemServices::SE_GROUP_ENABLED,
            Threading::{
                CREATE_NO_WINDOW, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
                GetProcessTimes, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                OpenProcess, PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForMultipleObjects,
                WaitForSingleObject,
            },
        },
    },
    core::PWSTR,
};

/// Windows has no name for this value in its headers' generated constants.
const PROCESS_CREATION_CHILD_PROCESS_RESTRICTED: u32 = 1;
const SUB_CONTAINERS_AND_OBJECTS: u32 = 3;
const INHERIT_ONLY: u32 = 8;
const RUNTIME_CAPABILITY: &str = "cadpadWorkerRuntime";

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}
fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn check_code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

#[derive(Default)]
struct Options {
    limits: Limits,
    parent: Option<u32>,
    runtime: Option<PathBuf>,
    cache: Option<PathBuf>,
    source: Option<PathBuf>,
    command: Vec<OsString>,
}
impl Options {
    fn parse(mut args: impl Iterator<Item = OsString>) -> io::Result<Self> {
        let error = || {
            invalid(
                "Expected --parent-pid <pid> [--cpu-time-ms <n>] [--memory-bytes <n>] [--sandbox-runtime <dir> --sandbox-cache <dir> [--sandbox-source <dir>]] -- <absolute executable> [args]",
            )
        };
        let mut options = Self::default();
        loop {
            let flag = args.next().ok_or_else(error)?;
            if flag == "--" {
                break;
            }
            let value = args.next().ok_or_else(error)?;
            let number = || value.to_str().and_then(|v| v.parse::<u64>().ok()).ok_or_else(error);
            let directory = || {
                let path = PathBuf::from(&value);
                path.is_absolute().then_some(path).ok_or_else(error)
            };
            match flag.to_str() {
                Some("--parent-pid") => {
                    options.parent = Some(u32::try_from(number()?).map_err(|_| error())?)
                }
                Some("--cpu-time-ms") => options.limits.cpu_time_ms = number()?,
                Some("--memory-bytes") => options.limits.memory_bytes = number()?,
                Some("--sandbox-runtime") => options.runtime = Some(directory()?),
                Some("--sandbox-cache") => options.cache = Some(directory()?),
                Some("--sandbox-source") => options.source = Some(directory()?),
                _ => return Err(error()),
            }
        }
        options.limits.validate()?;
        options.command = args.collect();
        if !options.command.first().is_some_and(|path| Path::new(path).is_absolute()) {
            return Err(error());
        }
        Ok(options)
    }
}

/// A security identifier and the function that releases it.
struct Sid(PSID, unsafe fn(PSID));
impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: the identifier came from the API that pairs with this release.
        unsafe { (self.1)(self.0) }
    }
}
unsafe fn free_local(sid: PSID) {
    unsafe { LocalFree(sid as HLOCAL) };
}
unsafe fn free_container(sid: PSID) {
    unsafe { FreeSid(sid) };
}

struct Profile(Vec<u16>);
impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: this is the NUL-terminated name registered by this guardian.
        unsafe { DeleteAppContainerProfile(self.0.as_ptr()) };
    }
}

struct Container {
    _profile: Option<Profile>,
    identity: Sid,
    capability: Sid,
}
impl Container {
    fn for_cache(cache: &Path) -> io::Result<Self> {
        let digest = Sha256::digest(
            cache
                .as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let name = digest[..16]
            .iter()
            .fold(String::from("Cadpad.Worker."), |name, byte| {
                format!("{name}{byte:02x}")
            });
        let name = wide(OsStr::new(&name));
        let mut identity: PSID = null_mut();
        // A derived SID alone does not provision the profile used at process startup.
        // SAFETY: all strings are NUL-terminated and the output slot is writable.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut identity,
            )
        };
        const ALREADY_EXISTS: i32 = 0x800700B7u32 as i32; // HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)
        let profile = if result == ALREADY_EXISTS {
            // Another guardian may own this profile. Leave cleanup to its creator.
            // SAFETY: the name and output slot are still live.
            let result = unsafe {
                DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut identity)
            };
            if result < 0 {
                return Err(io::Error::from_raw_os_error(result));
            }
            None
        } else if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        } else {
            Some(Profile(name))
        };
        Ok(Self {
            _profile: profile,
            identity: Sid(identity, free_container),
            capability: Self::runtime_capability()?,
        })
    }
    fn runtime_capability() -> io::Result<Sid> {
        let name = wide(OsStr::new(RUNTIME_CAPABILITY));
        let (mut groups, mut capabilities): (*mut PSID, *mut PSID) = (null_mut(), null_mut());
        let (mut group_count, mut capability_count) = (0, 0);
        // SAFETY: success returns two arrays of identifiers. Every element and
        // both arrays are released with LocalFree, except the one kept.
        unsafe {
            check(DeriveCapabilitySidsFromName(
                name.as_ptr(),
                &mut groups,
                &mut group_count,
                &mut capabilities,
                &mut capability_count,
            ))?;
            let kept = (capability_count > 0).then(|| *capabilities);
            for index in 1..capability_count as usize {
                free_local(*capabilities.add(index));
            }
            for index in 0..group_count as usize {
                free_local(*groups.add(index));
            }
            LocalFree(capabilities as HLOCAL);
            LocalFree(groups as HLOCAL);
            kept.map(|sid| Sid(sid, free_local))
                .ok_or_else(|| io::Error::other("Windows returned no capability identity"))
        }
    }
}

/// One access entry for a container identity.
#[derive(Clone, Copy)]
struct Access {
    sid: PSID,
    mode: i32,
    rights: u32,
    inheritance: u32,
}
/// Add entries to a file or directory, keeping all existing ones. Unchanged
/// permissions are not written again: that would revisit every file below.
fn add_access(path: &Path, entries: &[Access]) -> io::Result<()> {
    let name = wide(path.as_os_str());
    let mut acl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: outputs are valid pointers. The descriptor owns `acl` and is
    // released exactly once, after the last use of `acl`.
    unsafe {
        check_code(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        ))?;
        let result = (|| {
            if has_access(acl, entries)? {
                return Ok(());
            }
            let explicit: Vec<EXPLICIT_ACCESS_W> = entries
                .iter()
                .map(|entry| {
                    let mut access = std::mem::zeroed::<EXPLICIT_ACCESS_W>();
                    access.grfAccessPermissions = entry.rights;
                    access.grfAccessMode = entry.mode;
                    access.grfInheritance = entry.inheritance;
                    access.Trustee.TrusteeForm = TRUSTEE_IS_SID;
                    access.Trustee.TrusteeType = TRUSTEE_IS_UNKNOWN;
                    access.Trustee.ptstrName = entry.sid as PWSTR;
                    access
                })
                .collect();
            let mut updated: *mut ACL = null_mut();
            check_code(SetEntriesInAclW(
                explicit.len() as u32,
                explicit.as_ptr(),
                acl,
                &mut updated,
            ))?;
            let written = check_code(SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                updated,
                null(),
            ));
            LocalFree(updated as HLOCAL);
            written
        })();
        LocalFree(descriptor as HLOCAL);
        result
    }
}
/// SAFETY: `acl` is null or a live access list, and every entry's SID is live.
unsafe fn has_access(acl: *const ACL, wanted: &[Access]) -> io::Result<bool> {
    if acl.is_null() {
        return Ok(false);
    }
    let mut count = 0;
    let mut list: *mut EXPLICIT_ACCESS_W = null_mut();
    unsafe {
        check_code(GetExplicitEntriesFromAclW(acl, &mut count, &mut list))?;
        let present = if count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(list, count as usize)
        };
        let found = wanted.iter().all(|want| {
            present.iter().any(|have| {
                have.Trustee.TrusteeForm == TRUSTEE_IS_SID
                    && EqualSid(have.Trustee.ptstrName as PSID, want.sid) != 0
                    && have.grfAccessMode == want.mode
                    && have.grfAccessPermissions == want.rights
                    // An inherited allow grants the same effective access on the image.
                    && (have.grfInheritance == want.inheritance
                        || (want.mode == GRANT_ACCESS
                            && want.inheritance == 0
                            && have.grfInheritance == windows_sys::Win32::Security::INHERITED_ACE))
            })
        });
        LocalFree(list as HLOCAL);
        Ok(found)
    }
}

const READ: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
const WRITE: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE;

fn grant_roots(container: &Container, options: &Options, cache: &Path) -> io::Result<()> {
    let allow = |sid: &Sid, rights, inheritance| Access {
        sid: sid.0,
        mode: GRANT_ACCESS,
        rights,
        inheritance,
    };
    // Entries of the cache may be deleted, the cache directory itself may not.
    // Neither includes the right to delete a child regardless of the child's
    // own permissions, which the lease below depends on.
    add_access(
        cache,
        &[
            allow(&container.identity, WRITE | FILE_GENERIC_EXECUTE, 0),
            allow(
                &container.identity,
                WRITE | DELETE,
                SUB_CONTAINERS_AND_OBJECTS | INHERIT_ONLY,
            ),
        ],
    )?;
    // Keep the collector's marker intact.
    add_access(
        &cache.join(".lease"),
        &[Access {
            sid: container.identity.0,
            mode: DENY_ACCESS,
            rights: FILE_WRITE_DATA
                | FILE_APPEND_DATA
                | FILE_WRITE_ATTRIBUTES
                | FILE_WRITE_EA
                | DELETE
                | WRITE_DAC
                | WRITE_OWNER,
            inheritance: 0,
        }],
    )?;
    if let Some(source) = &options.source {
        add_access(
            source,
            &[allow(&container.identity, READ, SUB_CONTAINERS_AND_OBJECTS)],
        )?;
    }
    if let Some(runtime) = &options.runtime {
        // An extracted or replaced executable may not inherit the directory ACL.
        // Check the image itself even when the runtime grant is already present.
        let granted = add_access(
            runtime,
            &[allow(&container.capability, READ, SUB_CONTAINERS_AND_OBJECTS)],
        )
        .and_then(|()| {
            add_access(
                Path::new(&options.command[0]),
                &[allow(&container.capability, READ, 0)],
            )
        });
        // A machine-wide installation is not ours to change. Windows already
        // lets every container read Program Files; if this folder is
        // unreadable after all, starting the worker fails.
        if let Err(error) = granted
            && error.kind() != io::ErrorKind::PermissionDenied
        {
            return Err(error);
        }
    }
    Ok(())
}

struct Job(OwnedHandle);
impl Job {
    fn new(limits: Limits, contained: bool) -> io::Result<Self> {
        // SAFETY: an unnamed job with default security; each information
        // structure is passed with its own class and exact size.
        unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(OwnedHandle::from_raw_handle(handle as RawHandle));
            let set = |class: JOBOBJECTINFOCLASS, data: *const std::ffi::c_void, size: usize| {
                check(SetInformationJobObject(handle, class, data, size as u32))
            };
            let mut extended = std::mem::zeroed::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>();
            // A crash ends the worker without an error dialog. Sampling reports
            // a memory limit properly; the job stops growth between samples.
            extended.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
                | JOB_OBJECT_LIMIT_JOB_MEMORY;
            extended.JobMemoryLimit =
                usize::try_from(limits.memory_bytes.saturating_add(limits.memory_bytes / 4))
                    .unwrap_or(usize::MAX);
            if contained {
                extended.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                extended.BasicLimitInformation.ActiveProcessLimit = 1;
            }
            set(
                JobObjectExtendedLimitInformation,
                (&raw const extended).cast(),
                size_of_val(&extended),
            )?;
            if contained {
                let interface = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                    UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                        | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                        | JOB_OBJECT_UILIMIT_EXITWINDOWS
                        | JOB_OBJECT_UILIMIT_GLOBALATOMS
                        | JOB_OBJECT_UILIMIT_HANDLES
                        | JOB_OBJECT_UILIMIT_READCLIPBOARD
                        | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
                };
                set(
                    JobObjectBasicUIRestrictions,
                    (&raw const interface).cast(),
                    size_of_val(&interface),
                )?;
            }
            Ok(job)
        }
    }
}

/// Process creation attributes. Values are referenced, not copied, so callers
/// keep them alive until the process has been created.
struct Attributes(Vec<usize>);
impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: the first call only reports the size. The buffer is aligned
        // for pointers and at least that large.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size);
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            check(InitializeProcThreadAttributeList(
                list.as_mut_ptr().cast(),
                count,
                0,
                &mut size,
            ))?;
            Ok(Self(list))
        }
    }
    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
    /// SAFETY: `value` must stay valid until the process has been created.
    unsafe fn set<T: ?Sized>(&mut self, attribute: u32, value: &T) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                (&raw const *value).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the list was initialized by `new`.
        unsafe { DeleteProcThreadAttributeList(self.list()) }
    }
}

/// Quote arguments so that the C runtime's parser returns them unchanged.
fn command_line(arguments: &[OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut line = Vec::new();
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            line.push(b' ' as u16);
        }
        line.push(QUOTE);
        let mut backslashes = 0;
        for unit in argument.encode_wide() {
            if unit == 0 {
                return Err(invalid("Worker arguments cannot contain NUL"));
            }
            if unit == BACKSLASH {
                backslashes += 1;
                continue;
            }
            // Backslashes are literal except before a quote.
            let count = if unit == QUOTE { backslashes * 2 + 1 } else { backslashes };
            line.extend(std::iter::repeat_n(BACKSLASH, count));
            backslashes = 0;
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

struct Child {
    process: OwnedHandle,
    pid: u32,
}

fn spawn(options: &Options, container: Option<&Container>, job: &Job) -> io::Result<Child> {
    let mut standard = [null_mut::<std::ffi::c_void>(); 3];
    for (slot, name) in standard
        .iter_mut()
        .zip([STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE])
    {
        // SAFETY: only looks up this process's handles and marks them inheritable.
        unsafe {
            *slot = GetStdHandle(name);
            if slot.is_null() || *slot == INVALID_HANDLE_VALUE {
                return Err(invalid("The worker needs all three standard streams"));
            }
            check(SetHandleInformation(*slot, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT))?;
        }
    }
    let program = wide(&options.command[0]);
    let mut line = command_line(&options.command)?;
    let jobs = [job.0.as_raw_handle() as HANDLE];
    let mut runtime = [SID_AND_ATTRIBUTES {
        Sid: container.map_or(null_mut(), |container| container.capability.0),
        Attributes: SE_GROUP_ENABLED as u32,
    }];
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: container.map_or(null_mut(), |container| container.identity.0),
        Capabilities: runtime.as_mut_ptr(),
        CapabilityCount: runtime.len() as u32,
        Reserved: 0,
    };
    let mut attributes = Attributes::new(4)?;
    // SAFETY: every attribute value above outlives the call. The new process
    // inherits exactly the listed handles, and both returned handles are owned.
    unsafe {
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &standard)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        if container.is_some() {
            attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
            attributes.set(
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
                &PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
            )?;
        }
        let mut startup = std::mem::zeroed::<STARTUPINFOEXW>();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = standard[0];
        startup.StartupInfo.hStdOutput = standard[1];
        startup.StartupInfo.hStdError = standard[2];
        startup.lpAttributeList = attributes.list();
        let mut created = std::mem::zeroed::<PROCESS_INFORMATION>();
        // The contained worker talks only over the inherited pipes. Avoid
        // initializing a hidden console inside the single-process AppContainer
        // job, where console startup can fail before the worker reaches main.
        let console = if container.is_some() {
            DETACHED_PROCESS
        } else {
            CREATE_NO_WINDOW
        };
        // The environment and working directory were prepared by the app.
        check(CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | console,
            null(),
            null(),
            &startup.StartupInfo,
            &mut created,
        ))?;
        CloseHandle(created.hThread);
        // The app must see the streams end when the worker does.
        CloseHandle(standard[0]);
        CloseHandle(standard[1]);
        Ok(Child {
            process: OwnedHandle::from_raw_handle(created.hProcess as RawHandle),
            pid: created.dwProcessId,
        })
    }
}

fn creation_time(process: HANDLE) -> io::Result<u64> {
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is live and the outputs are distinct.
    unsafe { check(GetProcessTimes(process, created, exited, kernel, user))? };
    Ok(u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime))
}
/// The app that started this guardian. A process with its ID that is younger
/// than the guardian is a different one: the app has already ended.
fn open_parent(pid: u32) -> io::Result<OwnedHandle> {
    // SAFETY: a non-null result is a new handle owned here.
    let parent = unsafe {
        let handle = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(handle as RawHandle)
    };
    // SAFETY: the pseudo handle of this process needs no release.
    let own = creation_time(unsafe { GetCurrentProcess() })?;
    if creation_time(parent.as_raw_handle() as HANDLE)? > own {
        return Err(io::Error::other("The app that started this worker has ended"));
    }
    Ok(parent)
}

fn run() -> io::Result<i32> {
    let options = Options::parse(std::env::args_os().skip(1))?;
    let parent = open_parent(options.parent.ok_or_else(|| invalid("Missing --parent-pid"))?)?;
    let container = match (&options.runtime, &options.cache, &options.source) {
        (None, None, None) => None,
        (Some(_), Some(cache), _) => {
            let container = Container::for_cache(cache)
                .map_err(|e| io::Error::new(e.kind(), format!("prepare sandbox profile: {e}")))?;
            grant_roots(&container, &options, cache)
                .map_err(|e| io::Error::new(e.kind(), format!("grant sandbox access: {e}")))?;
            Some(container)
        }
        _ => return Err(invalid("Incomplete sandbox roots")),
    };
    let job = Job::new(options.limits, container.is_some())?;
    let child = spawn(&options, container.as_ref(), &job).map_err(|e| {
        io::Error::new(e.kind(), format!("start worker {:?}: {e}", options.command[0]))
    })?;
    let process = child.process.as_raw_handle();
    let waited = [process as HANDLE, parent.as_raw_handle() as HANDLE];
    let report = loop {
        // SAFETY: both handles stay live for the duration of the wait.
        let event = unsafe { WaitForMultipleObjects(2, waited.as_ptr(), 0, 100) };
        if event == WAIT_OBJECT_0 {
            break None;
        }
        if event == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        if event != WAIT_TIMEOUT {
            // The app has ended. Closing the job ends the worker.
            return Ok(1);
        }
        match worker_limits::sample(process, child.pid, options.limits) {
            Ok(None) => {}
            Ok(report) => break report,
            Err(error) => {
                break Some(Report::MonitorUnavailable {
                    message: error.to_string(),
                });
            }
        }
    };
    let Some(report) = report else {
        let mut code = 0;
        // SAFETY: the process has exited and its handle is live.
        unsafe { check(GetExitCodeProcess(process as HANDLE, &mut code))? };
        if code != 0 {
            // Loader failures can occur before the worker can write to stderr.
            let _ = writeln!(io::stderr(), "CAD worker exited with status 0x{code:08X}");
        }
        let code = code as i32;
        // The worker cannot pass its own exit off as a guardian report.
        return Ok(if code == REPORT_EXIT_CODE { 1 } else { code });
    };
    // End the worker before reporting. Nothing else can then write to stderr, so
    // its last line is this guardian's, and the exit code says to look for it.
    // SAFETY: both handles are live.
    unsafe {
        check(TerminateJobObject(job.0.as_raw_handle() as HANDLE, 1))?;
        WaitForSingleObject(process as HANDLE, 5000);
    }
    let mut stderr = io::stderr().lock();
    writeln!(stderr, "\n{REPORT_PREFIX}{}", serde_json::to_string(&report)?)?;
    stderr.flush()?;
    Ok(REPORT_EXIT_CODE)
}

pub fn main() -> ! {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("CAD worker guardian: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_command_line() {
        let line = |arguments: &[&str]| {
            let arguments: Vec<OsString> = arguments.iter().map(Into::into).collect();
            let line = command_line(&arguments).unwrap();
            String::from_utf16(&line[..line.len() - 1]).unwrap()
        };
        assert_eq!(line(&[r"C:\a b\w.exe", ""]), r#""C:\a b\w.exe" """#);
        assert_eq!(line(&[r#"say "hi""#]), r#""say \"hi\"""#);
        assert_eq!(line(&[r"C:\dir\"]), r#""C:\dir\\""#);
        assert_eq!(line(&[r#"a\"b"#]), r#""a\\\"b""#);
    }
}
