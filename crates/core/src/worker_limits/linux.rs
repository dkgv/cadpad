//! Worker resource sampling from `/proc`.
#![allow(dead_code)] // only the guardian binary samples
use super::{Limits, MAX_TRACKED_DESCENDANTS, ProcessUsage, Report, Resource, tree_totals};
use std::{collections::HashMap, io};

fn other(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
pub fn physical_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    (kib > 0).then_some(kib * 1024)
}
/// Fields of `/proc/<pid>/stat` from the state onwards. The command name may
/// contain spaces and parentheses, so counting starts at its last parenthesis.
fn stat_fields(stat: &str) -> io::Result<Vec<&str>> {
    let (_, fields) = stat
        .rsplit_once(')')
        .ok_or_else(|| other("Unreadable process statistics"))?;
    Ok(fields.split_ascii_whitespace().collect())
}
/// Sum of the named `Name:   123 kB` lines, in bytes. A process without memory
/// (one that has exited) has no such lines and counts as zero.
fn kilobyte_lines(text: &str, names: &[&str]) -> u64 {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| names.contains(name))
        .filter_map(|(_, value)| value.split_ascii_whitespace().next()?.parse::<u64>().ok())
        .fold(0, |sum, value| sum.saturating_add(value.saturating_mul(1024)))
}
fn parse_usage(stat: &str, status: &str) -> io::Result<ProcessUsage> {
    let fields = stat_fields(stat)?;
    // utime, stime, cutime and cstime are fields 14 to 17; the state is field 3.
    let ticks = |field: usize| -> io::Result<u64> {
        fields
            .get(field - 3)
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| other("Unreadable process CPU time"))
    };
    Ok(ProcessUsage {
        own_ticks: ticks(14)?.saturating_add(ticks(15)?),
        reaped_ticks: ticks(16)?.saturating_add(ticks(17)?),
        resident: kilobyte_lines(status, &["VmRSS"]),
        // Swapped-out pages still belong to the process.
        footprint: kilobyte_lines(status, &["RssAnon", "RssShmem", "VmSwap"]),
    })
}
pub(super) fn usage_of(pid: u32) -> io::Result<ProcessUsage> {
    parse_usage(
        &std::fs::read_to_string(format!("/proc/{pid}/stat"))?,
        &std::fs::read_to_string(format!("/proc/{pid}/status"))?,
    )
}
/// A forked child shares its parent's pages until either writes to them.
/// `RssAnon` counts those once per process; private pages do not.
pub(super) fn child_usage(pid: u32) -> io::Result<ProcessUsage> {
    let mut usage = usage_of(pid)?;
    if let Ok(rollup) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        usage.footprint =
            kilobyte_lines(&rollup, &["Private_Clean", "Private_Dirty", "SwapPss"]);
    }
    Ok(usage)
}
/// Every live descendant of `pid`, breadth first.
pub(super) fn descendants(pid: u32) -> Vec<u32> {
    let mut children = HashMap::<u32, Vec<u32>>::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(process) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        let parent = std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| stat_fields(&stat).ok()?.get(1)?.parse().ok());
        if let Some(parent) = parent {
            children.entry(parent).or_default().push(process);
        }
    }
    let mut found = Vec::new();
    let mut queue = std::collections::VecDeque::from([pid]);
    while let Some(next) = queue.pop_front() {
        for child in children.remove(&next).unwrap_or_default() {
            if found.len() >= MAX_TRACKED_DESCENDANTS {
                return found;
            }
            found.push(child);
            queue.push_back(child);
        }
    }
    found
}

/// Sample the worker and everything it forked. Limits apply to the sum.
pub fn sample(pid: u32, limits: Limits) -> io::Result<Option<Report>> {
    let root = usage_of(pid)?;
    // A child can exit between listing and reading; it no longer counts.
    let children: Vec<ProcessUsage> = descendants(pid)
        .into_iter()
        .filter_map(|child| child_usage(child).ok())
        .collect();
    let (ticks, memory) = tree_totals(root, &children);
    // SAFETY: sysconf only reads a system constant.
    let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| io::Error::other("Unable to read the CPU clock rate"))?;
    let cpu_ms = (u128::from(ticks) * 1000 / u128::from(per_second)).min(u64::MAX.into()) as u64;
    Ok(super::exceeded(pid, cpu_ms, memory, limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn process_files_are_read_past_names_with_spaces_and_parentheses() {
        let stat = "7 (a) b (c) S 3 7 7 0 -1 4194560 1 0 0 0 11 22 33 44 20 0 1";
        let status = "Name:\ta) b\nVmRSS:\t   100 kB\nRssAnon:\t  60 kB\nRssFile:\t 40 kB\nRssShmem:\t 5 kB\nVmSwap:\t 2 kB\n";
        let usage = parse_usage(stat, status).unwrap();
        assert_eq!((usage.own_ticks, usage.reaped_ticks), (33, 77));
        assert_eq!((usage.resident, usage.footprint), (100 * 1024, 67 * 1024));
        // A zombie has CPU time but no memory lines.
        assert_eq!(parse_usage(stat, "Name:\tx\n").unwrap().resident, 0);
        assert!(parse_usage("garbage", status).is_err());
    }

    #[test]
    fn cpu_burned_by_a_forked_child_counts_against_the_worker() {
        let mut root = Command::new("/bin/sh")
            .args(["-c", "yes >/dev/null & wait"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let limits = Limits {
            cpu_time_ms: 300,
            memory_bytes: 1 << 50,
            ..Default::default()
        };
        let mut tripped = None;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            tripped = sample(root.id(), limits).unwrap();
            if tripped.is_some() {
                break;
            }
        }
        for pid in descendants(root.id()) {
            // SAFETY: signals a process this test just spawned.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        let _ = root.kill();
        let _ = root.wait();
        assert!(matches!(
            tripped,
            Some(Report::Limit {
                resource: Resource::CpuTimeMs,
                ..
            })
        ));
    }
}
