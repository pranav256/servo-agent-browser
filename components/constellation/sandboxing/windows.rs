/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::process::Child;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{io, thread};

use ipc_channel::IpcError;
use ipc_channel::ipc::{IpcOneShotServer, IpcSender};

fn wait_for_exit(child: &mut Child, timeout: Duration) -> io::Result<bool> {
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(false);
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn stop(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if let Err(error) = child.kill() {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        return Err(error);
    }
    if wait_for_exit(child, Duration::from_secs(1))? {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Content process did not stop",
    ))
}

pub(crate) fn reap(child: &mut Child) -> io::Result<()> {
    // The lifeline can close just before ordinary process teardown finishes.
    if wait_for_exit(child, Duration::from_secs(1))? {
        return Ok(());
    }
    stop(child)
}

pub(super) fn bootstrap<T: serde::Serialize + Send + 'static>(
    server: IpcOneShotServer<IpcSender<T>>,
    token: String,
    child: &mut Child,
    content: T,
    timeout: Duration,
) -> Result<(), IpcError> {
    // Both accept and send can block, including after the child returns its sender.
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let worker = thread::Builder::new()
        .name("ContentBootstrap".into())
        .spawn(move || {
            let result = server.accept().and_then(|(_, sender)| sender.send(content));
            let _ = tx.send(result);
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
        return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC bootstrap did not cancel").into());
    }
    stopped?;
    Err(error)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn exit_before_connect() -> Result<(), IpcError> {
        let (server, token) = IpcOneShotServer::<IpcSender<u8>>::new()?;
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "exit 36"])
            .spawn()?;
        let start = Instant::now();
        let result = bootstrap(server, token, &mut child, 0, Duration::from_secs(10));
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
        let result = bootstrap(server, token, &mut child, 0, Duration::from_millis(100));
        assert!(
            matches!(result, Err(IpcError::Io(error)) if error.kind() == io::ErrorKind::TimedOut && error.to_string() == "Content process bootstrap timed out")
        );
        assert!(child.try_wait()?.is_some());
        Ok(())
    }

    #[test]
    fn connected_child_must_read_bootstrap() -> Result<(), IpcError> {
        const TOKEN: &str = "SERVO_TEST_BOOTSTRAP_TOKEN";
        // Exceed the Windows IPC pipe buffer so a non-reader blocks the send.
        let payload = vec![42u8; 256 * 1024];
        if let Ok(token) = std::env::var(TOKEN) {
            let (sender, receiver) = ipc_channel::ipc::channel::<Vec<u8>>()?;
            IpcSender::connect(token)?.send(sender)?;
            if std::env::var_os("SERVO_TEST_STALL_RECEIVER").is_some() {
                io::stdout().write_all(b"sender delivered\n")?;
                thread::sleep(Duration::from_secs(6));
            }
            assert_eq!(
                receiver
                    .try_recv_timeout(Duration::from_secs(5))
                    .expect("bootstrap payload"),
                payload
            );
            return Ok(());
        }

        for stall in [false, true] {
            let (server, token) = IpcOneShotServer::new()?;
            let mut command = Command::new(std::env::current_exe()?);
            command
                .arg("connected_child_must_read_bootstrap")
                .env(TOKEN, &token)
                .env_remove("SERVO_TEST_STALL_RECEIVER");
            if stall {
                command
                    .env("SERVO_TEST_STALL_RECEIVER", "1")
                    .stdout(Stdio::piped());
            }
            let mut child = command.spawn()?;
            let result = bootstrap(
                server,
                token,
                &mut child,
                payload.clone(),
                Duration::from_secs(2),
            );
            if stall {
                assert!(
                    matches!(result, Err(IpcError::Io(error)) if error.kind() == io::ErrorKind::TimedOut && error.to_string() == "Content process bootstrap timed out")
                );
                assert!(child.try_wait()?.is_some());
                let mut trace = String::new();
                child
                    .stdout
                    .take()
                    .expect("piped stdout")
                    .read_to_string(&mut trace)?;
                assert!(trace.contains("sender delivered"));
            } else {
                result?;
                assert!(child.wait()?.success());
            }
        }
        Ok(())
    }
}
