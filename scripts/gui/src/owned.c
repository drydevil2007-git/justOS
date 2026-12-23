/* Windows that belong to another, as Paint.NET's tools and any dialog: a
 * main window (grey, 800x500) with three tools of its own, 40,80 (red),
 * 560,80 (green) and 560,300 (blue) from its corner. After 25 seconds the
 * red one moves to 300,250 and the green one gets higher; after 50 the main window is disabled and a
 * dialog (white) opens, which goes in the middle of it, although the
 * program puts it in the corner of the screen. */
#include <windows.h>
#include <stdio.h>

static HWND top, tool[3], dialog;

static HWND make(const char *title, COLORREF colour, HWND owner, int x, int y, int w, int h)
{
    static int n;
    char name[16];
    WNDCLASSA wc = {0};
    HWND hwnd;

    sprintf(name, "owned%d", n++);
    wc.lpfnWndProc = DefWindowProcA;
    wc.lpszClassName = name;
    wc.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    wc.hbrBackground = CreateSolidBrush(colour);
    RegisterClassA(&wc);
    hwnd = CreateWindowExA(owner ? WS_EX_TOOLWINDOW : 0, name, title, owner ? WS_POPUP | WS_CAPTION | WS_SYSMENU : WS_OVERLAPPEDWINDOW,
                           x, y, w, h, owner, NULL, NULL, NULL);
    ShowWindow(hwnd, owner ? SW_SHOWNOACTIVATE : SW_SHOW);
    UpdateWindow(hwnd);
    return hwnd;
}

static void place(HWND hwnd, int x, int y)
{
    RECT r;

    GetWindowRect(top, &r);
    SetWindowPos(hwnd, NULL, r.left + x, r.top + y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

int main(void)
{
    MSG msg;

    setvbuf(stdout, NULL, _IONBF, 0);
    top = make("Owner", RGB(160, 160, 160), NULL, 100, 100, 800, 500);
    tool[0] = make("Red", RGB(255, 0, 0), top, 140, 180, 200, 120);
    tool[1] = make("Green", RGB(0, 255, 0), top, 660, 180, 200, 120);
    tool[2] = make("Blue", RGB(0, 0, 255), top, 660, 400, 200, 120);
    SetTimer(NULL, 0, 25000, NULL);
    printf("owned: open\n");
    while (GetMessageA(&msg, NULL, 0, 0) > 0)
    {
        if (msg.message == WM_TIMER && !msg.hwnd)
        {
            static int step;

            if (!step++)
            {
                place(tool[0], 300, 250);
                SetWindowPos(tool[1], NULL, 0, 0, 200, 200, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                printf("owned: moved\n");
            }
            else if (!dialog)
            {
                EnableWindow(top, FALSE);
                dialog = make("Dialog", RGB(255, 255, 255), top, 0, 0, 320, 160);
                printf("owned: dialog\n");
            }
        }
        DispatchMessageA(&msg);
    }
    return 0;
}
