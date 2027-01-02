/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#pragma once
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <userenv.h>

#include <cstdio>
#include <memory>
#include <string>
#include <vector>

namespace servo {
namespace windows {

// Own the process and profile together, including every failed launch path.
class AppContainerProcess {
    HANDLE process_ = nullptr;
    HANDLE job_ = nullptr;
    bool assigned_ = false;
    DWORD pid_ = 0;
    DWORD container_ = 0;
    std::wstring profile_;

public:
    AppContainerProcess() = default;
    AppContainerProcess(const AppContainerProcess &) = delete;
    AppContainerProcess &operator=(const AppContainerProcess &) = delete;

    ~AppContainerProcess() {
        const DWORD error = retire(0);
        if (error)
            std::fwprintf(stderr, L"appcontainer_cleanup_error=%lu pid=%lu profile=%ls\n",
                          error, pid_, profile_.c_str());
        if (job_)
            CloseHandle(job_);
        if (process_)
            CloseHandle(process_);
    }

    HANDLE handle() const { return process_; }
    DWORD id() const { return pid_; }
    DWORD container() const { return container_; }

    DWORD retire(DWORD grace_ms) {
        if (process_) {
            DWORD wait = WaitForSingleObject(process_, grace_ms);
            if (wait == WAIT_TIMEOUT) {
                if (!TerminateProcess(process_, 255)) {
                    const DWORD error = GetLastError();
                    if (WaitForSingleObject(process_, 0) != WAIT_OBJECT_0)
                        return error;
                }
                wait = WaitForSingleObject(process_, 1000);
            }
            if (wait != WAIT_OBJECT_0)
                return wait == WAIT_FAILED ? GetLastError() : ERROR_TIMEOUT;
        }
        if (assigned_) {
            if (!TerminateJobObject(job_, 255))
                return GetLastError();
            const auto deadline = GetTickCount64() + 1000;
            for (;;) {
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION accounting{};
                if (!QueryInformationJobObject(job_, JobObjectBasicAccountingInformation,
                                                &accounting, sizeof(accounting), nullptr))
                    return GetLastError();
                if (!accounting.ActiveProcesses)
                    break;
                if (GetTickCount64() >= deadline)
                    return ERROR_TIMEOUT;
                Sleep(1);
            }
        }
        if (!profile_.empty()) {
            const HRESULT deleted = DeleteAppContainerProfile(profile_.c_str());
            if (FAILED(deleted))
                return static_cast<DWORD>(deleted);
            profile_.clear();
        }
        return ERROR_SUCCESS;
    }

    static std::unique_ptr<AppContainerProcess> spawn(const wchar_t *executable, const wchar_t *command,
                                                     bool sandboxed, const HANDLE *handles, size_t count,
                                                     DWORD &error) {
        error = ERROR_INVALID_PARAMETER;
        if (!executable || !*executable || !command || !*command || !handles || !count)
            return nullptr;
        for (size_t i = 0; i < count; ++i) {
            DWORD flags = 0;
            if (!handles[i] || handles[i] == INVALID_HANDLE_VALUE ||
                !GetHandleInformation(handles[i], &flags) || !(flags & HANDLE_FLAG_INHERIT))
                return nullptr;
            for (size_t j = 0; j < i; ++j)
                if (handles[i] == handles[j])
                    return nullptr;
        }

        std::unique_ptr<AppContainerProcess> owner(new AppContainerProcess());
        PSID sid = nullptr;
        if (sandboxed) {
            static volatile LONG sequence = 0;
            owner->profile_ = L"Servo.Renderer." + std::to_wstring(GetCurrentProcessId()) + L"." +
                              std::to_wstring(GetTickCount64()) + L"." +
                              std::to_wstring(InterlockedIncrement(&sequence));
            const HRESULT created = CreateAppContainerProfile(owner->profile_.c_str(), L"Servo renderer",
                                                              L"Isolated content process", nullptr, 0, &sid);
            if (FAILED(created)) {
                owner->profile_.clear();
                error = static_cast<DWORD>(created);
                return nullptr;
            }
        }
        std::unique_ptr<void, decltype(&FreeSid)> owned_sid(sid, FreeSid);
        const DWORD attribute_count = sandboxed ? 2 : 1;
        SIZE_T bytes = 0;
        InitializeProcThreadAttributeList(nullptr, attribute_count, 0, &bytes);
        std::vector<void *> storage((bytes + sizeof(void *) - 1) / sizeof(void *));
        auto *attributes = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.data());
        SECURITY_CAPABILITIES capabilities{};
        capabilities.AppContainerSid = sid;
        STARTUPINFOEXW info{};
        info.StartupInfo.cb = sizeof(info);
        info.lpAttributeList = attributes;
        PROCESS_INFORMATION child{};
        bool created = false;
        std::wstring arguments(command);
        if (bytes && InitializeProcThreadAttributeList(attributes, attribute_count, 0, &bytes)) {
            if (UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                          const_cast<HANDLE *>(handles), count * sizeof(HANDLE), nullptr, nullptr) &&
                (!sandboxed || UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                                                        &capabilities, sizeof(capabilities), nullptr, nullptr))) {
                created = CreateProcessW(executable, arguments.data(), nullptr, nullptr, TRUE,
                                         EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                                         nullptr, nullptr, &info.StartupInfo, &child) != 0;
            }
            error = created ? ERROR_SUCCESS : GetLastError();
            DeleteProcThreadAttributeList(attributes);
        } else {
            error = GetLastError();
        }
        if (!created)
            return nullptr;

        owner->process_ = child.hProcess;
        owner->pid_ = child.dwProcessId;
        owner->job_ = CreateJobObjectW(nullptr, nullptr);
        const DWORD job_error = owner->job_ ? ERROR_SUCCESS : GetLastError();
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        HANDLE token = nullptr;
        DWORD is_container = 0, size = 0;
        const bool measured = OpenProcessToken(child.hProcess, TOKEN_QUERY, &token) &&
                              GetTokenInformation(token, TokenIsAppContainer, &is_container, sizeof(is_container), &size);
        const DWORD token_error = GetLastError();
        if (token)
            CloseHandle(token);
        bool ready = false;
        if (!measured || (is_container != 0) != sandboxed) {
            error = measured ? ERROR_ACCESS_DENIED : token_error;
        } else if (!owner->job_) {
            error = job_error;
        } else if (!SetInformationJobObject(owner->job_, JobObjectExtendedLimitInformation,
                                                            &limits, sizeof(limits)) ||
                   !AssignProcessToJobObject(owner->job_, child.hProcess)) {
            error = GetLastError();
        } else {
            owner->assigned_ = true;
            if (ResumeThread(child.hThread) == DWORD(-1))
                error = GetLastError();
            else
                ready = true;
        }
        CloseHandle(child.hThread);
        if (!ready) {
            const DWORD cleanup = owner->retire(0);
            if (cleanup)
                error = cleanup;
            return nullptr;
        }
        owner->container_ = is_container;
        error = ERROR_SUCCESS;
        return owner;
    }
};

inline HANDLE take_namespace_pipe(HANDLE pipe, DWORD parent, bool writing) {
    // Each content process installs one namespace connection before starting workers.
    static SRWLOCK admission = SRWLOCK_INIT;
    static bool taken[2] = {};
    AcquireSRWLockExclusive(&admission);
    HANDLE adopted = nullptr;
    DWORD owner = 0, flags = 0, mode = 0;
    if (taken[writing]) {
        SetLastError(ERROR_INVALID_HANDLE);
    } else if (pipe && pipe != INVALID_HANDLE_VALUE && parent != GetCurrentProcessId() &&
               GetHandleInformation(pipe, &flags) && (flags & HANDLE_FLAG_INHERIT) &&
               GetFileType(pipe) == FILE_TYPE_PIPE &&
               GetNamedPipeInfo(pipe, &mode, nullptr, nullptr, nullptr) &&
               ((mode & PIPE_SERVER_END) != 0) != writing &&
               GetNamedPipeServerProcessId(pipe, &owner) && owner == parent &&
               DuplicateHandle(GetCurrentProcess(), pipe, GetCurrentProcess(), &adopted,
                               writing ? FILE_GENERIC_WRITE : FILE_GENERIC_READ, FALSE, 0)) {
        taken[writing] = true;
        CloseHandle(pipe);
    }
    const DWORD error = GetLastError();
    ReleaseSRWLockExclusive(&admission);
    SetLastError(error);
    return adopted;
}

} // namespace windows
} // namespace servo
