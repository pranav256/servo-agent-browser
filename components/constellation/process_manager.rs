/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::process::Child;

use crossbeam_channel::{Receiver, Select};
use log::{debug, warn};
use profile_traits::mem::{ProfilerChan, ProfilerMsg};
use servo_base::generic_channel::SendError;

pub enum Process {
    Unsandboxed(Child),
    #[cfg(not(windows))]
    Sandboxed(u32),
    #[cfg(windows)]
    Sandboxed(crate::windows_sandbox::AppContainerProcess),
}

impl Process {
    fn pid(&self) -> u32 {
        match self {
            Self::Unsandboxed(child) => child.id(),
            #[cfg(not(windows))]
            Self::Sandboxed(pid) => *pid,
            #[cfg(windows)]
            Self::Sandboxed(child) => child.id(),
        }
    }

    pub(crate) fn wait(&mut self) {
        match self {
            Self::Unsandboxed(child) => {
                #[cfg(windows)]
                if let Err(error) = crate::sandboxing::reap(child) {
                    warn!("Failed to reap content process pid={}: {error}", child.id());
                }
                #[cfg(not(windows))]
                let _ = child.wait();
            },
            #[cfg(not(windows))]
            Self::Sandboxed(_pid) => {
                // TODO: use nix::waitpid() on supported platforms.
                warn!("wait() is not yet implemented for sandboxed processes.");
            },
            #[cfg(windows)]
            Self::Sandboxed(child) => {
                if let Err(error) = child.reap() {
                    warn!(
                        "Failed to reap isolated content process pid={}: {error}",
                        child.id()
                    );
                }
            },
        }
    }
}

type ProcessReceiver = Receiver<Result<(), SendError>>;

pub(crate) struct ProcessManager {
    processes: Vec<(Process, ProcessReceiver, bool)>,
    mem_profiler_chan: ProfilerChan,
}

impl ProcessManager {
    pub fn new(mem_profiler_chan: ProfilerChan) -> Self {
        Self {
            processes: vec![],
            mem_profiler_chan,
        }
    }

    pub fn add_script(&mut self, receiver: ProcessReceiver, process: Process) {
        debug!("Adding script process pid={}", process.pid());
        self.processes.push((process, receiver, true));
    }

    pub fn add_service_worker(&mut self, receiver: ProcessReceiver, process: Process) {
        debug!("Adding service worker process pid={}", process.pid());
        self.processes.push((process, receiver, false));
    }

    pub fn register<'a>(&'a self, select: &mut Select<'a>) {
        for (_, receiver, _) in &self.processes {
            select.recv(receiver);
        }
    }

    pub fn receiver_at(&self, index: usize) -> &ProcessReceiver {
        &self.processes[index].1
    }

    #[servo_tracing::instrument(skip_all)]
    pub fn remove(&mut self, index: usize) {
        let (mut process, _, is_script) = self.processes.swap_remove(index);
        debug!("Removing process pid={}", process.pid());
        if is_script {
            self.mem_profiler_chan
                .send(ProfilerMsg::ContentProcessExited(process.pid()));
        }
        process.wait();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn retirement_reaps_clean_and_stalled_children() -> std::io::Result<()> {
        const DELAY: &str = "SERVO_TEST_RETIREMENT_DELAY_MS";
        if let Ok(delay) = std::env::var(DELAY) {
            std::io::stdout().write_all(b"ready\n")?;
            std::io::stdout().flush()?;
            std::thread::sleep(Duration::from_millis(delay.parse().expect("child delay")));
            std::process::exit(37);
        }
        for delay in [0, 100, 10000] {
            let child = Command::new(std::env::current_exe()?)
                .args(["retirement_reaps_clean_and_stalled_children", "--nocapture"])
                .env(DELAY, delay.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut process = Process::Unsandboxed(child);
            let Process::Unsandboxed(child) = &mut process else {
                unreachable!();
            };
            let mut output = BufReader::new(child.stdout.take().expect("piped stdout"));
            let mut line = String::new();
            while !line.contains("ready") {
                assert_ne!(output.read_line(&mut line)?, 0, "child exited before ready");
            }
            if delay == 0 {
                child.wait()?;
            }
            let start = Instant::now();
            process.wait();
            let elapsed = start.elapsed();
            let Process::Unsandboxed(child) = &mut process else {
                unreachable!();
            };
            let status = child.try_wait()?.expect("child must be reaped");
            if delay < 10000 {
                assert_eq!(status.code(), Some(37), "preserve normal child exit");
            } else {
                assert!(
                    elapsed < Duration::from_secs(4),
                    "retirement took {elapsed:?}"
                );
                assert_ne!(status.code(), Some(37), "stalled child must be stopped");
            }
        }
        Ok(())
    }
}
