//! Native resource policy, shared with the small guardian without linking CAD.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub operation_timeout_ms: u64,
    /// Budget of one `build` request. The effective build budget is the
    /// smaller of this and `operation_timeout_ms`.
    pub build_timeout_ms: u64,
    /// Lifetime CPU time of one worker, across all requests and idle threads.
    pub cpu_time_ms: u64,
    /// Sampled max(resident size, physical footprint), not virtual address space.
    pub memory_bytes: u64,
}
/// Environment override for [`Limits::build_timeout_ms`], in milliseconds.
pub const BUILD_TIMEOUT_ENV: &str = "CADPAD_BUILD_TIMEOUT_MS";
const DEFAULT_OPERATION_TIMEOUT_MS: u64 = 300_000;
/// A build request covers the complete assembly, including all its parts.
pub const DEFAULT_BUILD_TIMEOUT_MS: u64 = DEFAULT_OPERATION_TIMEOUT_MS;
/// The native worker builds up to eight parts at once, so CPU time runs up to
/// eight times faster than the clock; 15 minutes on every one of those threads.
const DEFAULT_CPU_TIME_MS: u64 = 8 * 900_000;
fn configured_build_timeout_ms() -> u64 {
    std::env::var(BUILD_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0 && *value <= u64::from(u32::MAX))
        .unwrap_or(DEFAULT_BUILD_TIMEOUT_MS)
}
const DEFAULT_MEMORY_BYTES: u64 = 8 * 1024 * 1024 * 1024;
#[cfg(target_os = "macos")]
fn default_memory_bytes() -> u64 {
    DEFAULT_MEMORY_BYTES
}
/// Without memory compression, a worker as large as the machine stops the whole
/// desktop, or makes the system end Cadpad instead of the worker.
#[cfg(not(target_os = "macos"))]
fn default_memory_bytes() -> u64 {
    #[cfg(windows)]
    use windows::physical_memory;
    #[cfg(target_os = "linux")]
    use linux::physical_memory;
    #[cfg(not(any(windows, target_os = "linux")))]
    fn physical_memory() -> Option<u64> {
        None
    }
    physical_memory().map_or(DEFAULT_MEMORY_BYTES, |total| {
        DEFAULT_MEMORY_BYTES.min(total / 4 * 3)
    })
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            operation_timeout_ms: DEFAULT_OPERATION_TIMEOUT_MS,
            build_timeout_ms: configured_build_timeout_ms(),
            cpu_time_ms: DEFAULT_CPU_TIME_MS,
            memory_bytes: default_memory_bytes(),
        }
    }
}
impl Limits {
    /// Time budget for one request of `method`.
    #[allow(dead_code)] // the guardian binary shares this file but never schedules requests
    pub fn budget_ms(&self, method: &str) -> u64 {
        if method == "build" {
            self.build_timeout_ms.min(self.operation_timeout_ms)
        } else {
            self.operation_timeout_ms
        }
    }
    pub fn validate(&self) -> std::io::Result<()> {
        if self.operation_timeout_ms == 0
            || self.operation_timeout_ms > u32::MAX.into()
            || self.build_timeout_ms == 0
            || self.build_timeout_ms > u32::MAX.into()
            || self.cpu_time_ms == 0
            || self.cpu_time_ms > u32::MAX.into()
            || self.memory_bytes == 0
            || self.memory_bytes > 1 << 50
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Worker resource limits must be positive and bounded",
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    CpuTimeMs,
    MemoryBytes,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Report {
    Limit {
        resource: Resource,
        limit: u64,
        observed: u64,
        pid: u32,
    },
    MonitorUnavailable {
        message: String,
    },
}
/// Raw resource counters of one process, in bytes and the system's CPU ticks
/// (Mach time on macOS, clock ticks on Linux).
#[cfg(any(target_os = "macos", target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ProcessUsage {
    /// User + system time of the process itself.
    own_ticks: u64,
    /// User + system time of its terminated, waited-for descendants.
    reaped_ticks: u64,
    resident: u64,
    footprint: u64,
}

/// Total ticks and memory of a process tree: the root first, then every live
/// descendant. The model's own forked children (the requirements evaluator's
/// pair pool and rebuilders) must count against the worker, so:
/// - CPU sums `own + reaped` over live processes; a process's reaped time
///   already contains its own finished descendants and nothing is counted twice.
/// - Memory is the root's max(resident, footprint) plus each descendant's
///   footprint only. Forked children share the parent's clean pages, which
///   resident size would count once per process; footprint is the private
///   (dirty or compressed) part and cannot over-report shared pages.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn tree_totals(root: ProcessUsage, descendants: &[ProcessUsage]) -> (u64, u64) {
    let ticks = std::iter::once(&root)
        .chain(descendants)
        .fold(0u64, |sum, u| {
            sum.saturating_add(u.own_ticks)
                .saturating_add(u.reaped_ticks)
        });
    let memory = descendants
        .iter()
        .fold(root.resident.max(root.footprint), |sum, u| {
            sum.saturating_add(u.footprint)
        });
    (ticks, memory)
}

/// Memory used by a worker and everything it forked, counted as `sample` does.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(dead_code)] // read by the app; the guardian binary shares this file
pub fn memory_bytes(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    use linux::{child_usage, descendants, usage_of};
    #[cfg(target_os = "macos")]
    use usage_of as child_usage;
    let root = usage_of(pid).ok()?;
    let children: Vec<ProcessUsage> = descendants(pid)
        .into_iter()
        .filter_map(|child| child_usage(child).ok())
        .collect();
    Some(tree_totals(root, &children).1)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[allow(dead_code)]
pub fn memory_bytes(_: u32) -> Option<u64> {
    None
}

/// Exit code of the Windows guardian when the last line of its stderr is a
/// report. It never passes this code on from the worker, so the worker cannot
/// forge one.
#[cfg(windows)]
pub const REPORT_EXIT_CODE: i32 = 0x4341_4450;
#[cfg(windows)]
pub const REPORT_PREFIX: &str = "CADPAD_GUARDIAN_REPORT ";
#[cfg(windows)]
impl Report {
    #[allow(dead_code)] // read by the app, written by the guardian
    pub fn from_guardian(stderr: &[u8]) -> Option<Self> {
        let line = stderr.trim_ascii_end().rsplit(|byte| *byte == b'\n').next()?;
        serde_json::from_slice(line.strip_prefix(REPORT_PREFIX.as_bytes())?).ok()
    }
}
#[cfg(windows)]
#[path = "worker_limits/windows.rs"]
mod windows;
#[cfg(windows)]
#[allow(unused_imports)] // used by the guardian binary, which shares this file
pub use windows::sample;
/// The limit a sample exceeds, if any. CPU time is reported before memory.
#[cfg(any(target_os = "linux", windows))]
#[allow(dead_code)] // only the guardian binary samples
fn exceeded(pid: u32, cpu_ms: u64, memory: u64, limits: Limits) -> Option<Report> {
    let (resource, limit, observed) = if cpu_ms >= limits.cpu_time_ms {
        (Resource::CpuTimeMs, limits.cpu_time_ms, cpu_ms)
    } else if memory >= limits.memory_bytes {
        (Resource::MemoryBytes, limits.memory_bytes, memory)
    } else {
        return None;
    };
    Some(Report::Limit {
        resource,
        limit,
        observed,
        pid,
    })
}
#[cfg(target_os = "linux")]
#[path = "worker_limits/linux.rs"]
mod linux;
#[cfg(target_os = "linux")]
#[allow(unused_imports)] // used by the guardian binary, which shares this file
pub use linux::sample;

#[cfg(target_os = "macos")]
fn usage_of(pid: u32) -> std::io::Result<ProcessUsage> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the V2 flavor writes exactly rusage_info_v2. The pointer cast is
    // libproc's rusage_info_t ABI, not an indirect pointer allocation.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V2,
            usage.as_mut_ptr().cast(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: successful libproc call initialized the V2 structure.
    let usage = unsafe { usage.assume_init() };
    Ok(ProcessUsage {
        own_ticks: usage.ri_user_time.saturating_add(usage.ri_system_time),
        reaped_ticks: usage
            .ri_child_user_time
            .saturating_add(usage.ri_child_system_time),
        resident: usage.ri_resident_size,
        footprint: usage.ri_phys_footprint,
    })
}

/// Upper bound on tracked descendants; a fork bomb stops growing the walk, not
/// the accounting of what was found (the memory cap still trips on it).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(dead_code)]
const MAX_TRACKED_DESCENDANTS: usize = 1024;

#[cfg(target_os = "macos")]
fn children_of(pid: u32) -> Vec<u32> {
    let mut buffer = vec![0 as libc::c_int; 64];
    loop {
        // SAFETY: the buffer is valid for the stated number of bytes and the
        // call writes at most that many.
        let found = unsafe {
            libc::proc_listchildpids(
                pid as libc::c_int,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int,
            )
        };
        if found <= 0 {
            return Vec::new();
        }
        // libproc returns the number of pids, not bytes. A full buffer may
        // have truncated the list: grow and ask again.
        let found = found as usize;
        if found >= buffer.len() && buffer.len() < MAX_TRACKED_DESCENDANTS * 2 {
            let grown = buffer.len() * 4;
            buffer.resize(grown, 0);
            continue;
        }
        return buffer[..found.min(buffer.len())]
            .iter()
            .filter(|child| **child > 0)
            .map(|child| *child as u32)
            .collect();
    }
}

/// Every live descendant of `pid`, breadth first.
#[cfg(target_os = "macos")]
fn descendants(pid: u32) -> Vec<u32> {
    let mut found: Vec<u32> = Vec::new();
    let mut queue = std::collections::VecDeque::from([pid]);
    while let Some(next) = queue.pop_front() {
        for child in children_of(next) {
            if found.len() >= MAX_TRACKED_DESCENDANTS {
                return found;
            }
            if child != pid && !found.contains(&child) {
                found.push(child);
                queue.push_back(child);
            }
        }
    }
    found
}

/// Sample the worker and everything it forked. Limits apply to the sum.
#[cfg(target_os = "macos")]
pub fn sample(pid: u32, limits: Limits) -> std::io::Result<Option<Report>> {
    let root = usage_of(pid)?;
    // A child can exit between listing and reading; it no longer counts.
    let children: Vec<ProcessUsage> = descendants(pid)
        .into_iter()
        .filter_map(|child| usage_of(child).ok())
        .collect();
    let (ticks, memory) = tree_totals(root, &children);
    // libc deprecates its Mach bindings in favor of a separate crate; retain
    // the pinned stable ABI here to keep the independent guardian's dependency
    // set unchanged. The OS API itself supplies the platform's conversion ratio.
    #[allow(deprecated)]
    let cpu_ms = {
        let mut timebase = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
        // SAFETY: the kernel fills this fixed-size Mach timebase structure.
        if unsafe { libc::mach_timebase_info(&mut timebase) } != 0 {
            None
        } else {
            cpu_millis(ticks, 0, timebase.numer, timebase.denom)
        }
    }
    .ok_or_else(|| std::io::Error::other("Unable to read the Mach CPU timebase"))?;
    Ok(if cpu_ms >= limits.cpu_time_ms {
        Some(Report::Limit {
            resource: Resource::CpuTimeMs,
            limit: limits.cpu_time_ms,
            observed: cpu_ms,
            pid,
        })
    } else if memory >= limits.memory_bytes {
        Some(Report::Limit {
            resource: Resource::MemoryBytes,
            limit: limits.memory_bytes,
            observed: memory,
            pid,
        })
    } else {
        None
    })
}

#[cfg(any(target_os = "macos", test))]
fn cpu_millis(user: u64, system: u64, numerator: u32, denominator: u32) -> Option<u64> {
    if numerator == 0 || denominator == 0 {
        return None;
    }
    let ticks = u128::from(user) + u128::from(system);
    Some(
        (ticks * u128::from(numerator) / u128::from(denominator) / 1_000_000)
            .min(u128::from(u64::MAX)) as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn assembly_builds_use_the_operation_budget_unless_configured_lower() {
        let mut limits = Limits {
            build_timeout_ms: DEFAULT_BUILD_TIMEOUT_MS,
            ..Limits::default()
        };
        assert_eq!(limits.budget_ms("build"), 300_000);
        limits.build_timeout_ms = 45_000;
        assert_eq!(limits.budget_ms("build"), 45_000);
        assert_eq!(limits.budget_ms("export"), 300_000);
        limits.operation_timeout_ms = 30_000;
        assert_eq!(limits.budget_ms("build"), 30_000);
    }

    #[test]
    fn mach_cpu_units_use_the_timebase_and_sum_user_and_system_without_overflow() {
        assert_eq!(cpu_millis(12_000_000, 12_000_000, 125, 3), Some(1000));
        assert_eq!(cpu_millis(500_000_000, 500_000_000, 1, 1), Some(1000));
        assert_eq!(cpu_millis(u64::MAX, u64::MAX, u32::MAX, 1), Some(u64::MAX));
        assert_eq!(cpu_millis(1, 1, 1, 0), None);
        assert_eq!(cpu_millis(1, 1, 0, 1), None);
    }

    #[test]
    fn tree_totals_sum_cpu_and_count_children_by_private_memory() {
        let root = ProcessUsage {
            own_ticks: 10,
            reaped_ticks: 5,
            resident: 900,
            footprint: 400,
        };
        let child = ProcessUsage {
            own_ticks: 7,
            reaped_ticks: 1,
            resident: 800,
            footprint: 100,
        };
        assert_eq!(tree_totals(root, &[]), (15, 900));
        assert_eq!(tree_totals(root, &[child, child]), (31, 1100));
        let huge = ProcessUsage {
            own_ticks: u64::MAX,
            reaped_ticks: u64::MAX,
            resident: u64::MAX,
            footprint: u64::MAX,
        };
        assert_eq!(tree_totals(huge, &[huge]), (u64::MAX, u64::MAX));
    }

    #[cfg(target_os = "macos")]
    mod forked_children {
        use super::*;
        use std::process::{Command, Stdio};

        const BIG: u64 = 1 << 50;
        fn limits(cpu_time_ms: u64, memory_bytes: u64) -> Limits {
            Limits {
                operation_timeout_ms: 60_000,
                cpu_time_ms,
                memory_bytes,
                ..Default::default()
            }
        }
        fn kill_tree(root: &mut std::process::Child) {
            for pid in descendants(root.id()) {
                // SAFETY: signals a process this test just spawned.
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
            let _ = root.kill();
            let _ = root.wait();
        }

        #[test]
        fn descendants_are_found_through_intermediate_processes() {
            // sh -> sh -> sleep, plus a direct sleep.
            let mut root = Command::new("/bin/sh")
                .args(["-c", "sleep 30 & /bin/sh -c 'sleep 30 & wait' & wait"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let mut count = 0;
            for _ in 0..100 {
                count = descendants(root.id()).len();
                if count >= 3 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            kill_tree(&mut root);
            assert!(count >= 3, "found {count} descendants");
        }

        #[test]
        fn cpu_burned_by_a_forked_child_counts_against_the_worker() {
            // The shell itself idles; the busy loop runs in a forked child.
            let mut root = Command::new("/bin/sh")
                .args(["-c", "/usr/bin/yes >/dev/null & wait"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let mut tripped = None;
            for _ in 0..200 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if let Some(report) = sample(root.id(), limits(300, BIG)).unwrap() {
                    tripped = Some(report);
                    break;
                }
            }
            let own_ticks = usage_of(root.id()).unwrap().own_ticks;
            kill_tree(&mut root);
            assert!(
                matches!(
                    tripped,
                    Some(Report::Limit {
                        resource: Resource::CpuTimeMs,
                        ..
                    })
                ),
                "tree CPU limit did not trip (root's own ticks {own_ticks})"
            );
        }
    }
}
