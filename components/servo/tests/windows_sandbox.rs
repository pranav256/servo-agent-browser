/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![cfg(windows)]

use servo::{Opts, ServoBuilder, opts};

#[test]
fn refuse_sandbox_before_initializing_servo() -> Result<(), &'static str> {
    for multiprocess in [false, true] {
        let result = std::panic::catch_unwind(|| {
            let options = Opts {
                sandbox: true,
                multiprocess,
                ..Default::default()
            };
            ServoBuilder::default().opts(options).build();
        });
        let Err(error) = result else {
            return Err("Servo started despite an unsupported sandbox request");
        };
        if error.downcast_ref::<&str>().copied()
            != Some("Renderer sandboxing is not supported on Windows; refusing to start.")
        {
            std::panic::resume_unwind(error);
        }
    }

    // A refused build must leave the process-wide options unset.
    opts::initialize_options(Opts::default());
    Ok(())
}
