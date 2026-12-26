/*
 * Injects a DLL into a running Windows process under Wine.
 *
 * Usage: ps_ableton_inject.exe "<exe name>" "<windows path to dll>"
 * Runs inside the same Wine prefix as Ableton. Built without the C runtime; see build.sh.
 */
typedef unsigned int DWORD;
typedef int BOOL;
typedef long LONG;
typedef unsigned long long SIZE_T;
typedef void *HANDLE;
typedef void *HMODULE;
typedef void *LPVOID;
typedef const char *LPCSTR;
typedef char *LPSTR;

#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define INVALID_HANDLE_VALUE ((HANDLE)(long long)-1)
#define TH32CS_SNAPPROCESS 0x00000002
#define PROCESS_CREATE_THREAD 0x0002
#define PROCESS_VM_OPERATION 0x0008
#define PROCESS_VM_WRITE 0x0020
#define PROCESS_QUERY_INFORMATION 0x0400
#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define PAGE_READWRITE 0x04

struct PROCESSENTRY32W {
    DWORD dwSize;
    DWORD cntUsage;
    DWORD th32ProcessID;
    unsigned long long th32DefaultHeapID;
    DWORD th32ModuleID;
    DWORD cntThreads;
    DWORD th32ParentProcessID;
    LONG pcPriClassBase;
    DWORD dwFlags;
    unsigned short szExeFile[260];
};

__declspec(dllimport) HANDLE WINAPI CreateToolhelp32Snapshot(DWORD, DWORD);
__declspec(dllimport) BOOL WINAPI Process32FirstW(HANDLE, struct PROCESSENTRY32W *);
__declspec(dllimport) BOOL WINAPI Process32NextW(HANDLE, struct PROCESSENTRY32W *);
__declspec(dllimport) BOOL WINAPI CloseHandle(HANDLE);
__declspec(dllimport) HANDLE WINAPI OpenProcess(DWORD, BOOL, DWORD);
__declspec(dllimport) LPVOID WINAPI VirtualAllocEx(HANDLE, LPVOID, SIZE_T, DWORD, DWORD);
__declspec(dllimport) BOOL WINAPI WriteProcessMemory(HANDLE, LPVOID, const void *, SIZE_T, SIZE_T *);
__declspec(dllimport) HMODULE WINAPI GetModuleHandleA(LPCSTR);
__declspec(dllimport) void *WINAPI GetProcAddress(HMODULE, LPCSTR);
__declspec(dllimport) HANDLE WINAPI CreateRemoteThread(HANDLE, void *, SIZE_T,
    DWORD (WINAPI *)(void *), LPVOID, DWORD, DWORD *);
__declspec(dllimport) DWORD WINAPI WaitForSingleObject(HANDLE, DWORD);
__declspec(dllimport) BOOL WINAPI GetExitCodeThread(HANDLE, DWORD *);
__declspec(dllimport) HANDLE WINAPI GetStdHandle(DWORD);
__declspec(dllimport) BOOL WINAPI WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) LPCSTR WINAPI GetCommandLineA(void);
__declspec(dllimport) void WINAPI ExitProcess(DWORD);
__declspec(dllimport) int WINAPI lstrlenA(LPCSTR);
__declspec(dllimport) int WINAPI wsprintfA(LPSTR, LPCSTR, ...);

static void out(const char *text) {
    DWORD written;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), text, (DWORD)lstrlenA(text), &written, 0);
}

static int streq_ci_ascii(const unsigned short *wide, const char *ascii) {
    for (;;) {
        unsigned short wc = *wide++;
        if (wc >= 'A' && wc <= 'Z') wc += 32;
        char ac = *ascii++;
        if (ac >= 'A' && ac <= 'Z') ac += 32;
        if (wc != (unsigned char)ac) return 0;
        if (!wc) return 1;
    }
}

static DWORD find_pid(const char *exe_name) {
    struct PROCESSENTRY32W entry;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return 0;
    entry.dwSize = (DWORD)sizeof(entry);
    DWORD pid = 0;
    if (Process32FirstW(snapshot, &entry)) {
        do {
            if (streq_ci_ascii(entry.szExeFile, exe_name)) {
                pid = entry.th32ProcessID;
                break;
            }
        } while (Process32NextW(snapshot, &entry));
    }
    CloseHandle(snapshot);
    return pid;
}

static char *parse_arg(char **cursor, char *out, int capacity) {
    char *p = *cursor;
    while (*p == ' ') p++;
    int length = 0;
    if (*p == '"') {
        p++;
        while (*p && *p != '"' && length < capacity - 1) out[length++] = *p++;
        if (*p == '"') p++;
    } else {
        while (*p && *p != ' ' && length < capacity - 1) out[length++] = *p++;
    }
    out[length] = 0;
    *cursor = p;
    return out;
}

void WINAPI mainCRTStartup(void) {
    char buffer[600];
    char *cursor = (char *)GetCommandLineA();
    char program[400], exe[128], dll[400];
    parse_arg(&cursor, program, 400);
    parse_arg(&cursor, exe, 128);
    parse_arg(&cursor, dll, 400);

    wsprintfA(buffer, "injector: target='%s' dll='%s'\r\n", exe, dll);
    out(buffer);
    DWORD pid = find_pid(exe);
    wsprintfA(buffer, "pid=%lu\r\n", pid);
    out(buffer);
    if (!pid) ExitProcess(2);

    HANDLE process = OpenProcess(
        PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION,
        0, pid);
    if (!process) { out("OpenProcess failed\r\n"); ExitProcess(3); }

    int length = lstrlenA(dll) + 1;
    LPVOID remote = VirtualAllocEx(process, 0, (SIZE_T)length, MEM_COMMIT | MEM_RESERVE,
                                   PAGE_READWRITE);
    if (!remote) { out("VirtualAllocEx failed\r\n"); ExitProcess(4); }

    SIZE_T written = 0;
    if (!WriteProcessMemory(process, remote, dll, (SIZE_T)length, &written)) {
        out("WriteProcessMemory failed\r\n");
        ExitProcess(5);
    }

    void *load_library = GetProcAddress(GetModuleHandleA("kernel32.dll"), "LoadLibraryA");
    if (!load_library) { out("LoadLibraryA not found\r\n"); ExitProcess(6); }

    HANDLE thread = CreateRemoteThread(process, 0, 0,
                                       (DWORD (WINAPI *)(void *))load_library, remote, 0, 0);
    if (!thread) { out("CreateRemoteThread failed\r\n"); ExitProcess(7); }
    WaitForSingleObject(thread, 5000);

    DWORD code = 0;
    GetExitCodeThread(thread, &code);
    wsprintfA(buffer, "remote LoadLibrary returned 0x%lx\r\n", code);
    out(buffer);
    ExitProcess(code ? 0 : 8);
}
