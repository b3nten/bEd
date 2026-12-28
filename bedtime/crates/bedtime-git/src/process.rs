use crate::{Error, ErrorKind, Result};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
/// A patch holds both versions of what changed, each line with a marker
/// before it: a file within `MAX_BYTES` that was wholly rewritten still fits.
pub const MAX_PATCH_BYTES: usize = 4 * MAX_BYTES;
const MAX_LOG_BYTES: usize = 256 * 1024;
const TERMINATION_GRACE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub enum Capture {
    /// Machine-readable stdout must be complete or the operation fails.
    Data(usize),
    /// Human-readable output: keep the tail, even for very noisy hooks.
    Log,
}

pub struct Run {
    command: String,
    truncated: bool,
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Run {
    pub fn log(&self) -> String {
        let mut bytes = self.stdout[self.stdout.len().saturating_sub(MAX_LOG_BYTES)..].to_vec();
        if !bytes.is_empty() && !self.stderr.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(&self.stderr);
        let start = bytes.len().saturating_sub(MAX_LOG_BYTES);
        let text = String::from_utf8_lossy(&bytes[start..]).trim().to_owned();
        if self.truncated || start > 0 || self.stdout.len() > MAX_LOG_BYTES {
            format!("[earlier output omitted]\n{text}")
        } else {
            text
        }
    }

    pub fn checked(self) -> Result<Self> {
        if self.status.success() {
            Ok(self)
        } else {
            Err(Error {
                kind: ErrorKind::Failed,
                message: format!("git {} failed ({})", self.command, self.status),
                output: self.log(),
            })
        }
    }
}

fn read_bounded(mut pipe: impl Read, capture: Capture) -> std::io::Result<(Vec<u8>, bool)> {
    let limit = match capture {
        Capture::Data(limit) => limit,
        Capture::Log => MAX_LOG_BYTES,
    };
    let mut bytes = VecDeque::new();
    let mut chunk = [0; 8192];
    let mut large = false;
    loop {
        let count = pipe.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > limit {
            large = true;
            match capture {
                Capture::Log => {
                    bytes.drain(..bytes.len() + count - limit);
                }
                Capture::Data(_) => continue,
            }
        }
        bytes.extend(&chunk[..count]);
    }
    Ok((bytes.into(), large))
}

pub fn git(
    root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    canceled: &dyn crate::Cancel,
) -> Result<Run> {
    git_within(root, args, input, canceled, Capture::Data(MAX_BYTES))
}

/// As `git`, with its own limit on the bytes of output kept.
pub fn git_within(
    root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    canceled: &dyn crate::Cancel,
    capture: Capture,
) -> Result<Run> {
    if canceled.is_cancelled() {
        return Err(Error::new(ErrorKind::Canceled, "Git operation canceled"));
    }
    let mut command = Command::new("git");
    // Dock launches don't inherit the terminal's PATH. Use the workbench's
    // cached login PATH for Git and all its children (hooks, filters, ssh…),
    // without importing shell-local Git overrides or running Git via a shell.
    #[cfg(feature = "workbench")]
    if let Some(path) = bedtime_workbench::environment::shell_environment().get("PATH")
        && !path.is_empty()
    {
        command.env("PATH", path);
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .args([
            "--literal-pathspecs",
            "-c",
            "color.ui=false",
            "-c",
            "core.quotePath=true",
            "-C",
        ])
        .arg(root)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own session: a process group to signal, and no terminal. Git,
        // ssh and gpg then fail at once when they'd ask a question (or use a
        // graphical helper), rather than wait on the terminal that started
        // the app, where nobody is looking.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command
        .spawn()
        .map_err(|error| Error::new(ErrorKind::Failed, format!("Could not start Git: {error}")))?;
    let output = child.stdout.take().unwrap();
    let errors = child.stderr.take().unwrap();
    let out_thread = thread::spawn(move || read_bounded(output, capture));
    let err_thread = thread::spawn(move || read_bounded(errors, Capture::Log));
    // A writer thread avoids blocking cancellation when a hook or Git itself
    // stops reading stdin. Terminating the group closes its pipe and releases it.
    let writer = input.map(|bytes| {
        let bytes = bytes.to_vec();
        let mut pipe = child.stdin.take().unwrap();
        thread::spawn(move || pipe.write_all(&bytes))
    });
    let started = Instant::now();
    let mut interrupted_at = None;
    let mut killed_at = None;
    let mut status = None;
    let status = loop {
        if interrupted_at.is_none()
            && (canceled.is_cancelled() || started.elapsed() > Duration::from_secs(600))
        {
            interrupted_at = Some(Instant::now());
            // Git's signal handler removes the lock files it owns. SIGKILL
            // bypasses that cleanup, so allow Git and its hooks to exit first.
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGTERM);
            }
            #[cfg(not(unix))]
            {
                let _ = child.kill();
                killed_at = Some(Instant::now());
            }
        }
        if killed_at.is_none() && interrupted_at.is_some_and(|at| at.elapsed() >= TERMINATION_GRACE)
        {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            if status.is_none() {
                let _ = child.kill();
            }
            killed_at = Some(Instant::now());
        }
        if status.is_none() {
            status = child.try_wait()?;
        }
        // A hook may retain Git's pipes after Git exits. Keep the same
        // cancellation deadline active until all inherited handles close.
        let draining = !out_thread.is_finished()
            || !err_thread.is_finished()
            || writer.as_ref().is_some_and(|thread| !thread.is_finished());
        if let Some(status) = status
            && !draining
        {
            break status;
        }
        if status.is_some()
            && killed_at.is_some_and(|at| at.elapsed() >= Duration::from_millis(100))
        {
            return Err(Error::new(
                ErrorKind::Canceled,
                "Git operation canceled; a detached hook still holds its output pipe. Refresh to check the operation's outcome",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    };
    let written = writer.map(|thread| thread.join());
    let (stdout, stdout_large) = out_thread
        .join()
        .map_err(|_| Error::new(ErrorKind::Failed, "Git output reader stopped"))??;
    let (stderr, stderr_large) = err_thread
        .join()
        .map_err(|_| Error::new(ErrorKind::Failed, "Git error reader stopped"))??;
    // Only name the subcommand, never arguments (e.g. remote credentials).
    let subcommand = match args {
        ["-c", _, name, ..] | [name, ..] => *name,
        [] => "command",
    };
    let run = Run {
        command: subcommand.into(),
        status,
        stdout,
        stderr,
        truncated: stdout_large || stderr_large,
    };
    if interrupted_at.is_some() {
        let reason = if canceled.is_cancelled() {
            "canceled"
        } else {
            "timed out"
        };
        return Err(Error {
            kind: ErrorKind::Canceled,
            message: format!("git {subcommand} {reason}; refresh to check its outcome"),
            output: run.log(),
        });
    }
    // Git may close stdin early on a failure. Its diagnostic is more useful
    // than BrokenPipe, but never report success after an incomplete write.
    if status.success()
        && let Some(result) = written
    {
        result.map_err(|_| Error::new(ErrorKind::Failed, "Git input writer stopped"))??;
    }
    if stdout_large && let Capture::Data(limit) = capture {
        return Err(Error::new(
            ErrorKind::TooLarge,
            format!(
                "git {subcommand} output exceeds the {} MiB limit",
                limit / (1024 * 1024)
            ),
        ));
    }
    Ok(run)
}
