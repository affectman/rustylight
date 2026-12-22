// The Linux player's video: FFmpeg decodes on the GPU through VA-API or on the CPU, OpenGL ES
// draws. The decoder and its GL context live on one thread (`video-decode` in video/worker.rs);
// the Rust side owns the SDL window, makes the context current and swaps the buffers.
//
// A picture VA-API decoded stays on the GPU: its planes are exported as DMA-BUFs and drawn as
// EGL images. Where the driver or EGL cannot do that, the picture is copied through memory once
// a frame, as every picture of the CPU decoder is.
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/pixdesc.h>
}
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <algorithm>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <new>
#include <string>
#include <unistd.h>
#include <va/va.h>
#include <va/va_drm.h>
#include "video_color.hpp"

namespace {

// Status codes of this file, beside FFmpeg's negative ones.
enum : int { RL_OK = 0, RL_BAD_OPTIONS = 0x4c01, RL_NO_DECODER = 0x4c02, RL_RENDERER = 0x4c03, RL_NO_MEMORY = 0x4c04 };

constexpr AVCodecID codecs[] = {AV_CODEC_ID_H264, AV_CODEC_ID_HEVC, AV_CODEC_ID_AV1};

void logFfmpeg(void*, int level, const char* format, va_list arguments) {
    if (level > AV_LOG_ERROR) return;
    char line[512];
    vsnprintf(line, sizeof line, format, arguments);
    fprintf(stderr, "FFmpeg: %s", line);
}

// The first GPU with a working VA-API driver. A computer can have several: the integrated one and
// a card, or one with no driver installed.
struct Gpu {
    std::string node;
    VADisplay display = nullptr;
};

Gpu findGpu() {
    std::string nodes[16];
    int count = 0;
    if (const char* asked = getenv("RUSTYLIGHT_VAAPI_DEVICE"); asked && *asked) nodes[count++] = asked;
    else for (; count < 16; ++count) nodes[count] = "/dev/dri/renderD" + std::to_string(128 + count);
    for (int index = 0; index < count; ++index) {
        const int fd = open(nodes[index].c_str(), O_RDWR | O_CLOEXEC);
        if (fd < 0) continue;
        if (VADisplay display = vaGetDisplayDRM(fd)) {
            int major = 0, minor = 0;
            vaSetInfoCallback(display, nullptr, nullptr);
            vaSetErrorCallback(display, nullptr, nullptr);
            if (vaInitialize(display, &major, &minor) == VA_STATUS_SUCCESS) return {nodes[index], display};
            vaTerminate(display);
        }
        close(fd);
    }
    return {};
}

// Found once and never closed. The last vaTerminate unloads the driver, and a thread that used it
// then crashes at its end: what the driver left to run there (thread-local destructors) is gone.
const Gpu& gpu() {
    static const Gpu found = findGpu();
    return found;
}

// What the GPU decodes of a codec in 8 bits: false for nothing. A size of 0 is not known.
bool decodes(VADisplay display, int codec, uint16_t& width, uint16_t& height) {
    constexpr VAProfile profiles[] = {VAProfileH264High, VAProfileHEVCMain, VAProfileAV1Profile0};
    VAConfigAttrib limits[] = {{VAConfigAttribRTFormat, 0}, {VAConfigAttribMaxPictureWidth, 0}, {VAConfigAttribMaxPictureHeight, 0}};
    width = height = 0;
    // Fails for a profile the driver does not decode.
    if (vaGetConfigAttributes(display, profiles[codec], VAEntrypointVLD, limits, 3) != VA_STATUS_SUCCESS) return false;
    if (limits[0].value == VA_ATTRIB_NOT_SUPPORTED || !(limits[0].value & VA_RT_FORMAT_YUV420)) return false;
    if (limits[1].value != VA_ATTRIB_NOT_SUPPORTED && limits[2].value != VA_ATTRIB_NOT_SUPPORTED) {
        width = uint16_t(std::min(limits[1].value, 65535u));
        height = uint16_t(std::min(limits[2].value, 65535u));
    }
    return true;
}

GLuint compile(GLenum kind, const char* source) {
    const GLuint shader = glCreateShader(kind);
    glShaderSource(shader, 1, &source, nullptr);
    glCompileShader(shader);
    GLint good = 0;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &good);
    if (good) return shader;
    char log[1024] = "";
    glGetShaderInfoLog(shader, sizeof log, nullptr, log);
    fprintf(stderr, "Video shader not compiled: %s\n", log);
    glDeleteShader(shader);
    return 0;
}

GLuint link(const char* vertex, const char* fragment) {
    const GLuint v = compile(GL_VERTEX_SHADER, vertex), f = compile(GL_FRAGMENT_SHADER, fragment);
    GLuint program = 0;
    if (v && f) {
        program = glCreateProgram();
        glAttachShader(program, v);
        glAttachShader(program, f);
        glLinkProgram(program);
        GLint good = 0;
        glGetProgramiv(program, GL_LINK_STATUS, &good);
        if (!good) {
            glDeleteProgram(program);
            program = 0;
        }
    }
    glDeleteShader(v);
    glDeleteShader(f);
    return program;
}

// A rectangle over the viewport; `source` is the part of the texture it shows, top left first.
constexpr char vertexShader[] = R"(#version 300 es
uniform vec4 source;
out vec2 at;
void main() {
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    at = mix(source.xy, source.zw, corner);
    gl_Position = vec4(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
}
)";

// `Conversion` of video_color.hpp: three rows from (Y, Cb, Cr, 1) to R'G'B'.
constexpr char videoShader[] = R"(#version 300 es
precision highp float;
uniform sampler2D luma, chroma, chromaRed;
uniform bool planar;
uniform vec4 red, green, blue;
uniform vec2 chromaOffset;
in vec2 at;
out vec4 color;
void main() {
    vec2 site = at + chromaOffset;
    vec2 both = planar ? vec2(texture(chroma, site).r, texture(chromaRed, site).r) : texture(chroma, site).rg;
    vec4 value = vec4(texture(luma, at).r, both, 1.0);
    color = vec4(clamp(vec3(dot(red, value), dot(green, value), dot(blue, value)), 0.0, 1.0), 1.0);
}
)";

constexpr char overlayShader[] = R"(#version 300 es
precision mediump float;
uniform sampler2D panel;
in vec2 at;
out vec4 color;
void main() { color = texture(panel, at); }
)";

struct Decoder {
    AVCodecContext* context = nullptr;
    AVBufferRef* device = nullptr;
    AVPacket* packet = nullptr;
    // The newest decoded picture, not drawn yet, and the one on the screen: the GPU may still
    // read that one, and a new panel text or window size draws it again.
    AVFrame* pending = nullptr;
    AVFrame* shown = nullptr;
    AVFrame* exported = nullptr;
    uint64_t replaced = 0;
    int64_t frames = 0;
    int scaling = 0;
    bool fullRange = false;
    // Zero-copy is tried until it fails once.
    bool zeroCopy = true;
    bool told = false;

    EGLDisplay display = EGL_NO_DISPLAY;
    PFNEGLCREATEIMAGEKHRPROC createImage = nullptr;
    PFNEGLDESTROYIMAGEKHRPROC destroyImage = nullptr;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC imageToTexture = nullptr;
    bool modifiers = false;
    EGLImageKHR images[3] = {};

    GLuint video = 0, overlay = 0, vertices = 0;
    GLuint planes[3] = {}, panel = 0;
    // The size and format each plane's texture was made with; 0 for an EGL image.
    int planeWidth[3] = {}, planeHeight[3] = {};
    GLenum planeFormat[3] = {};
    int panelWidth = 0, panelHeight = 0;
    bool planar = false, redraw = false;
    int drawnWidth = 0, drawnHeight = 0;
    rl_video::Conversion conversion{};

    ~Decoder() {
        releaseImages();
        glDeleteTextures(3, planes);
        glDeleteTextures(1, &panel);
        glDeleteVertexArrays(1, &vertices);
        glDeleteProgram(video);
        glDeleteProgram(overlay);
        av_frame_free(&exported);
        av_frame_free(&pending);
        av_frame_free(&shown);
        av_packet_free(&packet);
        avcodec_free_context(&context);
        av_buffer_unref(&device);
    }

    static AVPixelFormat pickFormat(AVCodecContext*, const AVPixelFormat* offered) {
        for (const AVPixelFormat* format = offered; *format != AV_PIX_FMT_NONE; ++format)
            if (*format == AV_PIX_FMT_VAAPI) return *format;
        // The GPU has no decoder for this stream after all: the CPU takes it.
        for (const AVPixelFormat* format = offered; *format != AV_PIX_FMT_NONE; ++format)
            if (!(av_pix_fmt_desc_get(*format)->flags & AV_PIX_FMT_FLAG_HWACCEL)) return *format;
        return AV_PIX_FMT_NONE;
    }

    int openDecoder(int codec, unsigned width, unsigned height, bool software) {
        const AVCodec* decoder = avcodec_find_decoder(codecs[codec]);
        // FFmpeg's own AV1 decoder has no CPU path; libdav1d, when built in, is the default one
        // and has no GPU path.
        if (codec == 2 && !software) {
            if (const AVCodec* native = avcodec_find_decoder_by_name("av1")) decoder = native;
        }
        if (!decoder) return RL_NO_DECODER;
        context = avcodec_alloc_context3(decoder);
        packet = av_packet_alloc();
        if (!context || !packet) return RL_NO_MEMORY;
        context->width = int(width);
        context->height = int(height);
        context->flags |= AV_CODEC_FLAG_LOW_DELAY;
        if (!software) {
            // The caller tries the CPU next, when it may.
            uint16_t widest = 0, tallest = 0;
            if (!gpu().display || !decodes(gpu().display, codec, widest, tallest)) return RL_NO_DECODER;
            const int status = av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_VAAPI, gpu().node.c_str(), nullptr, 0);
            if (status < 0) return status;
            context->hw_device_ctx = av_buffer_ref(device);
            context->get_format = pickFormat;
            // The pictures held here come on top of the ones the stream refers to.
            context->extra_hw_frames = 4;
        }
        // Slices, not frames: decoding several frames at once would hold each of them back.
        context->thread_type = FF_THREAD_SLICE;
        context->thread_count = int(std::clamp(sysconf(_SC_NPROCESSORS_ONLN), 1L, 8L));
        return avcodec_open2(context, decoder, nullptr);
    }

    int openRenderer() {
        video = link(vertexShader, videoShader);
        overlay = link(vertexShader, overlayShader);
        if (!video || !overlay) return RL_RENDERER;
        glGenVertexArrays(1, &vertices);
        glUseProgram(video);
        glUniform1i(glGetUniformLocation(video, "luma"), 0);
        glUniform1i(glGetUniformLocation(video, "chroma"), 1);
        glUniform1i(glGetUniformLocation(video, "chromaRed"), 2);
        display = eglGetCurrentDisplay();
        const char* extensions = display == EGL_NO_DISPLAY ? nullptr : eglQueryString(display, EGL_EXTENSIONS);
        if (extensions && strstr(extensions, "EGL_EXT_image_dma_buf_import")) {
            createImage = reinterpret_cast<PFNEGLCREATEIMAGEKHRPROC>(eglGetProcAddress("eglCreateImageKHR"));
            destroyImage = reinterpret_cast<PFNEGLDESTROYIMAGEKHRPROC>(eglGetProcAddress("eglDestroyImageKHR"));
            imageToTexture = reinterpret_cast<PFNGLEGLIMAGETARGETTEXTURE2DOESPROC>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
            modifiers = strstr(extensions, "EGL_EXT_image_dma_buf_import_modifiers") != nullptr;
        }
        zeroCopy = createImage && destroyImage && imageToTexture;
        return glGetError() == GL_NO_ERROR ? RL_OK : RL_RENDERER;
    }

    int decode(const uint8_t* data, unsigned length, unsigned* outputs) {
        // FFmpeg reads a little past the end of a packet, so it gets a padded copy.
        int status = av_new_packet(packet, int(length));
        if (status < 0) return status;
        memcpy(packet->data, data, length);
        packet->pts = packet->dts = frames++;
        status = avcodec_send_packet(context, packet);
        av_packet_unref(packet);
        if (status < 0) return status;
        for (;;) {
            AVFrame* frame = av_frame_alloc();
            if (!frame) return RL_NO_MEMORY;
            status = avcodec_receive_frame(context, frame);
            if (status < 0) {
                av_frame_free(&frame);
                return status == AVERROR(EAGAIN) || status == AVERROR_EOF ? RL_OK : status;
            }
            ++*outputs;
            if (pending) {
                ++replaced;
                av_frame_free(&pending);
            }
            pending = frame;
        }
    }

    void flush() {
        avcodec_flush_buffers(context);
        av_frame_free(&pending);
    }

    void releaseImages() {
        for (auto& image : images) {
            if (image) destroyImage(display, image);
            image = nullptr;
        }
    }

    // A texture for a plane, new when the plane changed between an EGL image and memory.
    void bindPlane(int index) {
        glActiveTexture(GL_TEXTURE0 + index);
        glBindTexture(GL_TEXTURE_2D, planes[index]);
    }
    void newPlane(int index) {
        if (planes[index]) glDeleteTextures(1, &planes[index]);
        glGenTextures(1, &planes[index]);
        planeWidth[index] = planeHeight[index] = 0;
        planeFormat[index] = 0;
        bindPlane(index);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }

    // One layer of an exported picture, the luma or the chroma, as an EGL image. It has a second
    // plane when the picture is compressed: Intel's drivers keep the compression state there.
    EGLImageKHR imageOf(const AVDRMFrameDescriptor& layout, const AVDRMLayerDescriptor& layer, int width, int height) const {
        struct Names { EGLint fd, offset, pitch, low, high; };
        constexpr Names names[] = {
            {EGL_DMA_BUF_PLANE0_FD_EXT, EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGL_DMA_BUF_PLANE0_PITCH_EXT, EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT},
            {EGL_DMA_BUF_PLANE1_FD_EXT, EGL_DMA_BUF_PLANE1_OFFSET_EXT, EGL_DMA_BUF_PLANE1_PITCH_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT},
            {EGL_DMA_BUF_PLANE2_FD_EXT, EGL_DMA_BUF_PLANE2_OFFSET_EXT, EGL_DMA_BUF_PLANE2_PITCH_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT},
        };
        constexpr uint64_t unknown = (uint64_t(1) << 56) - 1;  // DRM_FORMAT_MOD_INVALID
        if (layer.nb_planes < 1 || layer.nb_planes > int(std::size(names))) return EGL_NO_IMAGE_KHR;
        EGLint attributes[6 + 10 * std::size(names) + 1];
        int count = 0;
        const auto set = [&](EGLint name, EGLint value) {
            attributes[count++] = name;
            attributes[count++] = value;
        };
        set(EGL_WIDTH, width);
        set(EGL_HEIGHT, height);
        set(EGL_LINUX_DRM_FOURCC_EXT, EGLint(layer.format));
        for (int index = 0; index < layer.nb_planes; ++index) {
            const AVDRMPlaneDescriptor& plane = layer.planes[index];
            const AVDRMObjectDescriptor& object = layout.objects[plane.object_index];
            const bool modified = modifiers && object.format_modifier != unknown;
            // Only the modifier says what the further planes are.
            if (layer.nb_planes > 1 && !modified) return EGL_NO_IMAGE_KHR;
            set(names[index].fd, object.fd);
            set(names[index].offset, EGLint(plane.offset));
            set(names[index].pitch, EGLint(plane.pitch));
            if (modified) {
                set(names[index].low, EGLint(object.format_modifier & 0xffffffff));
                set(names[index].high, EGLint(object.format_modifier >> 32));
            }
        }
        attributes[count] = EGL_NONE;
        return createImage(display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attributes);
    }

    // The planes of a VA-API picture as EGL images. False when this system cannot.
    bool useImages(const AVFrame* picture) {
        AVFrame* drm = av_frame_alloc();
        if (!drm) return false;
        drm->format = AV_PIX_FMT_DRM_PRIME;
        int status = av_hwframe_map(drm, picture, AV_HWFRAME_MAP_READ | AV_HWFRAME_MAP_DIRECT);
        if (status < 0) {
            char text[AV_ERROR_MAX_STRING_SIZE] = "";
            fprintf(stderr, "The GPU's pictures cannot be exported: %s\n", av_make_error_string(text, sizeof text, status));
            av_frame_free(&drm);
            return false;
        }
        const bool good = useLayers(*reinterpret_cast<const AVDRMFrameDescriptor*>(drm->data[0]), picture->width, picture->height);
        // The descriptors of the export belong to `drm`; the images keep the memory alive.
        av_frame_free(&exported);
        exported = drm;
        return good;
    }

    bool useLayers(const AVDRMFrameDescriptor& layout, int width, int height) {
        EGLImageKHR made[2] = {};
        bool good = layout.nb_layers == 2;
        for (int index = 0; good && index < 2; ++index) {
            made[index] = imageOf(layout, layout.layers[index], index ? (width + 1) / 2 : width, index ? (height + 1) / 2 : height);
            good = made[index] != EGL_NO_IMAGE_KHR;
        }
        if (good) {
            releaseImages();
            for (int index = 0; index < 2; ++index) {
                if (!planes[index] || planeFormat[index]) newPlane(index);
                else bindPlane(index);
                imageToTexture(GL_TEXTURE_2D, made[index]);
                images[index] = made[index];
            }
            good = glGetError() == GL_NO_ERROR;
        } else {
            fprintf(stderr, "The GPU's pictures cannot be drawn directly (EGL 0x%x, %d layers)\n", eglGetError(), layout.nb_layers);
            for (EGLImageKHR image : made) if (image) destroyImage(display, image);
        }
        planar = false;
        return good;
    }

    void upload(int index, GLenum internal, GLenum format, int bytes, int width, int height, const uint8_t* data, int stride) {
        if (!planes[index] || planeWidth[index] != width || planeHeight[index] != height || planeFormat[index] != internal) {
            newPlane(index);
            glTexStorage2D(GL_TEXTURE_2D, 1, internal, width, height);
            planeWidth[index] = width;
            planeHeight[index] = height;
            planeFormat[index] = internal;
        } else {
            bindPlane(index);
        }
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        glPixelStorei(GL_UNPACK_ROW_LENGTH, stride / bytes);
        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, width, height, format, GL_UNSIGNED_BYTE, data);
        glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    }

    // The planes of a picture in memory: 8 bits, 4:2:0 or 4:4:4.
    int useMemory(const AVFrame* picture) {
        releaseImages();
        const AVPixFmtDescriptor* layout = av_pix_fmt_desc_get(AVPixelFormat(picture->format));
        if (!layout || layout->comp[0].depth != 8 || (layout->flags & AV_PIX_FMT_FLAG_RGB) || layout->nb_components != 3)
            return AVERROR_PATCHWELCOME;
        const int width = AV_CEIL_RSHIFT(picture->width, layout->log2_chroma_w);
        const int height = AV_CEIL_RSHIFT(picture->height, layout->log2_chroma_h);
        upload(0, GL_R8, GL_RED, 1, picture->width, picture->height, picture->data[0], picture->linesize[0]);
        planar = layout->comp[1].plane != layout->comp[2].plane;
        if (planar) {
            upload(1, GL_R8, GL_RED, 1, width, height, picture->data[1], picture->linesize[1]);
            upload(2, GL_R8, GL_RED, 1, width, height, picture->data[2], picture->linesize[2]);
        } else {
            upload(1, GL_RG8, GL_RG, 2, width, height, picture->data[1], picture->linesize[1]);
        }
        return glGetError() == GL_NO_ERROR ? RL_OK : RL_RENDERER;
    }

    int takePicture(const AVFrame* picture) {
        const char* path = "on the CPU";
        bool halfWidth = true, halfHeight = true;
        int status = RL_OK;
        if (picture->format == AV_PIX_FMT_VAAPI) {
            path = "on the GPU, drawn without a copy";
            if (zeroCopy && !useImages(picture)) zeroCopy = false;
            if (!zeroCopy) {
                path = "on the GPU, copied through memory";
                AVFrame* copy = av_frame_alloc();
                if (!copy) return RL_NO_MEMORY;
                status = av_hwframe_transfer_data(copy, picture, 0);
                if (status == 0) status = useMemory(copy);
                av_frame_free(&copy);
            }
        } else {
            status = useMemory(picture);
            const AVPixFmtDescriptor* layout = av_pix_fmt_desc_get(AVPixelFormat(picture->format));
            halfWidth = layout && layout->log2_chroma_w;
            halfHeight = layout && layout->log2_chroma_h;
        }
        if (status != RL_OK) return status;
        if (!told) {
            told = true;
            fprintf(stderr, "Video: %s %dx%d decoded %s (%s)\n", avcodec_get_name(context->codec_id), picture->width,
                    picture->height, path, reinterpret_cast<const char*>(glGetString(GL_RENDERER)));
        }
        auto matrix = rl_video::Matrix::Bt709;
        if (picture->colorspace == AVCOL_SPC_BT470BG || picture->colorspace == AVCOL_SPC_SMPTE170M) matrix = rl_video::Matrix::Bt601;
        if (picture->colorspace == AVCOL_SPC_BT2020_NCL || picture->colorspace == AVCOL_SPC_BT2020_CL) matrix = rl_video::Matrix::Bt2020;
        // What the stream was asked for counts only when its headers do not say.
        const bool full = picture->color_range == AVCOL_RANGE_UNSPECIFIED ? fullRange : picture->color_range == AVCOL_RANGE_JPEG;
        auto siting = rl_video::Siting::Left;
        switch (picture->chroma_location) {
        case AVCHROMA_LOC_CENTER: siting = rl_video::Siting::Center; break;
        case AVCHROMA_LOC_TOPLEFT: siting = rl_video::Siting::TopLeft; break;
        case AVCHROMA_LOC_TOP: siting = rl_video::Siting::Top; break;
        case AVCHROMA_LOC_BOTTOMLEFT: siting = rl_video::Siting::BottomLeft; break;
        case AVCHROMA_LOC_BOTTOM: siting = rl_video::Siting::Bottom; break;
        default: break;
        }
        rl_video::convert(conversion, matrix, full, false);
        rl_video::siteChroma(conversion, siting, halfWidth, halfHeight, unsigned(picture->width), unsigned(picture->height));
        return RL_OK;
    }

    // Draws when there is something new to see: a picture, a panel text or a window size.
    // 1 when the buffers have to be swapped, 0 when not, an error otherwise.
    int draw(int width, int height, unsigned* newPictures) {
        *newPictures = 0;
        if (pending) {
            const int status = takePicture(pending);
            av_frame_free(&shown);
            shown = pending;
            pending = nullptr;
            if (status != RL_OK) return status > 0 ? -status : status;
            *newPictures = 1;
        } else if (!redraw && width == drawnWidth && height == drawnHeight) {
            return 0;
        }
        redraw = false;
        drawnWidth = width;
        drawnHeight = height;
        glBindVertexArray(vertices);
        glDisable(GL_BLEND);
        glViewport(0, 0, width, height);
        glClearColor(0, 0, 0, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        if (shown && width > 0 && height > 0) {
            const auto place = rl_video::place(unsigned(width), unsigned(height), unsigned(shown->width), unsigned(shown->height), scaling);
            glViewport(int(place.x), int(height - place.y - place.height), int(place.width), int(place.height));
            glUseProgram(video);
            for (int index = 0; index < 3; ++index) if (planes[index]) bindPlane(index);
            glUniform1i(glGetUniformLocation(video, "planar"), planar);
            glUniform4fv(glGetUniformLocation(video, "red"), 1, conversion.rows[0]);
            glUniform4fv(glGetUniformLocation(video, "green"), 1, conversion.rows[1]);
            glUniform4fv(glGetUniformLocation(video, "blue"), 1, conversion.rows[2]);
            glUniform2fv(glGetUniformLocation(video, "chromaOffset"), 1, conversion.chromaOffset);
            glUniform4fv(glGetUniformLocation(video, "source"), 1, place.source);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
        if (panelWidth > 0) {
            // The texture has the panel's margin in it, so it starts at the window's corner.
            glEnable(GL_BLEND);
            glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            glViewport(0, height - panelHeight, panelWidth, panelHeight);
            glUseProgram(overlay);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, panel);
            const float whole[4] = {0, 0, 1, 1};
            glUniform4fv(glGetUniformLocation(overlay, "source"), 1, whole);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
        return glGetError() == GL_NO_ERROR ? 1 : -RL_RENDERER;
    }

    int setPanel(const uint8_t* pixels, int width, int height) {
        redraw = true;
        panelWidth = pixels ? width : 0;
        panelHeight = pixels ? height : 0;
        if (!pixels) return RL_OK;
        if (!panel) glGenTextures(1, &panel);
        glActiveTexture(GL_TEXTURE0);
        glBindTexture(GL_TEXTURE_2D, panel);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        return glGetError() == GL_NO_ERROR ? RL_OK : RL_RENDERER;
    }
};

}  // namespace

// `options` as in windows.cpp: the codec, bit 8 the CPU decoder, bit 9 HDR, bit 10 4:4:4,
// bit 11 the full range, bits 14-15 the scaling. HDR and 4:4:4 are not offered on Linux
// (rl_probe), so asking for them is an error here. The GL context is current on this thread.
extern "C" int rl_open(void*, unsigned width, unsigned height, unsigned, int options, void** out) {
    const int codec = options & 0xff;
    if (codec > 2 || (options & 0x600)) return RL_BAD_OPTIONS;
    av_log_set_callback(logFfmpeg);
    auto decoder = new (std::nothrow) Decoder;
    if (!decoder) return RL_NO_MEMORY;
    decoder->fullRange = (options & 0x800) != 0;
    decoder->scaling = (options >> 14) & 3;
    int status = decoder->openRenderer();
    if (status == RL_OK) status = decoder->openDecoder(codec, width, height, (options & 0x100) != 0);
    if (status != RL_OK) {
        delete decoder;
        return status;
    }
    *out = decoder;
    return RL_OK;
}

extern "C" int rl_decode(void* p, const uint8_t* data, unsigned length, unsigned* outputs) {
    *outputs = 0;
    return static_cast<Decoder*>(p)->decode(data, length, outputs);
}

extern "C" int rl_draw(void* p, int width, int height, unsigned* pictures) {
    return static_cast<Decoder*>(p)->draw(width, height, pictures);
}

// The panel over the picture: premultiplied RGBA, or null for none.
extern "C" int rl_set_panel(void* p, const uint8_t* pixels, int width, int height) {
    return static_cast<Decoder*>(p)->setPanel(pixels, width, height);
}

extern "C" uint64_t rl_replaced(void* p) { return static_cast<Decoder*>(p)->replaced; }
extern "C" void rl_flush(void* p) { static_cast<Decoder*>(p)->flush(); }
extern "C" void rl_close(void* p) { delete static_cast<Decoder*>(p); }

// 0: a frame the decoder could not handle; 2: the GPU or the renderer is gone.
extern "C" int rl_fault_class(int status) {
    switch (status) {
    case AVERROR(EIO):
    case AVERROR(ENOMEM):
    case AVERROR(ENODEV):
    case AVERROR_PATCHWELCOME:
    case RL_NO_MEMORY:
    case RL_RENDERER:
    case -RL_NO_MEMORY:
    case -RL_RENDERER:
        return 2;
    default:
        return 0;
    }
}

// The decoder draws the panel itself (rl_set_panel): there is no window above the stream here.
extern "C" int rl_overlay_open(void*, void**) { return RL_RENDERER; }
extern "C" int rl_overlay_text(void*, const char*) { return RL_RENDERER; }
extern "C" int rl_overlay_visible(void*, int) { return RL_RENDERER; }
extern "C" void rl_overlay_close(void*) {}

// The layout and the bits are those of windows.cpp and video/caps.rs.
struct rl_caps {
    uint32_t size;
    uint32_t flags;
    uint16_t max_width[3];
    uint16_t max_height[3];
};
enum : uint32_t {
    RL_CAP_H264 = 1u << 0, RL_CAP_HEVC = 1u << 1, RL_CAP_AV1 = 1u << 5,
    RL_CAP_SOFT_H264 = 1u << 9, RL_CAP_SOFT_HEVC = 1u << 10, RL_CAP_SOFT_AV1 = 1u << 11,
    RL_CAP_PROBED = 1u << 31,
};

extern "C" int rl_probe(rl_caps* caps) {
    if (!caps || caps->size != sizeof(rl_caps)) return RL_BAD_OPTIONS;
    caps->flags = RL_CAP_PROBED;
    std::fill(std::begin(caps->max_width), std::end(caps->max_width), uint16_t(0));
    std::fill(std::begin(caps->max_height), std::end(caps->max_height), uint16_t(0));
    if (avcodec_find_decoder(AV_CODEC_ID_H264)) caps->flags |= RL_CAP_SOFT_H264;
    if (avcodec_find_decoder(AV_CODEC_ID_HEVC)) caps->flags |= RL_CAP_SOFT_HEVC;
    if (avcodec_find_decoder_by_name("libdav1d")) caps->flags |= RL_CAP_SOFT_AV1;
    if (!gpu().display) return RL_OK;
    constexpr uint32_t flags[] = {RL_CAP_H264, RL_CAP_HEVC, RL_CAP_AV1};
    for (int codec = 0; codec < 3; ++codec)
        if (decodes(gpu().display, codec, caps->max_width[codec], caps->max_height[codec])) caps->flags |= flags[codec];
    return RL_OK;
}
