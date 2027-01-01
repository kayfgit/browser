//! Ends what a helper started with the helper, however the helper ends.
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                GetCurrentProcess, GetCurrentProcessId, OpenProcess, TerminateProcess,
                PROCESS_TERMINATE,
            },
        },
    },
};

/// A job this process and everything it starts belong to, so an engine's own processes
/// end with the helper however the helper ends. Keep it for the life of the process.
#[derive(Clone, Copy)]
pub(crate) struct Job(isize);

impl Job {
    pub(crate) fn enter() -> anyhow::Result<Job> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            AssignProcessToJobObject(job, GetCurrentProcess())?;
            Ok(Job(job.0 as isize))
        }
    }

    /// The processes in the job, this one included.
    pub(crate) fn pids(self) -> Vec<u32> {
        let mut list = ProcessList::default();
        let size = std::mem::size_of::<ProcessList>() as u32;
        unsafe {
            let _ = QueryInformationJobObject(
                Some(HANDLE(self.0 as *mut _)),
                JobObjectBasicProcessIdList,
                (&mut list as *mut ProcessList).cast(),
                size,
                None,
            );
        }
        let count = (list.listed as usize).min(list.pids.len());
        list.pids[..count].iter().map(|pid| *pid as u32).collect()
    }

    /// End everything in the job but this process. An engine is a dozen processes (and
    /// Firefox a launcher besides), so ending the one that was started isn't enough.
    pub(crate) fn end_others(self) {
        unsafe {
            for pid in self.pids() {
                if pid == GetCurrentProcessId() {
                    continue;
                }
                if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(process, 1);
                    let _ = CloseHandle(process);
                }
            }
        }
    }
}

/// `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for more than one process.
#[repr(C)]
struct ProcessList {
    assigned: u32,
    listed: u32,
    pids: [usize; 256],
}

impl Default for ProcessList {
    fn default() -> Self {
        ProcessList {
            assigned: 0,
            listed: 0,
            pids: [0; 256],
        }
    }
}
