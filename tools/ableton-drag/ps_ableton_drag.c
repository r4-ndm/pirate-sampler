/*
 * Pirate Sampler - Wine drag bridge for Ableton Live.
 *
 * Ableton runs on a Wine build whose winex11.drv has no XDND source role: clips dragged out of
 * Ableton never produce X11 drag events. Wine's OLE drag loop does create an invisible tracker
 * window ("WineDragDropTracker32") holding the IDataObject with the dragged CF_HDROP files. This
 * DLL is injected into Ableton (see ps_ableton_inject.c), watches that tracker window through a
 * WinEvent hook, reads the file paths, and sends them over loopback UDP to Pirate Sampler.
 *
 * Built without the C runtime using clang + Wine's import libraries; see build.sh.
 */
typedef unsigned short WORD;
typedef unsigned int DWORD;
typedef unsigned int UINT;
typedef int BOOL;
typedef long LONG;
typedef long long LONG_PTR;
typedef long long LRESULT;
typedef unsigned long long UINT_PTR;
typedef unsigned long long SOCKET;
typedef void *HANDLE;
typedef void *HWND;
typedef void *HMODULE;
typedef void *HINSTANCE;
typedef void *HWINEVENTHOOK;
typedef void *HDROP;
typedef const char *LPCSTR;
typedef char *LPSTR;
typedef const unsigned short *LPCWSTR;
typedef unsigned short *LPWSTR;

#define WINAPI __stdcall
#define CALLBACK __stdcall
#define DLL_PROCESS_ATTACH 1
#define FILE_APPEND_DATA 0x0004
#define FILE_SHARE_READ 1
#define FILE_SHARE_WRITE 2
#define OPEN_ALWAYS 4
#define FILE_ATTRIBUTE_NORMAL 0x80
#define INVALID_HANDLE_VALUE ((HANDLE)(LONG_PTR)-1)
#define EVENT_OBJECT_CREATE 0x8000
#define EVENT_OBJECT_DESTROY 0x8001
#define OBJID_WINDOW 0
#define WINEVENT_OUTOFCONTEXT 0
#define DATADIR_GET 1
#define CF_HDROP 15
#define TYMED_HGLOBAL 1
#define MAX_PATH 260
#define AF_INET 2
#define SOCK_DGRAM 2
#define IPPROTO_UDP 17
#define INVALID_SOCKET (~(SOCKET)0)
#define WM_KEYDOWN 0x0100
#define VK_ESCAPE 0x1B

/* Keep in sync with PORT in crates/pirate-sampler/src/ableton_drag.rs. */
#define PS_ABLETON_DRAG_PORT 47823

typedef struct { WORD cfFormat; void *ptd; DWORD dwAspect; LONG lindex; DWORD tymed; } FORMATETC;
typedef struct { DWORD tymed; DWORD pad; void *u; void *pUnkForRelease; } STGMEDIUM;

typedef struct IEnumFORMATETC IEnumFORMATETC;
typedef struct {
    long (WINAPI *QueryInterface)(void *, const void *, void **);
    unsigned long (WINAPI *AddRef)(void *);
    unsigned long (WINAPI *Release)(void *);
    long (WINAPI *Next)(IEnumFORMATETC *, unsigned long, FORMATETC *, unsigned long *);
    long (WINAPI *Skip)(IEnumFORMATETC *, unsigned long);
    long (WINAPI *Reset)(IEnumFORMATETC *);
    long (WINAPI *Clone)(IEnumFORMATETC *, IEnumFORMATETC **);
} IEnumFORMATETCVtbl;
struct IEnumFORMATETC { IEnumFORMATETCVtbl *vtbl; };

typedef struct {
    long (WINAPI *QueryInterface)(void *, const void *, void **);
    unsigned long (WINAPI *AddRef)(void *);
    unsigned long (WINAPI *Release)(void *);
    long (WINAPI *GetData)(void *, FORMATETC *, STGMEDIUM *);
    long (WINAPI *GetDataHere)(void *, FORMATETC *, STGMEDIUM *);
    long (WINAPI *QueryGetData)(void *, FORMATETC *);
    long (WINAPI *GetCanonicalFormatEtc)(void *, FORMATETC *, FORMATETC *);
    long (WINAPI *SetData)(void *, FORMATETC *, STGMEDIUM *, BOOL);
    long (WINAPI *EnumFormatEtc)(void *, DWORD, IEnumFORMATETC **);
} IDataObjectVtbl;
typedef struct { IDataObjectVtbl *vtbl; } IDataObject;

typedef struct {
    unsigned short family;
    unsigned short port;
    unsigned int addr;
    char zero[8];
} SOCKADDR_IN;

__declspec(dllimport) HANDLE WINAPI CreateFileA(LPCSTR, DWORD, DWORD, void *, DWORD, DWORD, HANDLE);
__declspec(dllimport) BOOL WINAPI WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) BOOL WINAPI CloseHandle(HANDLE);
__declspec(dllimport) DWORD WINAPI GetCurrentProcessId(void);
__declspec(dllimport) int WINAPI wsprintfA(LPSTR, LPCSTR, ...);
__declspec(dllimport) int WINAPI lstrlenA(LPCSTR);
__declspec(dllimport) DWORD WINAPI GetEnvironmentVariableA(LPCSTR, LPSTR, DWORD);
__declspec(dllimport) BOOL WINAPI DisableThreadLibraryCalls(HMODULE);
__declspec(dllimport) HANDLE WINAPI CreateThread(void *, unsigned long long,
    DWORD (WINAPI *)(void *), void *, DWORD, DWORD *);
__declspec(dllimport) void WINAPI Sleep(DWORD);
__declspec(dllimport) HWINEVENTHOOK WINAPI SetWinEventHook(DWORD, DWORD, HMODULE,
    void (CALLBACK *)(HWINEVENTHOOK, DWORD, HWND, LONG, LONG, DWORD, DWORD), DWORD, DWORD, DWORD);
__declspec(dllimport) BOOL WINAPI GetMessageW(void *, HWND, UINT, UINT);
__declspec(dllimport) BOOL WINAPI DispatchMessageW(const void *);
__declspec(dllimport) int WINAPI GetClassNameW(HWND, LPWSTR, int);
__declspec(dllimport) LONG_PTR WINAPI GetWindowLongPtrW(HWND, int);
__declspec(dllimport) UINT WINAPI DragQueryFileW(HDROP, UINT, LPWSTR, UINT);
__declspec(dllimport) HMODULE WINAPI GetModuleHandleA(LPCSTR);
__declspec(dllimport) void *WINAPI GetProcAddress(HMODULE, LPCSTR);
__declspec(dllimport) HANDLE WINAPI GetProcessHeap(void);
__declspec(dllimport) BOOL WINAPI HeapFree(HANDLE, DWORD, void *);
__declspec(dllimport) int WINAPI WSAStartup(WORD, void *);
__declspec(dllimport) SOCKET WINAPI socket(int, int, int);
__declspec(dllimport) int WINAPI bind(SOCKET, const void *, int);
__declspec(dllimport) int WINAPI sendto(SOCKET, const char *, int, int, const void *, int);
__declspec(dllimport) int WINAPI recvfrom(SOCKET, char *, int, int, void *, int *);
__declspec(dllimport) BOOL WINAPI PostMessageW(HWND, UINT, unsigned long long, long long);

static SOCKET g_sock = INVALID_SOCKET;
static SOCKADDR_IN g_dest;
static HWND g_tracker = 0;
static char g_payload[16384];

static int debug_enabled(void) {
    static int cached = -1;
    if (cached < 0) {
        char value[4];
        cached = GetEnvironmentVariableA("PIRATE_SAMPLER_XDND_DEBUG", value, sizeof(value)) > 0;
    }
    return cached;
}

static void debug_log(const char *text) {
    if (!debug_enabled()) return;
    HANDLE file = CreateFileA("Z:\\tmp\\pirate-sampler-ableton-drag.log", FILE_APPEND_DATA,
                              FILE_SHARE_READ | FILE_SHARE_WRITE, 0, OPEN_ALWAYS,
                              FILE_ATTRIBUTE_NORMAL, 0);
    if (file != INVALID_HANDLE_VALUE) {
        DWORD written;
        WriteFile(file, text, (DWORD)lstrlenA(text), &written, 0);
        WriteFile(file, "\r\n", 2, &written, 0);
        CloseHandle(file);
    }
}

static int wide_equals_ascii(const unsigned short *wide, const char *ascii) {
    for (;;) {
        unsigned short wc = *wide++;
        char ac = *ascii++;
        if (wc != (unsigned char)ac) return 0;
        if (!wc) return 1;
    }
}

static int open_sender(void) {
    unsigned long long wsa[64];
    if (WSAStartup(0x0202, wsa) != 0) return 0;
    g_sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (g_sock == INVALID_SOCKET) return 0;
    SOCKADDR_IN local;
    char *local_bytes = (char *)&local;
    for (unsigned int i = 0; i < sizeof(local); i++) local_bytes[i] = 0;
    local.family = AF_INET;
    local.port = 0;
    local.addr = 0;
    if (bind(g_sock, &local, (int)sizeof(local)) != 0) {
        debug_log("udp bind failed");
    }
    for (int i = 0; i < 8; i++) g_dest.zero[i] = 0;
    g_dest.family = AF_INET;
    g_dest.port = (unsigned short)(((PS_ABLETON_DRAG_PORT & 0xFF) << 8) |
                                   ((PS_ABLETON_DRAG_PORT >> 8) & 0xFF));
    g_dest.addr = 0x0100007Fu; /* 127.0.0.1 in network byte order */
    return 1;
}

static void send_packet(const char *data, int len) {
    if (g_sock == INVALID_SOCKET) return;
    int sent = sendto(g_sock, data, len, 0, &g_dest, (int)sizeof(g_dest));
    if (debug_enabled()) {
        char line[96];
        wsprintfA(line, "sendto %d bytes -> %d", len, sent);
        debug_log(line);
    }
}

static void send_drag_end(void) {
    send_packet("PSABLETON_END\n", 14);
}

static void send_dragged_files(IDataObject *object) {
    if (!object || !object->vtbl || !object->vtbl->EnumFormatEtc) return;
    IEnumFORMATETC *enumerator = 0;
    if (object->vtbl->EnumFormatEtc(object, DATADIR_GET, &enumerator) != 0 || !enumerator) return;

    FORMATETC formats[16];
    unsigned long count = 0;
    for (int i = 0; i < 16; i++) {
        formats[i].cfFormat = 0;
        formats[i].ptd = 0;
        formats[i].dwAspect = 0;
        formats[i].lindex = 0;
        formats[i].tymed = 0;
    }
    enumerator->vtbl->Next(enumerator, 16, formats, &count);
    enumerator->vtbl->Release(enumerator);
    if (count > 16) count = 16;

    char *(*unix_name)(const unsigned short *) = (char *(*)(const unsigned short *))
        GetProcAddress(GetModuleHandleA("kernel32.dll"), "wine_get_unix_file_name");

    for (unsigned long i = 0; i < count; i++) {
        if (formats[i].cfFormat != CF_HDROP) continue;

        STGMEDIUM storage;
        storage.tymed = 0;
        storage.pad = 0;
        storage.u = 0;
        storage.pUnkForRelease = 0;
        long hr = object->vtbl->GetData(object, &formats[i], &storage);
        if (hr != 0 || storage.tymed != TYMED_HGLOBAL || !storage.u) return;

        UINT files = DragQueryFileW((HDROP)storage.u, 0xFFFFFFFFu, 0, 0);
        if (files == 0 || !unix_name) return;

        int offset = 0;
        const char *header = "PSABLETON_START\n";
        while (header[offset]) { g_payload[offset] = header[offset]; offset++; }

        for (UINT file = 0; file < files; file++) {
            unsigned short win_path[MAX_PATH];
            win_path[0] = 0;
            if (DragQueryFileW((HDROP)storage.u, file, win_path, MAX_PATH) == 0) continue;
            char *unix_path = unix_name(win_path);
            if (!unix_path) continue;
            int length = lstrlenA(unix_path);
            if (offset + length + 1 >= (int)sizeof(g_payload)) {
                HeapFree(GetProcessHeap(), 0, unix_path);
                break;
            }
            for (int c = 0; c < length; c++) g_payload[offset++] = unix_path[c];
            g_payload[offset++] = '\n';
            HeapFree(GetProcessHeap(), 0, unix_path);
        }

        if (offset > 17) {
            if (debug_enabled()) {
                char line[96];
                wsprintfA(line, "drag start: %u file(s), %d bytes", (unsigned)files, offset);
                debug_log(line);
            }
            send_packet(g_payload, offset);
        }
        return;
    }
}

static CALLBACK void win_event_proc(HWINEVENTHOOK hook, DWORD event, HWND hwnd, LONG id_object,
                                    LONG id_child, DWORD thread, DWORD time) {
    (void)hook;
    (void)id_child;
    (void)thread;
    (void)time;
    if (id_object != OBJID_WINDOW) return;

    if (event == EVENT_OBJECT_DESTROY) {
        /* Wine may already have cleared the class name by the time this queued event arrives, so
           match the tracker handle remembered from the create event instead. */
        if (g_tracker && hwnd == g_tracker) {
            g_tracker = 0;
            debug_log("tracker destroyed -> drag end");
            send_drag_end();
        }
        return;
    }
    if (event != EVENT_OBJECT_CREATE) return;

    unsigned short class_name[64];
    class_name[0] = 0;
    GetClassNameW(hwnd, class_name, 64);
    if (!wide_equals_ascii(class_name, "WineDragDropTracker32")) return;

    if (g_tracker && g_tracker != hwnd) send_drag_end();
    g_tracker = hwnd;

    LONG_PTR info = 0;
    for (int i = 0; i < 50; i++) {
        info = GetWindowLongPtrW(hwnd, 0);
        if (info) break;
        Sleep(2);
    }
    if (!info) return;
    IDataObject *object = *(IDataObject **)info;
    send_dragged_files(object);
}

/* Pirate Sampler sends this after it sees the button release (or a cancel). Escape makes Wine's
   DoDragDrop loop call QueryContinueDrag with escPressed and return DRAGDROP_S_CANCEL, so the
   Ableton GUI thread cannot stay in the drag loop when the drop lands on a native X11 window. */
static DWORD WINAPI release_thread(void *arg) {
    (void)arg;
    const char *release_packet = "PSABLETON_RELEASE\n";
    char buffer[128];
    for (;;) {
        SOCKADDR_IN from;
        int from_len = (int)sizeof(from);
        int received = recvfrom(g_sock, buffer, (int)sizeof(buffer), 0, &from, &from_len);
        if (received <= 0) {
            Sleep(20);
            continue;
        }
        int match = 1;
        for (int i = 0; release_packet[i]; i++) {
            if (i >= received || buffer[i] != release_packet[i]) {
                match = 0;
                break;
            }
        }
        if (!match) continue;
        HWND tracker = g_tracker;
        if (debug_enabled()) {
            char line[96];
            wsprintfA(line, "release -> end drag loop tracker=%p", (void *)tracker);
            debug_log(line);
        }
        if (tracker) PostMessageW(tracker, WM_KEYDOWN, VK_ESCAPE, 0);
    }
    return 0;
}

static DWORD WINAPI hook_thread(void *arg) {
    (void)arg;
    char line[128];
    wsprintfA(line, "bridge loaded pid=%lu", GetCurrentProcessId());
    debug_log(line);
    if (open_sender()) {
        HANDLE release = CreateThread(0, 0, release_thread, 0, 0, 0);
        if (release) CloseHandle(release);
    }

    HWINEVENTHOOK hook = SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, 0,
                                         win_event_proc, GetCurrentProcessId(), 0,
                                         WINEVENT_OUTOFCONTEXT);
    wsprintfA(line, "hook=%p socket=%p", (void *)hook, (void *)g_sock);
    debug_log(line);

    char message[64];
    for (;;) {
        BOOL result = GetMessageW(message, 0, 0, 0);
        if (result <= 0) break;
        DispatchMessageW(message);
    }
    return 0;
}

BOOL WINAPI DllMainCRTStartup(HINSTANCE instance, DWORD reason, void *reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(instance);
        HANDLE thread = CreateThread(0, 0, hook_thread, 0, 0, 0);
        if (thread) CloseHandle(thread);
    }
    return 1;
}
