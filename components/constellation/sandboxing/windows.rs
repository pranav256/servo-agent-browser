/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::process::Child;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{io, thread};

use ipc_channel::IpcError;
use ipc_channel::ipc::{IpcOneShotServer, IpcSender};

pub(super) fn stop(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    child.kill()?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() >= Duration::from_secs(1) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Content process did not stop",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

pub(super) fn accept<T: Send + 'static>(
    server: IpcOneShotServer<IpcSender<T>>,
    token: String,
    child: &mut Child,
    timeout: Duration,
) -> Result<IpcSender<T>, IpcError> {
    // ipc-channel has no timed accept. A child can exit before it even opens the pipe.
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let worker = thread::Builder::new()
        .name("ContentBootstrap".into())
        .spawn(move || {
            let _ = tx.send(server.accept().map(|(_, sender)| sender));
        });
    if let Err(error) = worker {
        stop(child)?;
        return Err(error.into());
    }
    let error = loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => {
                if result.is_err() {
                    stop(child)?;
                }
                return result;
            },
            Err(RecvTimeoutError::Disconnected) => {
                stop(child)?;
                return Err(IpcError::Disconnected);
            },
            Err(RecvTimeoutError::Timeout) => {},
        }
        match child.try_wait() {
            Ok(Some(_)) => break IpcError::Disconnected,
            Err(error) => break error.into(),
            Ok(None) if start.elapsed() >= timeout => {
                break io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Content process bootstrap timed out",
                )
                .into();
            },
            Ok(None) => {},
        }
    };
    let stopped = stop(child);
    // Closing a local connection wakes an unconnected Windows one-shot pipe. If the
    // child already connected, its exit closes the pipe instead.
    drop(IpcSender::<IpcSender<T>>::connect(token));
    if let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(Duration::from_secs(1)) {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC accept did not cancel").into());
    }
    stopped?;
    Err(error)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn exit_before_connect() -> Result<(), IpcError> {
        let (server, token) = IpcOneShotServer::<IpcSender<u8>>::new()?;
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "exit 36"])
            .spawn()?;
        let start = Instant::now();
        let result = accept(server, token, &mut child, Duration::from_secs(10));
        assert!(matches!(result, Err(IpcError::Disconnected)));
        assert_eq!(child.try_wait()?.and_then(|status| status.code()), Some(36));
        assert!(start.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn silent_child_is_stopped() -> Result<(), IpcError> {
        let (server, token) = IpcOneShotServer::<IpcSender<u8>>::new()?;
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let result = accept(server, token, &mut child, Duration::from_millis(100));
        assert!(
            matches!(result, Err(IpcError::Io(error)) if error.kind() == io::ErrorKind::TimedOut && error.to_string() == "Content process bootstrap timed out")
        );
        assert!(child.try_wait()?.is_some());
        Ok(())
    }
}
