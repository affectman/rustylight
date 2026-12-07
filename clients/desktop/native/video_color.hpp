#pragma once
// Colour conversion and placement for the macOS Metal renderer. No Apple headers: the arithmetic
// is tested on every platform (tests/video_color.cpp).
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>

namespace rl_video {

enum class Matrix { Bt601, Bt709, Bt2020 };

// Where a chroma sample sits against the two (or four) luma samples it covers, as CoreVideo's
// kCVImageBufferChromaLocation values name it. H.264 and HEVC default to Left
// (chroma_sample_loc_type 0), which is also what the Windows renderer assumes.
enum class Siting { Left, Center, TopLeft, Top, BottomLeft, Bottom };

// What the fragment shader reads: three rows mapping (Y, Cb, Cr, 1) as sampled from the planes
// to non-linear R'G'B', the chroma sampling offset in normalised coordinates, and whether R'G'B'
// is PQ to be turned into linear light. The layout matches `Conversion` in the shader.
struct Conversion {
    float rows[3][4];
    float chromaOffset[2];
    uint32_t pq;
    uint32_t padding;
};
static_assert(sizeof(Conversion) == 64, "the shader's Conversion is 64 bytes");

// `wide`: 10 bits in the high bits of 16-bit planes (CoreVideo's x420 and x444 formats), which
// sample as value * 64 / 65535. Narrow planes are 8 bits and sample as value / 255.
inline void convert(Conversion& out, Matrix matrix, bool fullRange, bool wide) {
    double kr = 0.2126, kb = 0.0722;
    if (matrix == Matrix::Bt601) { kr = 0.299; kb = 0.114; }
    if (matrix == Matrix::Bt2020) { kr = 0.2627; kb = 0.0593; }
    const double kg = 1 - kr - kb;
    // A sample of 1.0 in 8-bit code values. For 10 bits in 16 this is 1023.98 / 4, so the limited
    // range bounds 64-940 land exactly on 16-235.
    const double unit = wide ? 65535.0 / 256.0 : 255.0;
    const double lumaScale = unit / (fullRange ? 255.0 : 219.0);
    const double lumaBias = fullRange ? 0.0 : -16.0 / 219.0;
    const double chromaScale = unit / (fullRange ? 255.0 : 224.0);
    const double chromaBias = -128.0 / (fullRange ? 255.0 : 224.0);
    // R = Y + 2(1-Kr)Cr, B = Y + 2(1-Kb)Cb, and G from Y = Kr R + Kg G + Kb B.
    const double redFromCr = 2 * (1 - kr), blueFromCb = 2 * (1 - kb);
    const double fromCb[3] = {0, -blueFromCb * kb / kg, blueFromCb};
    const double fromCr[3] = {redFromCr, -redFromCr * kr / kg, 0};
    for (int row = 0; row < 3; ++row) {
        out.rows[row][0] = float(lumaScale);
        out.rows[row][1] = float(fromCb[row] * chromaScale);
        out.rows[row][2] = float(fromCr[row] * chromaScale);
        out.rows[row][3] = float(lumaBias + (fromCb[row] + fromCr[row]) * chromaBias);
    }
}

// Sampling both planes at the same normalised coordinate puts each chroma sample midway between
// the luma samples it covers. Moves it to where the stream sited it: half a luma pixel toward the
// left column, or the top or bottom row.
inline void siteChroma(Conversion& out, Siting siting, bool halfWidth, bool halfHeight, unsigned lumaWidth,
                       unsigned lumaHeight) {
    out.chromaOffset[0] = out.chromaOffset[1] = 0;
    const bool left = siting == Siting::Left || siting == Siting::TopLeft || siting == Siting::BottomLeft;
    if (halfWidth && left && lumaWidth) out.chromaOffset[0] = float(0.5 / lumaWidth);
    if (halfHeight && lumaHeight) {
        if (siting == Siting::TopLeft || siting == Siting::Top) out.chromaOffset[1] = float(0.5 / lumaHeight);
        if (siting == Siting::BottomLeft || siting == Siting::Bottom) out.chromaOffset[1] = float(-0.5 / lumaHeight);
    }
}

struct Placement {
    // The drawable's pixels the picture covers; the rest is cleared to black.
    double x = 0, y = 0, width = 0, height = 0;
    // The part of the picture shown, as u0, v0, u1, v1 (top left is 0, 0).
    float source[4] = {0, 0, 1, 1};
};

// The same three modes as the Windows renderer: 0 fits the picture with black bars, 1 stretches
// it over the drawable, 2 fills the drawable and crops what does not fit.
inline Placement place(unsigned drawableWidth, unsigned drawableHeight, unsigned pictureWidth, unsigned pictureHeight,
                       int scaling) {
    Placement out;
    out.width = drawableWidth;
    out.height = drawableHeight;
    if (!drawableWidth || !drawableHeight || !pictureWidth || !pictureHeight) return out;
    const double sx = double(drawableWidth) / pictureWidth, sy = double(drawableHeight) / pictureHeight;
    if (scaling == 0) {
        // The limiting side spans the drawable exactly; the other is rounded to whole pixels.
        if (sx <= sy) out.height = std::min(double(drawableHeight), std::round(pictureHeight * sx));
        else out.width = std::min(double(drawableWidth), std::round(pictureWidth * sy));
        out.x = std::floor((drawableWidth - out.width) / 2);
        out.y = std::floor((drawableHeight - out.height) / 2);
    } else if (scaling == 2) {
        const double scale = std::max(sx, sy);
        const double shownWidth = std::min(1.0, drawableWidth / (pictureWidth * scale));
        const double shownHeight = std::min(1.0, drawableHeight / (pictureHeight * scale));
        out.source[0] = float((1 - shownWidth) / 2);
        out.source[1] = float((1 - shownHeight) / 2);
        out.source[2] = float((1 + shownWidth) / 2);
        out.source[3] = float((1 + shownHeight) / 2);
    }
    return out;
}

// SMPTE ST 2084 to linear light with 1.0 at 100 nits, the scale the EDR layer and its metadata
// use. The shader has the same function; this one is the reference for the tests.
inline double pqToLinear(double encoded) {
    const double m1 = 2610.0 / 16384.0, m2 = 2523.0 / 4096.0 * 128.0;
    const double c1 = 3424.0 / 4096.0, c2 = 2413.0 / 4096.0 * 32.0, c3 = 2392.0 / 4096.0 * 32.0;
    const double p = std::pow(std::clamp(encoded, 0.0, 1.0), 1.0 / m2);
    return std::pow(std::max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1) * 100.0;
}

}  // namespace rl_video
