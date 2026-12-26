//! Commands in the shell of the system.

use std::{
    collections::VecDeque,
    io::{self, PipeReader, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(30);
/// Processes left in the background can keep the output open for ever.
const LAST_OUTPUT: Duration = Duration::from_millis(500);
/// The beginning and the end of a long output explain the most.
const HEAD: usize = 8 * 1024;
const TAIL: usize = 24 * 1024;

pub const SHELL: &str = if cfg!(windows) {
    "Windows PowerShell"
} else {
    "sh"
};

#[derive(Debug)]
pub struct Finished {
    pub end: End,
    pub output: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The code is unknown if a signal ended the process.
    Exited(Option<i32>),
    TimedOut,
    Stopped,
}

/// Runs until the command ends, the time is over or `stop` is set. Then it also
/// ends every process that the command has started. Blocks.
pub fn run(
    command: &str,
    folder: &Path,
    timeout: Duration,
    stop: &AtomicBool,
) -> io::Result<Finished> {
    let (reader, writer) = io::pipe()?;
    let mut shell = shell(command);
    shell
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let mut child = shell.spawn()?;
    // Holds the other end of the pipe, which would never close.
    drop(shell);

    let output = Arc::new(Mutex::new(Output::default()));
    let reading = thread::spawn({
        let output = output.clone();
        move || collect(reader, &output)
    });
    let end = wait(&mut child, timeout, stop)?;
    let deadline = Instant::now() + LAST_OUTPUT;
    while !reading.is_finished() && Instant::now() < deadline {
        thread::sleep(POLL);
    }
    let output = output
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .to_text();
    Ok(Finished { end, output })
}

fn wait(child: &mut Child, timeout: Duration, stop: &AtomicBool) -> io::Result<End> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(End::Exited(ExitStatus::code(&status)));
        }
        let end = match () {
            () if stop.load(Ordering::Relaxed) => End::Stopped,
            () if Instant::now() >= deadline => End::TimedOut,
            () => {
                thread::sleep(POLL);
                continue;
            }
        };
        end_tree(child)?;
        child.wait()?;
        return Ok(end);
    }
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // PowerShell writes in an old encoding and forgets the exit code otherwise.
    let script = format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         {command}\n\
         $ok = $?; if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; if (-not $ok) {{ exit 1 }}"
    );
    let mut shell = Command::new("powershell.exe");
    shell
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(script)
        .creation_flags(CREATE_NO_WINDOW);
    shell
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    use std::os::unix::process::CommandExt;

    let mut shell = Command::new("sh");
    // A group of its own, so that everything in it can be ended together.
    shell.arg("-c").arg(command).process_group(0);
    shell
}

#[cfg(windows)]
fn end_tree(child: &mut Child) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ended = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if ended.success() {
        Ok(())
    } else {
        child.kill()
    }
}

#[cfg(unix)]
fn end_tree(child: &mut Child) -> io::Result<()> {
    let ended = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if ended.success() {
        Ok(())
    } else {
        child.kill()
    }
}

fn collect(mut reader: PipeReader, output: &Mutex<Output>) {
    let mut buffer = [0; 8 * 1024];
    // An error means that the pipe is gone, which is the end as well.
    while let Ok(count @ 1..) = reader.read(&mut buffer) {
        output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(&buffer[..count]);
    }
}

#[derive(Default)]
struct Output {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    skipped: usize,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) {
        let (head, rest) = bytes.split_at(bytes.len().min(HEAD - self.head.len()));
        self.head.extend(head);
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(TAIL);
        self.tail.drain(..excess);
        self.skipped += excess;
    }

    fn to_text(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.skipped == 0 {
            let all = [self.head.as_slice(), &tail].concat();
            return String::from_utf8_lossy(&all).trim_end().to_owned();
        }
        format!(
            "{}\n[{} bytes left out]\n{}",
            String::from_utf8_lossy(&self.head),
            self.skipped,
            String::from_utf8_lossy(&tail).trim_end(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn run_here(command: &str, timeout: Duration, stop: bool) -> Finished {
        let folder = tempfile::tempdir().unwrap();
        run(command, folder.path(), timeout, &AtomicBool::new(stop)).unwrap()
    }

    #[test]
    fn output_and_exit_code_are_reported() {
        let finished = run_here("echo 'zażółć \"it\"'", LONG, false);
        assert_eq!(finished.end, End::Exited(Some(0)));
        assert_eq!(finished.output, "zażółć \"it\"");
        assert_eq!(run_here("exit 3", LONG, false).end, End::Exited(Some(3)));
    }

    #[test]
    fn errors_are_part_of_the_output() {
        let finished = run_here("this-does-not-exist", LONG, false);
        assert_ne!(finished.end, End::Exited(Some(0)));
        assert!(finished.output.contains("this-does-not-exist"));
    }

    #[test]
    fn a_command_ends_when_its_time_is_over_or_it_is_stopped() {
        let start = Instant::now();
        let short = Duration::from_millis(300);
        assert_eq!(run_here("sleep 30", short, false).end, End::TimedOut);
        assert_eq!(run_here("sleep 30", LONG, true).end, End::Stopped);
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn long_output_keeps_its_beginning_and_its_end() {
        let mut output = Output::default();
        output.push(b"first");
        output.push(&vec![b'.'; HEAD + TAIL]);
        output.push(b"last");
        let text = output.to_text();
        assert!(text.starts_with("first") && text.ends_with("last"));
        assert!(text.contains("[9 bytes left out]"));
    }
}
