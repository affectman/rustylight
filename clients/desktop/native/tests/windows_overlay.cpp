#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <cstdio>

extern "C" int rl_overlay_open(void*, void**);
extern "C" int rl_overlay_text(void*, const char*);
extern "C" int rl_overlay_visible(void*, int);
extern "C" void rl_overlay_close(void*);

static void pump() {
    MSG message;
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
}

int main() {
    HWND owner = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, L"STATIC",
        L"Rustylight overlay check", WS_POPUP, 80, 80, 960, 540,
        nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!owner) return 1;
    void* overlay = nullptr;
    if (rl_overlay_open(owner, &overlay) || !overlay) return 2;
    if (rl_overlay_text(overlay, "Rustylight metrics\nReceive / submit / display: 60 / 60 / N/A\nAudio buffer: 20 ms")) return 3;
    ShowWindow(owner, SW_SHOWNOACTIVATE);
    if (rl_overlay_visible(overlay, 1)) return 4;
    pump();
    HWND panel = GetWindow(owner, GW_ENABLEDPOPUP);
    if (!panel || panel == owner || !IsWindowVisible(panel)) return 5;
    if (SendMessageW(panel, WM_NCHITTEST, 0, 0) != HTTRANSPARENT) return 6;
    if (GetWindowLongPtrW(panel, GWL_EXSTYLE) & WS_EX_NOACTIVATE) {
        MoveWindow(owner, 120, 120, 420, 300, TRUE);
        pump();
        RECT panelRect{}, ownerRect{};
        GetWindowRect(panel, &panelRect);
        GetWindowRect(owner, &ownerRect);
        if (panelRect.left < ownerRect.left || panelRect.right > ownerRect.right
            || panelRect.top < ownerRect.top || panelRect.bottom > ownerRect.bottom) return 7;
    } else return 8;
    if (rl_overlay_visible(overlay, 0) || IsWindowVisible(panel)) return 9;
    rl_overlay_close(overlay);
    if (IsWindow(panel)) return 10;
    DestroyWindow(owner);
    std::puts("Verified native overlay text, visibility, click-through, resize and cleanup.");
    return 0;
}
