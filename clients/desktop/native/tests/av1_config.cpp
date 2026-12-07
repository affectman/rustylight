#include "../av1_config.hpp"
#undef NDEBUG
#include <cassert>

int main() {
    // AV1 temporal delimiter, sequence header and frame from a 16×16 AVIF encode.
    const uint8_t frame[] = {0x12, 0, 0x0a, 6, 0x18, 0x0c, 0xff, 0xd8, 0x10, 0x80,
        0x32, 0x11, 0x15, 0x80, 0x05, 0x14, 0x51, 0x44, 0, 0, 0x78, 0x9d,
        0x5f, 0x78, 0xd4, 0xf0, 0xae, 0xbf, 0xc0};
    Av1Unit unit;
    assert(parse_av1_unit(frame, sizeof(frame), unit));
    assert(unit.picture && unit.sequence == frame + 2 && unit.sequence_size == 8);
    const std::vector<uint8_t> expected = {0x81, 0x00, 0x0c, 0, 0x0a, 6,
        0x18, 0x0c, 0xff, 0xd8, 0x10, 0x80};
    assert(av1_config(unit, false, false) == expected);
    assert(av1_config(unit, true, true).empty());
    assert(!parse_av1_unit(frame, sizeof(frame) - 1, unit));

    const uint8_t stream_header[] = {0x0a, 0x0b, 0, 0, 0, 0x24, 0xc4, 0xff, 0x67,
        0x12, 0xbe, 0x40, 0x10};
    assert(parse_av1_unit(stream_header, sizeof(stream_header), unit));
    auto stream_config = av1_config(unit, false, false);
    assert(!unit.picture && stream_config.size() == 4 + sizeof(stream_header));
    assert(stream_config[1] == 4 && stream_config[2] == 0x0c);

    const uint8_t overflow[] = {0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
    assert(!parse_av1_unit(overflow, sizeof(overflow), unit));
    const uint8_t delta[] = {0x32, 1, 0};
    assert(parse_av1_unit(delta, sizeof(delta), unit));
    assert(unit.picture && !unit.sequence);
}
