use std::process::Child;

/// While it lives, the child and its descendants are killed if Argus dies. Dropping it lets them go.
#[cfg(windows)]
pub(crate) struct Tie(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl Tie {
    #[allow(unsafe_code)]
    pub(crate) fn new(child: &Child) -> Option<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: both arguments may be null; the handle is owned only when it is valid.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return None;
            }
            OwnedHandle::from_raw_handle(raw)
        };
        let tie = Self(job);
        // SAFETY: both handles are open for the duration of the call.
        let tied = tie.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
            && unsafe { AssignProcessToJobObject(tie.0.as_raw_handle(), child.as_raw_handle()) }
                != 0;
        tied.then_some(tie)
    }

    #[allow(unsafe_code)]
    fn limit(&self, flags: u32) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the pointer and size describe `info`, which outlives the call.
        unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            ) != 0
        }
    }
}

#[cfg(windows)]
impl Drop for Tie {
    fn drop(&mut self) {
        self.limit(0);
    }
}

#[cfg(unix)]
pub(crate) struct Tie(Child);

#[cfg(unix)]
impl Tie {
    // The watcher's stdin closes when Argus dies, however it dies; a line on it means nothing is left to kill.
    pub(crate) fn new(child: &Child) -> Option<Self> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        Command::new("sh")
            .args(["-c", "read -r _ || kill -s KILL -- \"-$1\"", "argus-tie"])
            .arg(child.id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .ok()
            .map(Self)
    }
}

#[cfg(unix)]
impl Drop for Tie {
    fn drop(&mut self) {
        use std::io::Write;
        if let Some(mut stdin) = self.0.stdin.take() {
            let _ = stdin.write_all(b"\n");
        }
        let _ = self.0.wait();
    }
}
