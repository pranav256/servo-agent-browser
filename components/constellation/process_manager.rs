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
    Sandboxed(u32),
}

impl Process {
    fn pid(&self) -> u32 {
        match self {
            Self::Unsandboxed(child) => child.id(),
            Self::Sandboxed(pid) => *pid,
        }
    }

    pub(crate) fn wait(&mut self) {
        match self {
            Self::Unsandboxed(child) => {
                let _ = child.wait();
            },
            Self::Sandboxed(_pid) => {
                // TODO: use nix::waitpid() on supported platforms.
                warn!("wait() is not yet implemented for sandboxed processes.");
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
        let (mut process, _, has_system_reporter) = self.processes.swap_remove(index);
        debug!("Removing process pid={}", process.pid());
        if has_system_reporter {
            self.mem_profiler_chan
                .send(ProfilerMsg::UnregisterReporter(format!(
                    "system-content-{}",
                    process.pid()
                )));
        }
        process.wait();
    }
}
