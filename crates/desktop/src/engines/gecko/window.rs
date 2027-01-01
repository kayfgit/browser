//! Firefox's windows, seen from outside: keep a new one out of sight until the browser
//! places it in a pane, give it the keyboard, and end Firefox with the helper.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

use windows::{
    core::{BOOL, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
                OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_TERMINATE,
            },
        },
        UI::{
            Input::KeyboardAndMouse::SetFocus,
            WindowsAndMessaging::{
                EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect,
                GetWindowThreadProcessId, SetForegroundWindow, SetWindowPos, SWP_NOACTIVATE,
                SWP_NOSIZE, SWP_NOZORDER,
            },
        },
    },
};

/// Far outside any monitor.
const AWAY: i32 = -32000;

fn hwnd(window: isize) -> HWND {
    HWND(window as *mut _)
}

/// A job this process and everything it starts belong to, so Firefox ends with the
/// helper however the helper ends. Keep it for the life of the process.
#[derive(Clone, Copy)]
pub(super) struct Job(isize);

impl Job {
    pub(super) fn enter() -> anyhow::Result<Job> {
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

    /// End everything in the job but this process. Firefox is a launcher and a dozen processes,
    /// so ending the one that was started isn't enough.
    pub(super) fn end_others(self) {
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
            let count = (list.listed as usize).min(list.pids.len());
            for pid in list.pids[..count].iter().map(|pid| *pid as u32) {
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

    fn has(self, pid: u32) -> bool {
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut inside = BOOL(0);
            let job = HANDLE(self.0 as *mut _);
            let asked = IsProcessInJob(process, Some(job), &mut inside);
            let _ = CloseHandle(process);
            asked.is_ok() && inside.as_bool()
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

/// While it lives, moves each new Firefox window off the screen as soon as it exists.
pub(super) struct Parking {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Parking {
    /// `placed` are the windows already in panes: leave those alone.
    pub(super) fn open(job: Job, placed: Vec<isize>) -> Parking {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                for window in firefox_windows(job) {
                    if !placed.contains(&window) {
                        park(window);
                    }
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        });
        Parking {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Parking {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn park(window: isize) {
    unsafe {
        let mut at = RECT::default();
        if GetWindowRect(hwnd(window), &mut at).is_ok() && at.left != AWAY {
            let keep = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd(window), None, AWAY, AWAY, 0, 0, keep);
        }
    }
}

/// The top-level browser windows of the Firefox in `job`.
fn firefox_windows(job: Job) -> Vec<isize> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        let mut class = [0u16; 32];
        let len = GetClassNameW(window, &mut class) as usize;
        if String::from_utf16_lossy(&class[..len]) == "MozillaWindowClass" {
            (*(list.0 as *mut Vec<isize>)).push(window.0 as isize);
        }
        BOOL(1)
    }
    let mut found: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut found as *mut _ as isize));
    }
    found.retain(|window| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd(*window), Some(&mut pid)) };
        job.has(pid)
    });
    found
}

pub(super) fn foreground() -> isize {
    unsafe { GetForegroundWindow() }.0 as isize
}

/// Firefox comes to the front as its window opens: put `before` back.
pub(super) fn give_back_foreground(window: isize, before: isize) {
    if before != 0 && foreground() == window {
        let _ = unsafe { SetForegroundWindow(hwnd(before)) };
    }
}

/// Give `window`, by now a child of the browser's, the keyboard.
pub(super) fn focus(window: isize) {
    unsafe {
        let this = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(hwnd(window), None);
        // Focus can only be set within the threads sharing its input queue.
        let _ = AttachThreadInput(this, theirs, true);
        let _ = SetFocus(Some(hwnd(window)));
        let _ = AttachThreadInput(this, theirs, false);
    }
}
