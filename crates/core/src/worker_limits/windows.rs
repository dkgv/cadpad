//! Worker resource sampling from process counters.
#![allow(dead_code)] // only the guardian binary samples
use super::{Limits, Report};
use std::{io, os::windows::io::RawHandle};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE},
    System::{
        ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        },
        Threading::GetProcessTimes,
    },
};

pub fn physical_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a zeroed structure is valid, and its size field is set as required.
    unsafe {
        let mut status = std::mem::zeroed::<MEMORYSTATUSEX>();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0 && status.ullTotalPhys > 0)
            .then_some(status.ullTotalPhys)
    }
}

/// Sample the worker. The job allows it no other process, so it is the tree.
pub fn sample(process: RawHandle, pid: u32, limits: Limits) -> io::Result<Option<Report>> {
    let process = process as HANDLE;
    const ZERO: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (ZERO, ZERO, ZERO, ZERO);
    // SAFETY: the process handle is live and each output has its exact type.
    let memory = unsafe {
        if GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut memory = std::mem::zeroed::<PROCESS_MEMORY_COUNTERS_EX>();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        memory.cb = size;
        if K32GetProcessMemoryInfo(
            process,
            (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        memory
    };
    // Process times count in units of 100 ns.
    let units =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    let cpu_ms = units(kernel).saturating_add(units(user)) / 10_000;
    // Resident memory, or private memory where part of it is paged out: the
    // counterpart of max(resident, footprint) on macOS.
    let bytes = memory.WorkingSetSize.max(memory.PrivateUsage) as u64;
    Ok(super::exceeded(pid, cpu_ms, bytes, limits))
}
