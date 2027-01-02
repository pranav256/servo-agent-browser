/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#include "windows_appcontainer.h"

using servo::windows::AppContainerProcess;

extern "C" AppContainerProcess *servo_appcontainer_spawn(const wchar_t *executable, const wchar_t *command,
                                                       const HANDLE *handles, size_t count, DWORD *error) {
    try {
        return AppContainerProcess::spawn(executable, command, true, handles, count, *error).release();
    } catch (...) {
        *error = ERROR_NOT_ENOUGH_MEMORY;
        return nullptr;
    }
}

extern "C" DWORD servo_appcontainer_pid(const AppContainerProcess *process) {
    return process->id();
}

extern "C" DWORD servo_appcontainer_retire(AppContainerProcess *process) {
    return process->retire(1000);
}

extern "C" DWORD servo_appcontainer_destroy(AppContainerProcess *process) {
    const DWORD result = process->retire(0);
    delete process;
    return result;
}
