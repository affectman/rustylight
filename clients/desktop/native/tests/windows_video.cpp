#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <thread>
#include <vector>

extern "C" int rl_open(void*, unsigned, unsigned, unsigned, int, void**);
extern "C" int rl_decode(void*, const unsigned char*, unsigned, unsigned*);
extern "C" int rl_present(void*, unsigned*);
extern "C" int rl_wait(void*, void*, unsigned);
extern "C" uint64_t rl_replaced(void*);
extern "C" void rl_close(void*);

struct rl_caps {
    uint32_t size;
    uint32_t flags;
    uint16_t max_width[3];
    uint16_t max_height[3];
};
extern "C" int rl_probe(rl_caps*);

using Clock = std::chrono::steady_clock;

static bool read_u32(std::ifstream& in, uint32_t& value) {
    return static_cast<bool>(in.read(reinterpret_cast<char*>(&value), sizeof(value)));
}

static int probe() {
    rl_caps caps{sizeof(rl_caps)};
    const int status = rl_probe(&caps);
    if (status) {
        std::fprintf(stderr, "rl_probe failed with HRESULT 0x%08X\n", static_cast<unsigned>(status));
        return 1;
    }
    static const char* names[] = {"H264", "HEVC", "HEVC_10", "HEVC_444", "HEVC_444_10", "AV1",
        "AV1_10", "AV1_444", "AV1_444_10", "SOFT_H264", "SOFT_HEVC", "SOFT_AV1"};
    std::printf("flags=0x%08X:", caps.flags);
    for (int bit = 0; bit < 12; ++bit)
        if (caps.flags & (1u << bit)) std::printf(" %s", names[bit]);
    if (caps.flags & (1u << 16)) std::printf(" HDR_DISPLAY");
    if (caps.flags & (1u << 17)) std::printf(" TEARING");
    std::printf("\nmax H.264 %ux%u, HEVC %ux%u, AV1 %ux%u\n", caps.max_width[0], caps.max_height[0],
        caps.max_width[1], caps.max_height[1], caps.max_width[2], caps.max_height[2]);
    return 0;
}

// The window lives on this thread and keeps pumping messages; the decoder is opened, fed and
// closed on a thread of its own, as the player's video-decode worker does.
int wmain(int argc, wchar_t** argv) {
    if (argc == 2 && wcscmp(argv[1], L"--probe") == 0) return probe();
    if (argc < 2) return 2;
    std::ifstream in(std::filesystem::path(argv[1]), std::ios::binary);
    uint32_t magic, width, height, fps, count, codec;
    if (!read_u32(in, magic) || magic != 0x56414c52 || !read_u32(in, width)
        || !read_u32(in, height) || !read_u32(in, fps) || !read_u32(in, count)
        || !read_u32(in, codec) || codec > 2 || width == 0 || width > 8192 || height == 0
        || height > 8192 || fps == 0 || fps > 240 || count < 2 || count > 1200)
        return 2;
    std::vector<std::vector<unsigned char>> frames(count);
    for (auto& frame : frames) {
        uint32_t size;
        if (!read_u32(in, size) || !size || size > 8 * 1024 * 1024) return 2;
        frame.resize(size);
        if (!in.read(reinterpret_cast<char*>(frame.data()), size)) return 2;
    }

    HWND window = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, L"STATIC",
        L"Rustylight decoder check", WS_POPUP, 0, 0, width, height,
        nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!window) {
        std::fprintf(stderr, "CreateWindowEx failed, Win32 error %lu\n", GetLastError());
        return 1;
    }
    bool visible=false, decodeOnly=false;
    int flags=0;
    for (int i=2;i<argc;++i) {
        if (wcscmp(argv[i],L"--visible")==0) visible=true;
        else if (wcscmp(argv[i],L"--decode-only")==0) decodeOnly=true;
        else if (wcscmp(argv[i],L"--software")==0) flags|=0x100;
        else if (wcscmp(argv[i],L"--hdr")==0) flags|=0x200;
        else if (wcscmp(argv[i],L"--444")==0) flags|=0x400;
        else if (wcscmp(argv[i],L"--frame-pacing")==0) flags|=0x1000;
        else if (wcscmp(argv[i],L"--vsync")==0) flags|=0x2000;
        else return 2;
    }
    const char* name=codec==2?"AV1":codec==1?"HEVC":"H264";
    if (visible) ShowWindow(window, SW_SHOWNOACTIVATE);
    HANDLE wake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!wake) return 1;

    std::atomic<bool> done{false};
    HRESULT hr = S_OK;
    std::vector<double> decode_ms;
    unsigned presented = 0;
    uint64_t decoded = 0, replaced = 0;
    double elapsed = 0;
    std::thread worker([&] {
        void* decoder = nullptr;
        hr = rl_open(window, width, height, fps, codec|flags, &decoder);
        if (FAILED(hr)) {
            std::fprintf(stderr, "rl_open %s %ux%u@%u failed with HRESULT 0x%08lX\n",
                name, width, height, fps, static_cast<unsigned long>(hr));
            done = true;
            PostMessageW(window, WM_NULL, 0, 0);
            return;
        }
        const auto start = Clock::now();
        for (size_t i = 0; i < frames.size() && SUCCEEDED(hr); ++i) {
            const auto due = start + std::chrono::microseconds(i * 1000000 / fps);
            // Between frames: show what is pending as soon as the swap chain has room.
            for (auto now = Clock::now(); now < due; now = Clock::now()) {
                const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(due - now).count();
                hr = rl_wait(decoder, wake, static_cast<unsigned>(std::max<long long>(left, 0)));
                unsigned shown = 0;
                if (SUCCEEDED(hr)) hr = rl_present(decoder, &shown);
                presented += shown;
                if (FAILED(hr) || !left) break;
            }
            if (FAILED(hr)) break;
            const auto t = Clock::now();
            unsigned outputs = 0;
            const auto& frame = frames[i];
            hr = rl_decode(decoder, frame.data(), static_cast<unsigned>(frame.size()), &outputs);
            if (FAILED(hr)) {
                std::fprintf(stderr, "rl_decode frame %zu failed with HRESULT 0x%08lX\n",
                    i, static_cast<unsigned long>(hr));
                break;
            }
            decoded += outputs;
            unsigned shown = 0;
            hr = rl_present(decoder, &shown);
            presented += shown;
            decode_ms.push_back(std::chrono::duration<double, std::milli>(Clock::now() - t).count());
        }
        elapsed = std::chrono::duration<double>(Clock::now() - start).count();
        replaced = rl_replaced(decoder);
        rl_close(decoder);
        done = true;
        PostMessageW(window, WM_NULL, 0, 0);
    });
    MSG message;
    while (!done) {
        if (GetMessageW(&message, nullptr, 0, 0) <= 0) break;
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    worker.join();
    CloseHandle(wake);
    DestroyWindow(window);
    if (FAILED(hr) || decode_ms.empty()) return 1;
    std::sort(decode_ms.begin(), decode_ms.end());
    const double actual = presented / std::max(elapsed, double(count) / fps);
    std::printf("%s %ux%u@%u, window=%s, input=%u, decoded=%llu, replaced=%llu, successful DXGI presents=%u, "
        "presents/s=%.2f, rl_decode+present p95=%.2f ms\n", name, width,
        height, fps, visible ? "visible" : "hidden", count, static_cast<unsigned long long>(decoded),
        static_cast<unsigned long long>(replaced), presented, actual,
        decode_ms[(decode_ms.size() - 1) * 95 / 100]);
    return (decodeOnly ? decoded >= count * 0.9 : actual >= fps * 0.9) ? 0 : 1;
}
