/* Wait completion packets (NtCreateWaitCompletionPacket and its two), on
 * which WinUI 3's message loops wait: what is posted, when, once for each
 * association, and what cancelling does.
 *
 * x86_64-w64-mingw32-gcc -O2 -o waitpacket.exe waitpacket.c -lntdll */
#include <windows.h>
#include <winternl.h>
#include <stdio.h>

typedef NTSTATUS (NTAPI *create_t)(HANDLE *, ACCESS_MASK, OBJECT_ATTRIBUTES *);
typedef NTSTATUS (NTAPI *assoc_t)(HANDLE, HANDLE, HANDLE, void *, void *, NTSTATUS, ULONG_PTR, BOOLEAN *);
typedef NTSTATUS (NTAPI *cancel_t)(HANDLE, BOOLEAN);

static int checks, bad;
static HANDLE port;

static void ok(int cond, const char *what)
{
    checks++;
    if (!cond) { bad++; printf("wp: BAD %s (error %lu)\n", what, GetLastError()); }
}

/* the next message has this key, or there is none within ms (key 0) */
static int next(ULONG_PTR key, DWORD ms)
{
    OVERLAPPED_ENTRY e;
    ULONG n = 0;

    if (!GetQueuedCompletionStatusEx(port, &e, 1, &n, ms, FALSE) || !n) return key == 0;
    if (e.lpCompletionKey != key) printf("wp: got key %llu\n", (unsigned long long)e.lpCompletionKey);
    return e.lpCompletionKey == key && (ULONG_PTR)e.lpOverlapped == key + 1000 &&
           e.dwNumberOfBytesTransferred == key + 2000;
}

#define ASSOC(packet, target, key) assoc(packet, port, target, (void *)(ULONG_PTR)(key), (void *)(ULONG_PTR)((key) + 1000), 0, (key) + 2000, &was)

/* What ports carry within a process: WinUI programs connect to their own. */
struct pm { USHORT len, total, type, info; HANDLE process, thread; ULONG id; SIZE_T view; char data[64]; };
struct pa { ULONG allocated, valid; BYTE parts[256]; };
struct ctx { void *port, *message; ULONG sequence, id, callback; };
struct han { ULONG flags; HANDLE handle; ULONG type; ACCESS_MASK access; };

static NTSTATUS (WINAPI *p_join)(HANDLE *, UNICODE_STRING *, void *, void *, ULONG, void *, void *, SIZE_T *, void *, void *, LARGE_INTEGER *);
static NTSTATUS (WINAPI *p_accept)(HANDLE *, HANDLE, ULONG, void *, void *, void *, void *, void *, BOOLEAN);
static NTSTATUS (WINAPI *p_sendrecv)(HANDLE, ULONG, void *, void *, void *, SIZE_T *, void *, LARGE_INTEGER *);
static NTSTATUS (WINAPI *p_leave)(HANDLE, ULONG);
static NTSTATUS (WINAPI *p_ask)(HANDLE, ULONG, void *, ULONG, ULONG *);
static void *(WINAPI *p_part)(void *, ULONG);
static WCHAR port_name[] = L"\\RPC Control\\justos-port";
static UNICODE_STRING port_str = {sizeof(port_name) - 2, sizeof(port_name), port_name};

static struct pm *say(struct pm *m, const char *text)
{
    memset(m, 0, sizeof(*m));
    strcpy(m->data, text);
    m->len = strlen(text) + 1;
    m->total = m->len + 40;
    return m;
}

static NTSTATUS hear(HANDLE from, struct pm *m, struct pa *a, DWORD ms)
{
    LARGE_INTEGER t = {.QuadPart = -10000ll * ms};
    SIZE_T size = sizeof(*m);

    memset(m, 0, sizeof(*m));
    if (a) { a->allocated = 0x30000000; a->valid = 0; }
    return p_sendrecv(from, 0, NULL, NULL, m, &size, a, &t);
}

/* a client which waits: to be let in, and for an answer */
static struct { NTSTATUS join, ask, refused; int greeted, answered; } client;
static DWORD WINAPI client_thread(void *arg)
{
    LARGE_INTEGER t = {.QuadPart = -100000000};
    SIZE_T size = sizeof(struct pm);
    struct pm m, r;
    HANDLE h = NULL;

    client.join = p_join(&h, &port_str, NULL, NULL, 0x20000, NULL, say(&m, "let me in"), &size, NULL, NULL, &t);
    client.greeted = !strcmp(m.data, "welcome") && size == 48;
    size = sizeof(r);
    client.ask = p_sendrecv(h, 0x20000, say(&m, "how much?"), NULL, &r, &size, NULL, &t);
    client.answered = !strcmp(r.data, "42") && (r.type & 0xff) == 2 && r.id == m.id;
    CloseHandle(h);
    client.refused = p_join(&h, &port_str, NULL, NULL, 0x20000, NULL, say(&m, "me again"), NULL, NULL, NULL, &t);
    return 0;
}

static void messages(HANDLE server, HANDLE packet, assoc_t assoc)
{
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    HANDLE thread, mine = NULL, theirs = NULL, event;
    ULONG basic[8] = {0}, n;
    struct pm m, r;
    struct pa a = {0};
    struct ctx *c;
    struct han *h;
    BOOLEAN was = 7;
    SIZE_T size;

    p_join = (void *)GetProcAddress(nt, "NtAlpcConnectPort");
    p_accept = (void *)GetProcAddress(nt, "NtAlpcAcceptConnectPort");
    p_sendrecv = (void *)GetProcAddress(nt, "NtAlpcSendWaitReceivePort");
    p_leave = (void *)GetProcAddress(nt, "NtAlpcDisconnectPort");
    p_ask = (void *)GetProcAddress(nt, "NtAlpcQueryInformation");
    p_part = (void *)GetProcAddress(nt, "AlpcGetMessageAttribute");

    /* On one thread, which does not wait, with a packet. */
    ok(ASSOC(packet, server, 21) == 0 && !was, "the port is waited for");
    ok(p_join(&mine, &port_str, NULL, NULL, 0, NULL, say(&m, "hello"), NULL, NULL, NULL, NULL) == 0 && mine, "connect");
    ok(next(21, 2000), "and the wait is over");
    ok(hear(server, &r, &a, 100) == 0 && (r.type & 0xff) == 10 && !strcmp(r.data, "hello"), "asked to be let in");
    ok(r.process == (HANDLE)(ULONG_PTR)GetCurrentProcessId() && r.id && r.id == m.id, "by whom");
    ok(p_sendrecv(mine, 0x10000, say(&m, "early"), NULL, NULL, NULL, NULL, NULL) != 0, "not let in yet");
    say(&m, "yes"); m.id = r.id;
    ok(p_accept(&theirs, server, 0, NULL, NULL, (void *)0x1234, &m, NULL, TRUE) == 0 && theirs, "let in");
    ok(hear(mine, &r, NULL, 100) == 0 && (r.type & 0xff) == 11 && !strcmp(r.data, "yes"), "and told so");
    ok(hear(mine, &r, NULL, 10) == STATUS_TIMEOUT, "nothing else");

    ok(p_sendrecv(mine, 0x10000, say(&m, "one"), NULL, NULL, NULL, NULL, NULL) == 0, "say one");
    ok(p_sendrecv(mine, 0x10000, say(&m, "two, longer"), NULL, NULL, NULL, NULL, NULL) == 0, "say two");
    ok(hear(server, &r, &a, 100) == 0 && (r.type & 0xff) == 3 && !strcmp(r.data, "one"), "hear one");
    c = p_part(&a, 0x20000000);
    ok(a.valid == 0x20000000 && c->port == (void *)0x1234 && c->id == r.id, "from whom");
    size = 41;
    ok(p_sendrecv(server, 0, NULL, NULL, &r, &size, NULL, NULL) == (NTSTATUS)0xC0000023 && size == 52, "no room for two");
    ok(WaitForSingleObject(server, 0) == 0, "it stays");
    ok(hear(server, &r, NULL, 100) == 0 && !strcmp(r.data, "two, longer"), "hear two");
    ok(WaitForSingleObject(server, 0) == WAIT_TIMEOUT, "nothing waits");

    event = CreateEventA(NULL, TRUE, FALSE, NULL);
    a.allocated = a.valid = 0x10000000;
    h = p_part(&a, 0x10000000);
    memset(h, 0, sizeof(*h)); h->flags = 0x10000; h->handle = event;
    ok(p_sendrecv(theirs, 0x10000, say(&m, "take it"), &a, NULL, NULL, NULL, NULL) == 0, "pass a handle");
    ok(hear(mine, &r, &a, 100) == 0 && !strcmp(r.data, "take it") && a.valid == 0x30000000, "with a message");
    h = p_part(&a, 0x10000000);
    ok(h->handle != event && SetEvent(h->handle) && WaitForSingleObject(event, 0) == 0, "of the same event");
    CloseHandle(h->handle); CloseHandle(event);

    /* A question without waiting for the answer. */
    a.allocated = a.valid = 0x20000000;
    c = p_part(&a, 0x20000000);
    memset(c, 0, sizeof(*c)); c->message = (void *)0x5678;
    ok(p_sendrecv(mine, 0, say(&m, "well?"), &a, NULL, NULL, NULL, NULL) == 0, "ask");
    n = m.id;
    ok(hear(server, &r, NULL, 100) == 0 && (r.type & 0xff) == 1 && r.id == n, "asked");
    say(&m, "well."); m.id = r.id;
    ok(p_sendrecv(theirs, 0x10000, &m, NULL, NULL, NULL, NULL, NULL) == 0, "answer");
    ok(hear(mine, &r, &a, 100) == 0 && (r.type & 0xff) == 2 && r.id == n && !strcmp(r.data, "well."), "answered");
    c = p_part(&a, 0x20000000);
    ok((a.valid & 0x20000000) && c->message == (void *)0x5678 && c->id == n, "what it was asked with");
    ok(p_ask(theirs, 0, basic, sizeof(basic), &n) == 0 && *(void **)(basic + 2) == (void *)0x1234, "the port's context");

    ok(p_leave(mine, 0) == 0, "leave");
    CloseHandle(mine);
    ok(hear(server, &r, &a, 100) == 0 && (r.type & 0xff) == 5 && ((struct ctx *)p_part(&a, 0x20000000))->port == (void *)0x1234, "who left");
    ok(p_sendrecv(theirs, 0x10000, say(&m, "?"), NULL, NULL, NULL, NULL, NULL) == (NTSTATUS)0xC0000037, "nobody there");
    CloseHandle(theirs);

    /* Two threads. */
    thread = CreateThread(NULL, 0, client_thread, NULL, 0, NULL);
    ok(hear(server, &r, NULL, 5000) == 0 && !strcmp(r.data, "let me in"), "a thread connects");
    say(&m, "welcome"); m.id = r.id;
    ok(p_accept(&theirs, server, 0, NULL, NULL, NULL, &m, NULL, TRUE) == 0, "is let in");
    ok(hear(server, &r, NULL, 5000) == 0 && !strcmp(r.data, "how much?"), "asks");
    say(&m, "42"); m.id = r.id;
    ok(p_sendrecv(server, 0x10000, &m, NULL, NULL, NULL, NULL, NULL) == 0, "is answered");
    ok(hear(server, &r, NULL, 5000) == 0 && (r.type & 0xff) == 5, "closes its handle");
    ok(hear(server, &r, NULL, 5000) == 0 && !strcmp(r.data, "me again"), "comes back");
    say(&m, ""); m.id = r.id;
    ok(p_accept(&mine, server, 0, NULL, NULL, NULL, &m, NULL, FALSE) == 0, "is refused");
    ok(WaitForSingleObject(thread, 5000) == 0, "and ends");
    ok(client.join == 0 && client.greeted, "it was let in");
    ok(client.ask == 0 && client.answered, "got its answer");
    ok(client.refused == (NTSTATUS)0xC0000041, "and was refused");
    CloseHandle(theirs);
}

/* The port every WinUI program makes, and waits for with a packet. */
static void ports(HANDLE packet, assoc_t assoc, cancel_t cancel)
{
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    NTSTATUS (WINAPI *make)(HANDLE *, OBJECT_ATTRIBUTES *, void *) = (void *)GetProcAddress(nt, "NtAlpcCreatePort");
    NTSTATUS (WINAPI *join)(HANDLE *, UNICODE_STRING *, void *, void *, ULONG, void *, void *, void *, void *, void *, LARGE_INTEGER *) =
        (void *)GetProcAddress(nt, "NtAlpcConnectPort");
    NTSTATUS (WINAPI *receive)(HANDLE, ULONG, void *, void *, void *, SIZE_T *, void *, LARGE_INTEGER *) =
        (void *)GetProcAddress(nt, "NtAlpcSendWaitReceivePort");
    NTSTATUS (WINAPI *begin)(ULONG, void *, SIZE_T, SIZE_T *) = (void *)GetProcAddress(nt, "AlpcInitializeMessageAttribute");
    void *(WINAPI *part)(void *, ULONG) = (void *)GetProcAddress(nt, "AlpcGetMessageAttribute");
    static WCHAR name[] = L"\\RPC Control\\justos-port", none[] = L"\\RPC Control\\justos-none";
    UNICODE_STRING str = {sizeof(name) - 2, sizeof(name), name}, no = {sizeof(none) - 2, sizeof(none), none};
    OBJECT_ATTRIBUTES attr = {.Length = sizeof(attr), .ObjectName = &str, .Attributes = OBJ_CASE_INSENSITIVE};
    LARGE_INTEGER soon = {.QuadPart = -100000};
    HANDLE alpc = NULL, named = NULL, other = NULL;
    BYTE message[256];
    SIZE_T size = sizeof(message);
    BOOLEAN was = 7;

    ok(make(&alpc, NULL, NULL) == 0 && alpc, "a port");
    ok(ASSOC(packet, alpc, 20) == 0 && !was && next(0, 50), "it is waited for");
    ok(cancel(packet, TRUE) == 0, "and no more");
    ok(receive(alpc, 0, NULL, NULL, message, &size, NULL, &soon) == STATUS_TIMEOUT, "no message");
    ok(make(&named, &attr, NULL) == 0 && named, "a port with a name");
    ok(make(&other, &attr, NULL) == (NTSTATUS)0xC0000035 && !other, "the name is taken");
    ok(join(&other, &no, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, &soon) == (NTSTATUS)0xC0000034, "no such port");
    ok(begin(0xe0000000, message, sizeof(message), &size) == 0 && size == 96, "attributes of a message");
    ok(part(message, 0x40000000) == message + 32 && !part(message, 0x10000000), "and where they are");
    CloseHandle(alpc);
    messages(named, packet, assoc);
    CloseHandle(named);
    ok(make(&named, &attr, NULL) == 0 && named, "the name is free again");
    CloseHandle(named);
}

int main(void)
{
    HMODULE nt = GetModuleHandleA("ntdll");
    create_t create = (create_t)(void *)GetProcAddress(nt, "NtCreateWaitCompletionPacket");
    assoc_t assoc = (assoc_t)(void *)GetProcAddress(nt, "NtAssociateWaitCompletionPacket");
    cancel_t cancel = (cancel_t)(void *)GetProcAddress(nt, "NtCancelWaitCompletionPacket");
    HANDLE a, b, automatic, manual, sem, timer;
    LARGE_INTEGER due;
    BOOLEAN was;
    DWORD t, info;
    int i, all;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (!create || !assoc || !cancel) { printf("wp: missing\n"); return 1; }
    port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    automatic = CreateEventA(NULL, FALSE, FALSE, NULL);
    manual = CreateEventA(NULL, TRUE, TRUE, NULL);
    sem = CreateSemaphoreA(NULL, 0, 10, NULL);
    timer = CreateWaitableTimerA(NULL, FALSE, NULL);
    ok(create(&a, MAXIMUM_ALLOWED, NULL) == 0 && a, "create");
    ok(create(&b, MAXIMUM_ALLOWED, NULL) == 0 && b && b != a, "create another");
    ok(GetHandleInformation(a, &info), "a handle");

    was = 7;
    ok(ASSOC(a, automatic, 1) == 0 && was == FALSE, "associate, not signaled");
    ok(next(0, 100), "nothing before the signal");
    ok(ASSOC(a, automatic, 9) == (NTSTATUS)0xC00000EF, "associated already");
    SetEvent(automatic);
    ok(next(1, 2000), "the message of the event");
    ok(WaitForSingleObject(automatic, 0) == WAIT_TIMEOUT, "the signal was taken");
    SetEvent(automatic);
    ok(next(0, 100), "one message for one association");
    ok(ASSOC(a, automatic, 2) == 0 && was == TRUE, "associate, signaled already");
    ok(next(2, 0), "its message is there at once");
    ok(WaitForSingleObject(automatic, 0) == WAIT_TIMEOUT, "and the signal taken");

    ok(ASSOC(a, automatic, 3) == 0, "again");
    ok(ASSOC(b, manual, 4) == 0 && was == TRUE && next(4, 0), "a manual event");
    ok(WaitForSingleObject(manual, 0) == WAIT_OBJECT_0, "which stays set");
    ok(cancel(a, FALSE) == 0, "cancel");
    SetEvent(automatic);
    ok(next(0, 150), "nothing after cancelling");
    ok(WaitForSingleObject(automatic, 0) == WAIT_OBJECT_0, "the signal is still there");
    ok(cancel(a, FALSE) == (NTSTATUS)0xC0000120, "nothing to cancel");

    ok(ASSOC(a, manual, 5) == 0 && ASSOC(b, manual, 6) == 0, "two messages in the port");
    ok(cancel(a, FALSE) == STATUS_PENDING, "posted already");
    ok(cancel(a, TRUE) == 0, "taken back");
    ok(next(6, 0) && next(0, 0), "the other one stays");

    ok(ASSOC(a, sem, 7) == 0 && !was, "a semaphore");
    ReleaseSemaphore(sem, 2, NULL);
    ok(next(7, 2000), "its message");
    ok(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0 && WaitForSingleObject(sem, 0) == WAIT_TIMEOUT, "one taken of two");
    due.QuadPart = -500000;
    SetWaitableTimer(timer, &due, 0, NULL, NULL, FALSE);
    ok(ASSOC(a, timer, 8) == 0 && next(8, 2000), "a timer");

    for (i = all = 0, t = GetTickCount(); i < 500; i++)
    {
        if (ASSOC(a, automatic, 100 + i) || was) break;
        SetEvent(automatic);
        all += next(100 + i, 2000);
    }
    ok(all == 500, "five hundred in a row");
    printf("wp: 500 waits in %lu ms\n", GetTickCount() - t);

    ok(ASSOC(b, automatic, 10) == 0, "a packet to close");
    CloseHandle(b);
    SetEvent(automatic);
    ok(next(0, 150), "closed: no message");
    ok(ASSOC(b, automatic, 11) == (NTSTATUS)0xC0000008, "closed: not a packet");
    ok(cancel(manual, TRUE) == (NTSTATUS)0xC0000008, "an event is not a packet");
    ResetEvent(automatic);
    ok(ASSOC(a, automatic, 12) == 0, "a target to close");
    CloseHandle(automatic);
    ok(next(0, 50) && cancel(a, TRUE) == 0, "it goes on waiting");
    for (i = 0; i < 300; i++) if (create(&b, MAXIMUM_ALLOWED, NULL) || !CloseHandle(b)) break;
    ok(i == 300, "three hundred made and closed");
    ok(ASSOC(a, manual, 13) == 0 && next(13, 0), "the first one still works");
    ports(a, assoc, cancel);
    printf("wp: %d checks, %d bad\n", checks, bad);
    return bad != 0;
}
