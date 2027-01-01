//! A memory ceiling for engine helpers. An engine gone wrong on one page can ask for more
//! memory than the computer has (Servo once took 22 GB within a minute), and then all of
//! Windows freezes, not just that page. Windows refuses a helper, together with every
//! process it starts, anything past the ceiling (`engines.memory_percent`), so such a page
//! ends with the crash page instead.
//!
//! What counts is memory the processes committed, which is what runs out.
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW,
                JobObjectAssociateCompletionPortInformation, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_JOB_MEMORY,
            },
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            IO::{CreateIoCompletionPort, GetQueuedCompletionStatus},
        },
    },
};

// From SystemServices, a very large module this is the only use of.
const JOB_OBJECT_MSG_JOB_MEMORY_LIMIT: u32 = 10;

/// The ceiling one helper runs under.
pub(super) struct Ceiling {
    job: HANDLE,
    /// Where Windows says that the ceiling was hit.
    port: HANDLE,
    bytes: u64,
}

impl Ceiling {
    /// Put `process` and everything it starts from now on under a ceiling of `bytes`.
    pub(super) fn over(process: HANDLE, bytes: u64) -> windows::core::Result<Ceiling> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            let port = match CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1) {
                Ok(port) => port,
                Err(error) => {
                    let _ = CloseHandle(job);
                    return Err(error);
                }
            };
            // Closes both if a step below fails.
            let ceiling = Ceiling { job, port, bytes };
            let associate = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
                CompletionKey: std::ptr::null_mut(),
                CompletionPort: port,
            };
            SetInformationJobObject(
                job,
                JobObjectAssociateCompletionPortInformation,
                (&associate as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                std::mem::size_of_val(&associate) as u32,
            )?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY;
            limits.JobMemoryLimit = usize::try_from(bytes).unwrap_or(usize::MAX);
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(job, process)?;
            Ok(ceiling)
        }
    }

    /// Whether the helper was refused memory since the last time this was asked.
    pub(super) fn hit(&self) -> bool {
        let mut hit = false;
        loop {
            let (mut message, mut key, mut detail) = (0u32, 0usize, std::ptr::null_mut());
            // Doesn't wait: fails as soon as nothing is queued.
            let next = unsafe {
                GetQueuedCompletionStatus(self.port, &mut message, &mut key, &mut detail, 0)
            };
            if next.is_err() {
                return hit;
            }
            hit |= message == JOB_OBJECT_MSG_JOB_MEMORY_LIMIT;
        }
    }

    /// The ceiling in words, for the crash page.
    pub(super) fn size(&self) -> String {
        format!("{:.1} GB", self.bytes as f64 / f64::from(1 << 30))
    }
}

impl Drop for Ceiling {
    /// The limit stays on processes that still run: it ends with the last of them.
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.job);
            let _ = CloseHandle(self.port);
        }
    }
}

/// `percent` of this computer's memory in bytes, or `None` for no ceiling (0 percent).
pub(super) fn share(percent: u32) -> Option<u64> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    (percent > 0).then(|| status.ullTotalPhys / 100 * u64::from(percent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::windows::io::AsRawHandle, process::Command};

    const MB: usize = 1 << 20;

    /// Not a test: the program the tests below start. Takes `BROWSER_TEST_EAT_MB` of memory.
    #[test]
    #[ignore = "started by the other tests"]
    fn eat() {
        let Ok(mb) = std::env::var("BROWSER_TEST_EAT_MB") else {
            return;
        };
        // Long enough to be put under its ceiling first.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let eaten: Vec<Vec<u8>> = (0..mb.parse::<usize>().unwrap() / 10)
            .map(|_| vec![1u8; 10 * MB])
            .collect();
        assert!(!eaten.is_empty());
    }

    /// Run a program that takes `mb` under a ceiling of 300 MB: did it end well, and was it
    /// refused memory?
    fn eater(mb: usize) -> (bool, bool) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "engines::remote::memory::tests::eat"])
            .args(["--ignored", "--test-threads=1"])
            .env("BROWSER_TEST_EAT_MB", mb.to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ceiling = Ceiling::over(HANDLE(child.as_raw_handle()), 300 * MB as u64).unwrap();
        let ended_well = child.wait().unwrap().success();
        (ended_well, ceiling.hit())
    }

    #[test]
    fn a_runaway_helper_is_stopped_at_its_ceiling() {
        assert_eq!(eater(1000), (false, true));
    }

    #[test]
    fn a_helper_below_its_ceiling_is_left_alone() {
        assert_eq!(eater(50), (true, false));
    }

    #[test]
    fn the_ceiling_is_a_share_of_the_computers_memory() {
        assert_eq!(share(0), None, "0 switches it off");
        let (half, all) = (share(50).unwrap(), share(100).unwrap());
        assert!(half > 0 && half.abs_diff(all / 2) < 100, "{half} of {all}");
    }
}
