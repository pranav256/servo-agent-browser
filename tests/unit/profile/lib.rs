/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![cfg(test)]

mod time;

#[test]
fn content_exit_only_removes_its_own_reporter_if_registered() {
    use profile::mem::Profiler;
    use profile_traits::mem::{ProfilerMsg, Reporter};
    use servo_base::generic_channel::{self, GenericCallback};

    let (sender, receiver) = generic_channel::channel().unwrap();
    let register = |pid| {
        ProfilerMsg::RegisterReporter(
            format!("system-content-{pid}"),
            Reporter(GenericCallback::new(|_| {}).unwrap()),
        )
    };
    for message in [
        register(1),
        ProfilerMsg::ContentProcessExited(2), // Failed before registration.
        register(3),
        ProfilerMsg::ContentProcessExited(3),
        register(3), // PID reuse must succeed.
        ProfilerMsg::UnregisterReporter("system-content-1".into()),
        ProfilerMsg::Exit,
    ] {
        sender.send(message).unwrap();
    }
    let mut profiler = Profiler::new(receiver);
    profiler.start();
    assert!(matches!(
        profiler.port.try_recv(),
        Err(generic_channel::TryReceiveError::Empty)
    ));
}
