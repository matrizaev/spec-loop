use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Result, SpecLoopError, io_error};

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessTermination {
    /// The child exited without a timeout or cancellation.
    Exited,
    /// The configured process timeout expired.
    TimedOut,
    /// Cancellation terminated the child after it started.
    Interrupted,
}

/// Child exit status and captured streams produced by process supervision.
#[derive(Clone, Debug)]
pub struct ChildOutput {
    /// Child exit status, when the process was waited successfully.
    pub status: Option<ExitStatus>,
    /// Captured stdout bytes, bounded by the invocation's shared output allowance.
    pub stdout: Vec<u8>,
    /// Captured stderr bytes, bounded by the invocation's shared output allowance.
    pub stderr: Vec<u8>,
    /// Whether bytes from stdout were discarded by the shared capture allowance.
    pub stdout_truncated: bool,
    /// Whether bytes from stderr were discarded by the shared capture allowance.
    pub stderr_truncated: bool,
    /// Why process supervision stopped; captured output is retained for every outcome.
    pub termination: ProcessTermination,
    /// Whether child stdin was null, fully written, or closed before accepting all bytes.
    pub stdin: StdinOutcome,
}

/// Selects null stdin or a borrowed payload written to the child.
#[derive(Clone, Copy, Debug)]
pub enum ProcessInput<'a> {
    /// Connect the child to an immediate end-of-file.
    Null,
    /// Write these borrowed bytes to the child, then close stdin.
    Bytes(&'a [u8]),
}

/// Describes how the selected child stdin input was delivered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StdinOutcome {
    /// The process deadline expired before a child was started.
    NotStarted,
    /// The child was started with null stdin.
    Null,
    /// The complete borrowed payload was written, then stdin was closed.
    Complete,
    /// The child closed stdin before accepting the complete payload.
    ClosedEarly,
}

/// Input and supervision settings for a subprocess invocation.
#[derive(Clone, Copy)]
pub struct ProcessRunOptions<'a> {
    /// Select null stdin or the borrowed input payload.
    pub input: ProcessInput<'a>,
    /// Absolute deadline shared with the caller's role.
    pub deadline: Option<Instant>,
    /// Optional combined byte limit for captured stdout and stderr.
    pub max_output_bytes: Option<usize>,
    /// Cancellation state shared with the workflow.
    pub cancelled: &'a Arc<AtomicBool>,
}

#[derive(Clone, Copy)]
struct ProcessOptions<'a> {
    run: ProcessRunOptions<'a>,
    environment: &'a [(OsString, OsString)],
}

struct ReaderWait<'a, 'scope> {
    stdout: &'a thread::ScopedJoinHandle<'scope, std::io::Result<CapturedOutput>>,
    stderr: &'a thread::ScopedJoinHandle<'scope, std::io::Result<CapturedOutput>>,
    stdin_writer: &'a mut Option<thread::ScopedJoinHandle<'scope, std::io::Result<StdinOutcome>>>,
    stdin_result: &'a mut Option<Result<StdinOutcome>>,
    child: &'a mut std::process::Child,
    program: &'a Path,
    deadline: Option<Instant>,
    cancelled: &'a Arc<AtomicBool>,
    termination: &'a mut ProcessTermination,
}

enum ChildStdinInput<'a> {
    Null,
    Bytes {
        pipe: std::process::ChildStdin,
        bytes: &'a [u8],
    },
}

struct ChildPipes<'a> {
    stdin: ChildStdinInput<'a>,
    stdout: std::process::ChildStdout,
    stderr: std::process::ChildStderr,
}

pub fn run_process(
    program: &Path,
    args: &[String],
    cwd: &Path,
    input: ProcessInput<'_>,
    timeout: Option<Duration>,
    cancelled: &Arc<AtomicBool>,
) -> Result<ChildOutput> {
    let deadline = process_deadline(timeout)?;
    run_process_until(
        program,
        args,
        cwd,
        ProcessRunOptions {
            input,
            deadline,
            max_output_bytes: None,
            cancelled,
        },
    )
}

/// Runs a process under an absolute role deadline with an optional combined output cap.
pub fn run_process_until(
    program: &Path,
    args: &[String],
    cwd: &Path,
    options: ProcessRunOptions<'_>,
) -> Result<ChildOutput> {
    run_process_until_with_spawn_observer(program, args, cwd, options, || Ok(()))
}

/// Runs a process and invokes the observer immediately after its successful spawn.
pub fn run_process_until_with_spawn_observer(
    program: &Path,
    args: &[String],
    cwd: &Path,
    options: ProcessRunOptions<'_>,
    on_spawn: impl FnOnce() -> Result<()>,
) -> Result<ChildOutput> {
    run_process_with_options(
        program,
        args,
        cwd,
        ProcessOptions {
            run: options,
            environment: &[],
        },
        on_spawn,
    )
}

#[cfg(test)]
fn run_process_with_os_args(
    program: &Path,
    args: &[impl AsRef<OsStr>],
    cwd: &Path,
    input: ProcessInput<'_>,
    timeout: Option<Duration>,
    environment: &[(OsString, OsString)],
    cancelled: &Arc<AtomicBool>,
) -> Result<ChildOutput> {
    run_process_with_options(
        program,
        args,
        cwd,
        ProcessOptions {
            run: ProcessRunOptions {
                input,
                deadline: process_deadline(timeout)?,
                max_output_bytes: None,
                cancelled,
            },
            environment,
        },
        || Ok(()),
    )
}

fn run_process_with_options(
    program: &Path,
    args: &[impl AsRef<OsStr>],
    cwd: &Path,
    options: ProcessOptions<'_>,
    on_spawn: impl FnOnce() -> Result<()>,
) -> Result<ChildOutput> {
    let ProcessOptions { run, environment } = options;
    let ProcessRunOptions {
        input,
        deadline,
        max_output_bytes,
        cancelled,
    } = run;
    ensure_not_cancelled(cancelled)?;
    if deadline_reached(deadline) {
        return Ok(ChildOutput {
            status: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            termination: ProcessTermination::TimedOut,
            stdin: StdinOutcome::NotStarted,
        });
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(environment.iter().map(|(key, value)| (key, value)))
        .current_dir(cwd)
        .stdin(match input {
            ProcessInput::Null => Stdio::null(),
            ProcessInput::Bytes(_) => Stdio::piped(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    // A private process group lets timeout/interruption terminate descendants too.
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|source| io_error("start child process", program, source))?;
    if let Err(error) = on_spawn() {
        terminate_child(&mut child, program)?;
        child.wait().map_err(|source| {
            io_error(
                "wait for child after spawn observer failure",
                program,
                source,
            )
        })?;
        return Err(error);
    }
    capture_child(child, program, input, deadline, max_output_bytes, cancelled)
}

fn capture_child(
    mut child: std::process::Child,
    program: &Path,
    input: ProcessInput<'_>,
    deadline: Option<Instant>,
    max_output_bytes: Option<usize>,
    cancelled: &Arc<AtomicBool>,
) -> Result<ChildOutput> {
    let stdin = match input {
        ProcessInput::Null => ChildStdinInput::Null,
        ProcessInput::Bytes(bytes) => {
            let Some(pipe) = child.stdin.take() else {
                terminate_child(&mut child, program)?;
                child.wait().map_err(|source| {
                    io_error("wait for child without stdin pipe", program, source)
                })?;
                return Err(SpecLoopError::Process(format!(
                    "{} stdin pipe was not created",
                    program.display()
                )));
            };
            ChildStdinInput::Bytes { pipe, bytes }
        }
    };
    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child, program)?;
        child
            .wait()
            .map_err(|source| io_error("wait for child without stdout pipe", program, source))?;
        return Err(SpecLoopError::Process(format!(
            "{} stdout pipe was not created",
            program.display()
        )));
    };
    let Some(stderr) = child.stderr.take() else {
        terminate_child(&mut child, program)?;
        child
            .wait()
            .map_err(|source| io_error("wait for child without stderr pipe", program, source))?;
        return Err(SpecLoopError::Process(format!(
            "{} stderr pipe was not created",
            program.display()
        )));
    };
    supervise_child(
        &mut child,
        program,
        ChildPipes {
            stdin,
            stdout,
            stderr,
        },
        deadline,
        max_output_bytes,
        cancelled,
    )
}

fn supervise_child(
    child: &mut std::process::Child,
    program: &Path,
    pipes: ChildPipes<'_>,
    deadline: Option<Instant>,
    max_output_bytes: Option<usize>,
    cancelled: &Arc<AtomicBool>,
) -> Result<ChildOutput> {
    let ChildPipes {
        stdin,
        stdout,
        stderr,
    } = pipes;
    let capture_budget = max_output_bytes.map(CaptureBudget::new).map(Arc::new);
    let stdout_budget = capture_budget.as_ref().map(Arc::clone);
    let stderr_reader_budget = capture_budget.as_ref().map(Arc::clone);
    thread::scope(|scope| {
        let stdout_reader = scope.spawn(move || read_captured(stdout, stdout_budget.as_deref()));
        let stderr_reader =
            scope.spawn(move || read_captured(stderr, stderr_reader_budget.as_deref()));
        let (mut stdin_writer, mut stdin_result) = match stdin {
            ChildStdinInput::Null => (None, Some(Ok(StdinOutcome::Null))),
            ChildStdinInput::Bytes { pipe, bytes } => {
                (Some(scope.spawn(move || write_stdin(pipe, bytes))), None)
            }
        };
        let (status, mut termination) = wait_for_child(
            child,
            program,
            deadline,
            cancelled,
            &mut stdin_writer,
            &mut stdin_result,
        )?;
        wait_for_readers(ReaderWait {
            stdout: &stdout_reader,
            stderr: &stderr_reader,
            stdin_writer: &mut stdin_writer,
            stdin_result: &mut stdin_result,
            child,
            program,
            deadline,
            cancelled,
            termination: &mut termination,
        })?;
        let stdout = join_reader(stdout_reader, program)?;
        let stderr = join_reader(stderr_reader, program)?;
        let stdin = match stdin_result {
            Some(result) => result?,
            None => {
                return Err(SpecLoopError::Process(format!(
                    "{} stdin writer did not finish",
                    program.display()
                )));
            }
        };
        Ok(ChildOutput {
            status: Some(status),
            stdout: stdout.bytes,
            stderr: stderr.bytes,
            stdout_truncated: stdout.truncated,
            stderr_truncated: stderr.truncated,
            termination,
            stdin,
        })
    })
}

fn wait_for_child(
    child: &mut std::process::Child,
    program: &Path,
    deadline: Option<Instant>,
    cancelled: &AtomicBool,
    stdin_writer: &mut Option<thread::ScopedJoinHandle<'_, std::io::Result<StdinOutcome>>>,
    stdin_result: &mut Option<Result<StdinOutcome>>,
) -> Result<(ExitStatus, ProcessTermination)> {
    loop {
        let termination = if cancelled.load(Ordering::Relaxed) {
            Some(ProcessTermination::Interrupted)
        } else if deadline_reached(deadline) {
            Some(ProcessTermination::TimedOut)
        } else {
            None
        };
        if let Some(termination) = termination {
            terminate_child(child, program)?;
            let status = child
                .wait()
                .map_err(|source| io_error("wait for stopped child process", program, source))?;
            return Ok((status, termination));
        }
        collect_finished_stdin_writer(stdin_writer, stdin_result, program);
        if stdin_result.as_ref().is_some_and(Result::is_err) {
            terminate_child(child, program)?;
            let status = child.wait().map_err(|source| {
                io_error("wait for child after stdin write failure", program, source)
            })?;
            return Ok((status, ProcessTermination::Exited));
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|source| io_error("wait for child process", program, source))?
        {
            return Ok((status, ProcessTermination::Exited));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn write_stdin(mut stdin: std::process::ChildStdin, bytes: &[u8]) -> std::io::Result<StdinOutcome> {
    match stdin.write_all(bytes) {
        Ok(()) => Ok(StdinOutcome::Complete),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            Ok(StdinOutcome::ClosedEarly)
        }
        Err(error) => Err(error),
    }
}

fn collect_finished_stdin_writer(
    stdin_writer: &mut Option<thread::ScopedJoinHandle<'_, std::io::Result<StdinOutcome>>>,
    stdin_result: &mut Option<Result<StdinOutcome>>,
    program: &Path,
) {
    if stdin_result.is_none()
        && stdin_writer
            .as_ref()
            .is_some_and(thread::ScopedJoinHandle::is_finished)
        && let Some(writer) = stdin_writer.take()
    {
        *stdin_result = Some(join_stdin_writer(writer, program));
    }
}

fn terminate_child(child: &mut std::process::Child, program: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        terminate_process_group(child, program)?;
    }
    #[cfg(not(unix))]
    {
        terminate_direct_child(child, program)?;
    }
    Ok(())
}

#[cfg(unix)]
fn terminate_process_group(child: &mut std::process::Child, program: &Path) -> Result<()> {
    // Killing the whole group closes inherited pipes before reader threads join.
    let process_group = format!("-{}", child.id());
    let output = Command::new("/bin/kill")
        .args(["-KILL", "--", &process_group])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|source| io_error("terminate child process group", program, source))?;
    if output.status.success() {
        return Ok(());
    }
    if child
        .try_wait()
        .map_err(|source| io_error("inspect child after group termination", program, source))?
        .is_some()
    {
        return Ok(());
    }
    Err(SpecLoopError::Process(format!(
        "could not terminate process group for {} (group {})",
        program.display(),
        child.id()
    )))
}

#[cfg(not(unix))]
fn terminate_direct_child(child: &mut std::process::Child, program: &Path) -> Result<()> {
    if child
        .try_wait()
        .map_err(|source| io_error("inspect child before termination", program, source))?
        .is_some()
    {
        return Ok(());
    }
    match child.kill() {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
            if child
                .try_wait()
                .map_err(|source| {
                    io_error("inspect child after termination race", program, source)
                })?
                .is_some()
            {
                Ok(())
            } else {
                Err(io_error("terminate child process", program, error))
            }
        }
        Err(source) => Err(io_error("terminate child process", program, source)),
    }
}

fn wait_for_readers(wait: ReaderWait<'_, '_>) -> Result<()> {
    let ReaderWait {
        stdout,
        stderr,
        stdin_writer,
        stdin_result,
        child,
        program,
        deadline,
        cancelled,
        termination,
    } = wait;
    while !stdout.is_finished() || !stderr.is_finished() || stdin_writer.is_some() {
        collect_finished_stdin_writer(stdin_writer, stdin_result, program);
        if cancelled.load(Ordering::Relaxed) && *termination != ProcessTermination::Interrupted {
            terminate_child(child, program)?;
            *termination = ProcessTermination::Interrupted;
        }
        if *termination == ProcessTermination::Exited && deadline_reached(deadline) {
            terminate_child(child, program)?;
            *termination = ProcessTermination::TimedOut;
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

struct CapturedOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

struct CaptureBudget {
    limit: usize,
    retained: AtomicUsize,
}

impl CaptureBudget {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            retained: AtomicUsize::new(0),
        }
    }

    fn claim(&self, requested: usize) -> std::io::Result<usize> {
        let mut retained = self.retained.load(Ordering::Relaxed);
        loop {
            let remaining = self.limit.checked_sub(retained).ok_or_else(|| {
                std::io::Error::other("captured output exceeded its configured limit")
            })?;
            let claimed = requested.min(remaining);
            let updated = retained
                .checked_add(claimed)
                .ok_or_else(|| std::io::Error::other("captured output byte count overflowed"))?;
            match self.retained.compare_exchange_weak(
                retained,
                updated,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(claimed),
                Err(observed) => retained = observed,
            }
        }
    }
}

fn read_captured(
    mut reader: impl Read,
    budget: Option<&CaptureBudget>,
) -> std::io::Result<CapturedOutput> {
    let mut output = Vec::new();
    let mut truncated = false;
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let retained = match budget {
            Some(budget) => budget.claim(read)?,
            None => read,
        };
        truncated |= retained < read;
        output
            .try_reserve(retained)
            .map_err(std::io::Error::other)?;
        output.extend_from_slice(&buffer[..retained]);
    }
    Ok(CapturedOutput {
        bytes: output,
        truncated,
    })
}

fn process_deadline(timeout: Option<Duration>) -> Result<Option<Instant>> {
    timeout
        .map(|duration| {
            Instant::now().checked_add(duration).ok_or_else(|| {
                SpecLoopError::Config("process timeout exceeds monotonic clock range".to_owned())
            })
        })
        .transpose()
}

fn deadline_reached(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|limit| Instant::now() >= limit)
}

fn join_reader(
    handle: thread::ScopedJoinHandle<'_, std::io::Result<CapturedOutput>>,
    program: &Path,
) -> Result<CapturedOutput> {
    let result = handle.join().map_err(|_| {
        SpecLoopError::Process(format!("output reader for {} panicked", program.display()))
    })?;
    result.map_err(|source| io_error("read child output", program, source))
}

fn join_stdin_writer(
    handle: thread::ScopedJoinHandle<'_, std::io::Result<StdinOutcome>>,
    program: &Path,
) -> Result<StdinOutcome> {
    let result = handle.join().map_err(|_| {
        SpecLoopError::Process(format!("stdin writer for {} panicked", program.display()))
    })?;
    result.map_err(|source| io_error("write child stdin", program, source))
}

/// Returns [`SpecLoopError::Interrupted`] when cancellation has been requested.
pub fn ensure_not_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        Err(SpecLoopError::Interrupted)
    } else {
        Ok(())
    }
}

pub fn status_success(output: &ChildOutput) -> bool {
    output.termination == ProcessTermination::Exited
        && output.status.is_some_and(|status| status.success())
        && !output.stdout_truncated
        && !output.stderr_truncated
}
