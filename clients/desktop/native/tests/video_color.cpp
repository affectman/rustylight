#include "../video_color.hpp"
#undef NDEBUG
#include <cassert>
#include <cmath>

using namespace rl_video;

// What the fragment shader computes from the sampled planes, before PQ.
static void rgb(const Conversion& c, double y, double cb, double cr, double out[3]) {
    for (int row = 0; row < 3; ++row) {
        const double value = c.rows[row][0] * y + c.rows[row][1] * cb + c.rows[row][2] * cr + c.rows[row][3];
        out[row] = std::clamp(value, 0.0, 1.0);
    }
}

static void expect(const Conversion& c, double y, double cb, double cr, double r, double g, double b,
                   double tolerance) {
    double out[3];
    rgb(c, y, cb, cr, out);
    assert(std::fabs(out[0] - r) <= tolerance);
    assert(std::fabs(out[1] - g) <= tolerance);
    assert(std::fabs(out[2] - b) <= tolerance);
}

// An 8-bit plane samples as value / 255, 10 bits in 16 as (value << 6) / 65535.
static double narrow(int value) { return value / 255.0; }
static double wide(int value) { return value * 64 / 65535.0; }

int main() {
    Conversion c{};

    // BT.709 limited range, 8 bits: what the client asks every SDR host for.
    convert(c, Matrix::Bt709, false, false);
    expect(c, narrow(16), narrow(128), narrow(128), 0, 0, 0, 1e-6);
    expect(c, narrow(235), narrow(128), narrow(128), 1, 1, 1, 1e-6);
    // 75 % bars from ITU-R BT.2111: red is Y 51, Cb 109, Cr 212.
    expect(c, narrow(51), narrow(109), narrow(212), 0.75, 0, 0, 0.006);
    expect(c, narrow(133), narrow(63), narrow(52), 0, 0.75, 0, 0.006);
    expect(c, narrow(28), narrow(212), narrow(120), 0, 0, 0.75, 0.006);
    // Mid grey stays grey: the chroma columns cancel at 128.
    expect(c, narrow(126), narrow(128), narrow(128), (126 - 16) / 219.0, (126 - 16) / 219.0, (126 - 16) / 219.0, 1e-6);

    // Full range: 0 and 255 are black and white.
    convert(c, Matrix::Bt709, true, false);
    expect(c, narrow(0), narrow(128), narrow(128), 0, 0, 0, 1e-6);
    expect(c, narrow(255), narrow(128), narrow(128), 1, 1, 1, 1e-6);

    // BT.2020 limited range, 10 bits in 16-bit planes (HDR): 64-940 and 512 are exact.
    convert(c, Matrix::Bt2020, false, true);
    expect(c, wide(64), wide(512), wide(512), 0, 0, 0, 1e-5);
    expect(c, wide(940), wide(512), wide(512), 1, 1, 1, 1e-5);
    // BT.2020 red at full level: Y 0.2627, Cb -0.2627/1.8814, Cr 0.5.
    const double redY = 64 + 876 * 0.2627, redCb = 512 + 896 * (-0.2627 / 1.8814), redCr = 512 + 896 * 0.5;
    expect(c, wide(int(std::lround(redY))), wide(int(std::lround(redCb))), wide(int(std::lround(redCr))), 1, 0, 0, 0.004);

    // BT.601, should a host tag its stream so.
    convert(c, Matrix::Bt601, false, false);
    expect(c, narrow(81), narrow(90), narrow(240), 1, 0, 0, 0.01);

    // Chroma siting: Left moves chroma half a luma pixel, Center leaves it, 4:4:4 never moves.
    siteChroma(c, Siting::Left, true, true, 1920, 1080);
    assert(std::fabs(c.chromaOffset[0] - 0.5 / 1920) < 1e-9 && c.chromaOffset[1] == 0);
    siteChroma(c, Siting::Center, true, true, 1920, 1080);
    assert(c.chromaOffset[0] == 0 && c.chromaOffset[1] == 0);
    siteChroma(c, Siting::TopLeft, true, true, 1920, 1080);
    assert(c.chromaOffset[0] > 0 && std::fabs(c.chromaOffset[1] - 0.5 / 1080) < 1e-9);
    siteChroma(c, Siting::Bottom, true, true, 1920, 1080);
    assert(c.chromaOffset[0] == 0 && c.chromaOffset[1] < 0);
    siteChroma(c, Siting::Left, false, false, 1920, 1080);
    assert(c.chromaOffset[0] == 0 && c.chromaOffset[1] == 0);

    // Fit: 16:9 in a square gets bars above and below; 562.5 rows round to 563.
    Placement p = place(1000, 1000, 1920, 1080, 0);
    assert(p.x == 0 && p.width == 1000 && p.height == 563 && p.y == 218);
    // A taller picture gets bars at the sides.
    p = place(1920, 1080, 1000, 1000, 0);
    assert(p.y == 0 && p.height == 1080 && p.width == 1080 && p.x == 420);
    assert(p.source[0] == 0 && p.source[3] == 1);
    // Fit at the same shape covers everything.
    p = place(3840, 2160, 1920, 1080, 0);
    assert(p.x == 0 && p.y == 0 && p.width == 3840 && p.height == 2160);
    // Stretch covers the drawable with the whole picture.
    p = place(1000, 1000, 1920, 1080, 1);
    assert(p.x == 0 && p.y == 0 && p.width == 1000 && p.height == 1000);
    assert(p.source[0] == 0 && p.source[1] == 0 && p.source[2] == 1 && p.source[3] == 1);
    // Fill covers the drawable and crops the sides of a wider picture.
    p = place(1000, 1000, 1920, 1080, 2);
    assert(p.x == 0 && p.width == 1000 && p.height == 1000);
    assert(std::fabs(p.source[0] - (1 - 1080.0 / 1920) / 2) < 1e-6 && p.source[1] == 0);
    assert(std::fabs(p.source[2] - (1 + 1080.0 / 1920) / 2) < 1e-6 && p.source[3] == 1);
    // An empty drawable (a minimised window) draws nothing odd.
    p = place(0, 0, 1920, 1080, 0);
    assert(p.width == 0 && p.height == 0);

    // PQ: 0 is black, 1 is 10 000 nits, and code 0.5081 is about 100 nits (1.0 on the EDR layer).
    assert(pqToLinear(0) == 0);
    assert(std::fabs(pqToLinear(1) - 100) < 1e-6);
    assert(std::fabs(pqToLinear(0.5081) - 1) < 0.01);
}
