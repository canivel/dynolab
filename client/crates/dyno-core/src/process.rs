//! Programs this app starts: they end when it does, and their output is kept.
use std::collections::VecDeque;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// The last lines a program printed, and how many there have been.
#[derive(Debug, Default)]
pub struct Log { lines: VecDeque<String>, count: u64 }

impl Log {
    const KEEP: usize = 4000;

    pub fn push(&mut self, line: String) {
        if !line.is_empty() {
            if self.lines.len() == Self::KEEP { self.lines.pop_front(); }
            self.lines.push_back(line);
            self.count += 1;
        }
    }

    /// Lines after number `from`, and the number to ask from next time.
    pub fn since(&self, from: u64) -> (u64, Vec<String>) {
        let first = self.count - self.lines.len() as u64;
        let skip = if from > self.count { 0 } else { from.saturating_sub(first) as usize };
        (self.count, self.lines.iter().skip(skip).cloned().collect())
    }

    /// The count carries on, so readers notice.
    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn lines(&mut self) -> &[String] {
        self.lines.make_contiguous()
    }
}

/// Pass on each line a program prints, on either stream.
pub fn read_lines(child: &mut tokio::process::Child, on: impl Fn(String) + Clone + Send + 'static) {
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn AsyncRead + Send + Unpin>), child.stderr.take().map(|p| Box::new(p) as _)].into_iter().flatten() {
        let on = on.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).split(b'\n');
            while let Ok(Some(l)) = lines.next_segment().await {
                on(String::from_utf8_lossy(&l).trim_end().to_string());
            }
        });
    }
}

/// Windows lets a second program listen on 127.0.0.1 when the first listens on every address, as
/// Docker does, and would take its connections. So ask whether anything answers as well.
pub fn busy(port: u16) -> bool {
    let answers = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok();
    answers || std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

/// Ties a child's life to this process.
#[cfg(windows)]
pub mod tie {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::*;

    pub struct Job(HANDLE);
    // A job handle can be used and closed from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn before(command: &mut tokio::process::Command) {
        const NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(NO_WINDOW);
    }

    /// Windows ends every process in the job when its last handle closes, which happens however this process ends.
    pub fn after(child: &tokio::process::Child) -> anyhow::Result<Job> {
        let process = child.raw_handle().ok_or_else(|| anyhow::anyhow!("it already ended"))?;
        unsafe {
            let job = Job(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32);
            if job.0.is_null() || set == 0 || AssignProcessToJobObject(job.0, process as HANDLE) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(job)
        }
    }
}

#[cfg(target_os = "linux")]
pub mod tie {
    pub struct Job;

    pub fn before(command: &mut tokio::process::Command) {
        // The kernel stops it when the thread that started it ends; runtime threads last as long as the app.
        unsafe { command.pre_exec(|| if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    }

    pub fn after(_: &tokio::process::Child) -> anyhow::Result<Job> { Ok(Job) }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub mod tie {
    pub struct Job;
    pub fn before(_: &mut tokio::process::Command) {}
    pub fn after(_: &tokio::process::Child) -> anyhow::Result<Job> { Ok(Job) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_a_port_used_on_every_address() {
        let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(busy(port));
        drop(l);
        assert!(!busy(port));
    }

    #[test]
    fn a_log_continues_from_where_a_reader_stopped() {
        let mut l = Log::default();
        for i in 0..Log::KEEP + 5 { l.push(i.to_string()); }
        let (next, lines) = l.since(0);
        assert_eq!((next, lines.len(), lines[0].as_str()), (4005, 4000, "5"));
        assert_eq!(l.since(4004).1, ["4004"]);
        l.clear();
        l.push("new".into());
        assert_eq!(l.since(next).1, ["new"]);
    }
}
