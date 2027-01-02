/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![allow(unsafe_code)]

use std::ffi::{OsStr, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, RawHandle};
use std::path::Path;
use std::ptr::NonNull;

unsafe extern "C" {
    fn servo_appcontainer_spawn(
        executable: *const u16,
        command: *const u16,
        handles: *const RawHandle,
        count: usize,
        error: *mut u32,
    ) -> *mut c_void;
    fn servo_appcontainer_pid(process: *const c_void) -> u32;
    fn servo_appcontainer_retire(process: *mut c_void) -> u32;
    fn servo_appcontainer_destroy(process: *mut c_void) -> u32;
}

/// An isolated child and its profile, retained until bounded retirement.
/// This launcher alone does not provide Servo's content IPC transport.
pub struct AppContainerProcess(NonNull<c_void>);

// The native owner has no thread affinity and all mutation requires &mut self.
unsafe impl Send for AppContainerProcess {}

impl AppContainerProcess {
    /// Spawn with only the explicitly listed inheritable capabilities.
    /// `command` is a complete Windows command line including its executable.
    pub fn spawn(
        executable: &Path,
        command: &OsStr,
        handles: &[BorrowedHandle<'_>],
    ) -> io::Result<Self> {
        fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
            let mut value: Vec<_> = value.encode_wide().collect();
            if value.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            value.push(0);
            Ok(value)
        }
        let executable = wide(executable.as_os_str())?;
        let command = wide(command)?;
        let handles: Vec<_> = handles.iter().map(AsRawHandle::as_raw_handle).collect();
        let mut error = 0;
        // All pointers are borrowed for spawn; the returned owner retains no input buffer.
        let process = unsafe {
            servo_appcontainer_spawn(
                executable.as_ptr(),
                command.as_ptr(),
                handles.as_ptr(),
                handles.len(),
                &mut error,
            )
        };
        NonNull::new(process)
            .map(Self)
            .ok_or_else(|| io::Error::from_raw_os_error(error as i32))
    }

    pub fn id(&self) -> u32 {
        // The owner remains valid until Drop.
        unsafe { servo_appcontainer_pid(self.0.as_ptr()) }
    }

    pub(crate) fn reap(&mut self) -> io::Result<()> {
        // Exclusive access serializes retirement with destruction.
        match unsafe { servo_appcontainer_retire(self.0.as_ptr()) } {
            0 => Ok(()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

impl Drop for AppContainerProcess {
    fn drop(&mut self) {
        // Destruction also kills the child if its lifecycle registration failed.
        let error = unsafe { servo_appcontainer_destroy(self.0.as_ptr()) };
        if error != 0 {
            log::warn!(
                "Failed to retire isolated content process: {}",
                io::Error::from_raw_os_error(error as i32)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_launch_inputs() {
        for (executable, command) in [("\0", "unused"), ("unused", "\0"), ("unused", "unused")] {
            let error =
                AppContainerProcess::spawn(Path::new(executable), OsStr::new(command), &[]).err();
            assert!(error.is_some_and(|error| error.kind() == io::ErrorKind::InvalidInput));
        }
    }
}
