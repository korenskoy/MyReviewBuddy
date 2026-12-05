//! Process-group cancellation for local CLI transports.

use super::{Cancellation, ProviderError};
use crate::git::process::ProcessResult;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn isolate(command: &mut Command) {
    command.process_group(0);
}

pub fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn capture(
    mut command: Command,
    input: Vec<u8>,
    cancel: &Cancellation,
    timeout: Option<Duration>,
) -> Result<ProcessResult, ProviderError> {
    if cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    isolate(&mut command);
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ProviderError::NotInstalled,
            _ => ProviderError::Failed(format!("Could not start the provider ({:?}).", e.kind())),
        })?;
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let input = std::thread::spawn(move || stdin.write_all(&input));
    fn reader(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = vec![];
            let _ = pipe.read_to_end(&mut out);
            out
        })
    }
    let output = reader(child.stdout.take().unwrap());
    let errors = reader(child.stderr.take().unwrap());
    let start = Instant::now();
    let status = loop {
        let cancelled = cancel.is_cancelled();
        if cancelled || timeout.is_some_and(|t| start.elapsed() >= t) {
            kill_group(pid);
            let _ = child.wait();
            return Err(if cancelled { ProviderError::Cancelled } else {
                ProviderError::Failed("The provider did not respond before the timeout.".into())
            });
        }
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(_) => {
                kill_group(pid);
                let _ = child.wait();
                return Err(ProviderError::Failed("Could not wait for the provider.".into()));
            }
        };
        if let Some(status) = status.filter(|_| output.is_finished() && errors.is_finished()) {
            break status.code().unwrap_or(-1);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = input.join();
    Ok(ProcessResult { status, stdout: output.join().unwrap_or_default(), stderr: errors.join().unwrap_or_default() })
}
