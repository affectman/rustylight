// Decodes a file of generate_video.py and reads the drawn pictures back: every frame has to be
// on the screen right after its access unit, in the right colours, the right way up and in the
// right place. Needs EGL but no display: Mesa draws on the CPU where there is no GPU.
//   video-check generated.rlav [--hardware] [--picture out.ppm]
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <vector>

extern "C" int rl_open(void*, unsigned, unsigned, unsigned, int, void**);
extern "C" int rl_decode(void*, const uint8_t*, unsigned, unsigned*);
extern "C" int rl_draw(void*, int, int, unsigned*);
extern "C" int rl_set_panel(void*, const uint8_t*, int, int);
extern "C" uint64_t rl_replaced(void*);
extern "C" void rl_flush(void*);
extern "C" void rl_close(void*);
struct rl_caps {
    uint32_t size, flags;
    uint16_t max_width[3], max_height[3];
};
extern "C" int rl_probe(rl_caps*);

using Bytes = std::vector<uint8_t>;
using Clock = std::chrono::steady_clock;

static bool readWord(std::ifstream& file, uint32_t& value) {
    return static_cast<bool>(file.read(reinterpret_cast<char*>(&value), sizeof(value)));
}

static void fail(const char* what, long a = 0, long b = 0) {
    std::fprintf(stderr, "FAILED: %s (%ld, %ld)\n", what, a, b);
    std::exit(1);
}

struct Screen {
    int width, height;
    Bytes pixels;
    void read() {
        pixels.resize(size_t(width) * height * 4);
        glPixelStorei(GL_PACK_ALIGNMENT, 1);
        glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, pixels.data());
    }
    // From the top left corner, as the window shows it.
    const uint8_t* at(int x, int y) const { return &pixels[(size_t(height - 1 - y) * width + x) * 4]; }
    void save(const char* path) const {
        std::ofstream file(path, std::ios::binary);
        file << "P6\n" << width << " " << height << "\n255\n";
        for (int y = 0; y < height; ++y)
            for (int x = 0; x < width; ++x) file.write(reinterpret_cast<const char*>(at(x, y)), 3);
    }
};

static void near(const uint8_t* pixel, int red, int green, int blue, int tolerance, const char* what, long frame) {
    if (std::abs(pixel[0] - red) <= tolerance && std::abs(pixel[1] - green) <= tolerance && std::abs(pixel[2] - blue) <= tolerance) return;
    std::fprintf(stderr, "%s: frame %ld has %d %d %d, not %d %d %d\n", what, frame, pixel[0], pixel[1], pixel[2], red, green, blue);
    std::exit(1);
}

// The generated picture: green follows the column, a red stripe moves 15 pixels a frame, the
// lower half has blue in it.
static void check(const Screen& screen, unsigned width, unsigned height, unsigned frame, int offset, int tolerance) {
    const unsigned left = frame * 15 % (width - 80);
    for (unsigned row : {height / 4, height * 3 / 4})
        for (unsigned column = 20; column + 20 < width; column += 37) {
            // Not where the colours jump: the stream has half the chroma resolution.
            const auto beside = [&](unsigned edge) { return column + 6 >= edge && column <= edge + 6; };
            if (beside(left) || beside(left + 80) || (column + 6) % 256 < 12) continue;
            near(screen.at(int(column), int(row) + offset), column >= left && column < left + 80 ? 224 : 32, int(column % 256),
                 row > height / 2 ? 96 : 0, tolerance, "picture", frame);
        }
}

int main(int argc, char** argv) {
    const char *path = nullptr, *save = nullptr;
    bool hardware = false;
    for (int index = 1; index < argc; ++index) {
        if (!std::strcmp(argv[index], "--hardware")) hardware = true;
        else if (!std::strcmp(argv[index], "--picture") && index + 1 < argc) save = argv[++index];
        else path = argv[index];
    }
    std::ifstream file(path ? path : "", std::ios::binary);
    uint32_t magic, width, height, fps, count, codec;
    if (!readWord(file, magic) || magic != 0x56414c52 || !readWord(file, width) || !readWord(file, height) ||
        !readWord(file, fps) || !readWord(file, count) || !readWord(file, codec) || codec > 2 || width < 200 ||
        width > 8192 || !height || height > 8192 || count < 2 || count > 1200) {
        std::fprintf(stderr, "usage: video-check generated.rlav [--hardware] [--picture out.ppm]\n");
        return 2;
    }
    std::vector<Bytes> frames(count);
    for (auto& frame : frames) {
        uint32_t size;
        if (!readWord(file, size) || !size || size > 8 * 1024 * 1024) return 2;
        frame.resize(size);
        if (!file.read(reinterpret_cast<char*>(frame.data()), size)) return 2;
    }

    rl_caps caps{sizeof(rl_caps), 0, {}, {}};
    if (rl_probe(&caps)) fail("rl_probe");
    std::printf("probe: flags %08x, hardware up to %ux%u %ux%u %ux%u\n", caps.flags, caps.max_width[0], caps.max_height[0],
                caps.max_width[1], caps.max_height[1], caps.max_width[2], caps.max_height[2]);

    // The AV1 file is small and coded roughly.
    const int tolerance = codec == 2 ? 24 : 14;
    // The bars show in the last frames, where the screen is taller than the picture.
    const int bar = 60;
    EGLDisplay display = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr);
    if (!eglInitialize(display, nullptr, nullptr) || !eglBindAPI(EGL_OPENGL_ES_API)) fail("EGL", eglGetError());
    const EGLint wanted[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_RED_SIZE, 8,
                             EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE};
    EGLConfig config;
    EGLint configs = 0;
    if (!eglChooseConfig(display, wanted, &config, 1, &configs) || !configs) fail("EGL config", eglGetError());
    const EGLint version[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE};
    const EGLint size[] = {EGL_WIDTH, EGLint(width), EGL_HEIGHT, EGLint(height + 2 * bar), EGL_NONE};
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, version);
    EGLSurface surface = eglCreatePbufferSurface(display, config, size);
    if (!eglMakeCurrent(display, surface, surface, context)) fail("EGL context", eglGetError());

    void* decoder = nullptr;
    int status = rl_open(nullptr, width, height, fps, int(codec) | (hardware ? 0 : 0x100), &decoder);
    if (status) fail("rl_open", status);
    Screen screen{int(width), int(height), {}};
    double decoding = 0, drawing = 0;
    for (uint32_t index = 0; index < count; ++index) {
        // A lost stream starts again at a keyframe: every 60 frames, in AV1 only the first.
        if (index == 60 && codec != 2) rl_flush(decoder);
        const auto start = Clock::now();
        unsigned outputs = 0, pictures = 0;
        status = rl_decode(decoder, frames[index].data(), unsigned(frames[index].size()), &outputs);
        const auto decoded = Clock::now();
        if (status || outputs != 1) fail("a frame did not come out with its access unit", status, index);
        if (index + 3 == count) screen.height += 2 * bar;
        status = rl_draw(decoder, screen.width, screen.height, &pictures);
        if (status != 1 || pictures != 1) fail("rl_draw", status, index);
        screen.read();
        const auto drawn = Clock::now();
        decoding += std::chrono::duration<double, std::milli>(decoded - start).count();
        drawing += std::chrono::duration<double, std::milli>(drawn - decoded).count();
        const int offset = (screen.height - int(height)) / 2;
        check(screen, width, height, index, offset, tolerance);
        if (offset) near(screen.at(int(width) / 2, bar / 2), 0, 0, 0, 0, "bar above", index);
        if (offset) near(screen.at(int(width) / 2, screen.height - bar / 2), 0, 0, 0, 0, "bar below", index);
    }
    unsigned pictures = 0;
    if (rl_draw(decoder, screen.width, screen.height, &pictures) != 0) fail("nothing new, yet drawn");
    // The panel comes over the last picture, in the top left corner, and goes again.
    Bytes panel(20 * 10 * 4, 0);
    for (size_t index = 0; index < panel.size(); index += 4) {
        panel[index] = panel[index + 3] = 128;
    }
    if (rl_set_panel(decoder, panel.data(), 20, 10)) fail("rl_set_panel");
    if (rl_draw(decoder, screen.width, screen.height, &pictures) != 1 || pictures) fail("the panel is not drawn");
    screen.read();
    near(screen.at(10, 5), 128, 0, 0, 1, "panel", 0);
    near(screen.at(30, 5), 0, 0, 0, 0, "beside the panel", 0);
    near(screen.at(10, 15), 0, 0, 0, 0, "below the panel", 0);
    check(screen, width, height, count - 1, bar, tolerance);
    if (save) screen.save(save);
    if (rl_set_panel(decoder, nullptr, 0, 0) || rl_draw(decoder, screen.width, screen.height, &pictures) != 1) fail("panel off");
    screen.read();
    near(screen.at(10, 5), 0, 0, 0, 0, "no panel", 0);
    if (rl_replaced(decoder)) fail("pictures were replaced");
    // Two access units before one draw: the older picture is counted, not shown.
    rl_flush(decoder);
    unsigned outputs = 0;
    for (int index = 0; index < 2; ++index)
        if (rl_decode(decoder, frames[index].data(), unsigned(frames[index].size()), &outputs)) fail("decode again");
    if (rl_draw(decoder, screen.width, screen.height, &pictures) != 1 || rl_replaced(decoder) != 1) fail("replaced");
    // Rubbish is an error of one frame, and the next keyframe plays.
    Bytes rubbish(frames[1]);
    std::fill(rubbish.begin() + 6, rubbish.end(), uint8_t(0xff));
    status = rl_decode(decoder, rubbish.data(), unsigned(rubbish.size()), &outputs);
    std::printf("rubbish: status %d\n", status);
    rl_flush(decoder);
    if (rl_decode(decoder, frames[0].data(), unsigned(frames[0].size()), &outputs) || outputs != 1) fail("after rubbish");
    rl_close(decoder);
    if (glGetError() != GL_NO_ERROR) fail("GL error");
    std::printf("%u frames: decoding %.2f ms, drawing and reading back %.2f ms each\n", count, decoding / count, drawing / count);
    return 0;
}
