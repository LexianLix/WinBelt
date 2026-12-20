use crate::{Result, WinBeltError};
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// Resource and lifecycle guard backed by a native Windows Job Object.
///
/// Dropping `ProcessJob` automatically kills every child, grandchild, and detached
/// worker process assigned to it (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), eliminating
/// zombie dev servers and leaked ports on Windows.
#[derive(Debug)]
pub struct ProcessJob {
    handle: HANDLE,
}

#[derive(Debug, Clone, Default)]
pub struct JobLimits {
    /// Hard memory ceiling for the entire process tree in bytes.
    pub memory_limit_bytes: Option<usize>,
    /// Maximum concurrent active processes inside the job.
    pub max_processes: Option<u32>,
    /// Hard CPU ceiling in percent (1..=100).
    pub cpu_max_percent: Option<u32>,
}

unsafe impl Send for ProcessJob {}
unsafe impl Sync for ProcessJob {}

impl ProcessJob {
    pub fn new(limits: &JobLimits) -> Result<Self> {
        unsafe {
            let handle = CreateJobObjectW(None, None).map_err(|e| WinBeltError::Win32 {
                op: "CreateJobObjectW",
                message: e.to_string(),
            })?;

            let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            if let Some(bytes) = limits.memory_limit_bytes {
                flags |= JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                ext.JobMemoryLimit = bytes;
                ext.ProcessMemoryLimit = bytes;
            }
            if let Some(max_procs) = limits.max_processes {
                flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                ext.BasicLimitInformation.ActiveProcessLimit = max_procs;
            }
            ext.BasicLimitInformation.LimitFlags = flags;

            if let Err(e) = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &ext as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) {
                let _ = CloseHandle(handle);
                return Err(WinBeltError::Win32 {
                    op: "SetInformationJobObject(ExtendedLimit)",
                    message: e.to_string(),
                });
            }

            if let Some(pct) = limits.cpu_max_percent {
                let clamped = pct.clamp(1, 100);
                let cpu_info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
                    ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE
                        | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
                    Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                        CpuRate: clamped * 100, // units of 0.01%
                    },
                };
                if let Err(e) = SetInformationJobObject(
                    handle,
                    JobObjectCpuRateControlInformation,
                    &cpu_info as *const _ as *const c_void,
                    size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                ) {
                    let _ = CloseHandle(handle);
                    return Err(WinBeltError::Win32 {
                        op: "SetInformationJobObject(CpuRate)",
                        message: e.to_string(),
                    });
                }
            }

            Ok(Self { handle })
        }
    }

    /// Assign an existing process handle (`HANDLE` as raw pointer) to this Job Object.
    pub fn assign_raw_handle(&self, raw_handle: *mut c_void) -> Result<()> {
        unsafe {
            AssignProcessToJobObject(self.handle, HANDLE(raw_handle)).map_err(|e| {
                WinBeltError::Win32 {
                    op: "AssignProcessToJobObject",
                    message: e.to_string(),
                }
            })
        }
    }

    /// Assign a process by PID to this Job Object.
    pub fn assign_pid(&self, pid: u32) -> Result<()> {
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)
                .map_err(|e| WinBeltError::ProcessAccess {
                    pid,
                    reason: e.to_string(),
                })?;
            let res = AssignProcessToJobObject(self.handle, proc_handle).map_err(|e| {
                WinBeltError::Win32 {
                    op: "AssignProcessToJobObject",
                    message: e.to_string(),
                }
            });
            let _ = CloseHandle(proc_handle);
            res
        }
    }

    /// Immediately terminate every process in this Job Object tree.
    pub fn terminate(&self, exit_code: u32) -> Result<()> {
        unsafe {
            TerminateJobObject(self.handle, exit_code).map_err(|e| WinBeltError::Win32 {
                op: "TerminateJobObject",
                message: e.to_string(),
            })
        }
    }
}

impl Drop for ProcessJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}
