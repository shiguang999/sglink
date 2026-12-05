#include <windows.h>
#include <stdio.h>
#include "crashguard.h"

static wchar_t g_path[MAX_PATH * 2];
static LPTOP_LEVEL_EXCEPTION_FILTER g_prev;

/* Runs for exceptions nobody handled, including those on threads Go does not
 * own (Media Foundation and driver worker threads), which otherwise end the
 * process without a word. Only async-signal-safe-ish Win32 calls here. */
static LONG WINAPI mxpyrd_unhandled(EXCEPTION_POINTERS *ep) {
    HANDLE f = CreateFileW(g_path, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                           OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f != INVALID_HANDLE_VALUE) {
        char buf[1024];
        wchar_t modw[MAX_PATH];
        char mod[MAX_PATH * 3];
        HMODULE hm = NULL;
        void *addr = ep && ep->ExceptionRecord ? ep->ExceptionRecord->ExceptionAddress : NULL;
        DWORD code = ep && ep->ExceptionRecord ? ep->ExceptionRecord->ExceptionCode : 0;
        ULONG_PTR info0 = 0, info1 = 0;
        if (ep && ep->ExceptionRecord && ep->ExceptionRecord->NumberParameters >= 2) {
            info0 = ep->ExceptionRecord->ExceptionInformation[0];
            info1 = ep->ExceptionRecord->ExceptionInformation[1];
        }
        mod[0] = 0;
        if (addr && GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                           GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                       (LPCWSTR)addr, &hm) &&
            GetModuleFileNameW(hm, modw, MAX_PATH)) {
            WideCharToMultiByte(CP_UTF8, 0, modw, -1, mod, sizeof(mod), NULL, NULL);
        }
        SYSTEMTIME st;
        GetLocalTime(&st);
        int n = _snprintf(buf, sizeof(buf) - 1,
                          "%04d-%02d-%02d %02d:%02d:%02d  native exception 0x%08lX at %p "
                          "(%s+0x%llX), thread %lu, info %llX %llX\r\n",
                          st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond,
                          (unsigned long)code, addr, mod[0] ? mod : "?",
                          (unsigned long long)((char *)addr - (char *)hm),
                          (unsigned long)GetCurrentThreadId(),
                          (unsigned long long)info0, (unsigned long long)info1);
        if (n > 0) {
            DWORD w = 0;
            WriteFile(f, buf, (DWORD)n, &w, NULL);
        }
        CloseHandle(f);
        /* The log is hidden while empty; show it now that it has content. */
        SetFileAttributesW(g_path, FILE_ATTRIBUTE_NORMAL);
    }
    if (g_prev) {
        return g_prev(ep);
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

void mxpyrd_crashguard_install(const wchar_t *path) {
    lstrcpynW(g_path, path, (int)(sizeof(g_path) / sizeof(g_path[0])));
    g_prev = SetUnhandledExceptionFilter(mxpyrd_unhandled);
}

static DWORD WINAPI mxpyrd_crash_thread(LPVOID arg) {
    (void)arg;
    volatile int *p = (volatile int *)0;
    *p = 1;
    return 0;
}

/* Test hook (MXPYRD_CRASHTEST=native): fault on a thread Go does not own. */
void mxpyrd_crashguard_test_native(void) {
    HANDLE t = CreateThread(NULL, 0, mxpyrd_crash_thread, NULL, 0, NULL);
    if (t) {
        WaitForSingleObject(t, INFINITE);
        CloseHandle(t);
    }
}
