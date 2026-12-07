#pragma once

#include <cstddef>
#include <cstdint>
#include <vector>

struct Av1Unit {
    const uint8_t *sequence=nullptr;
    size_t sequence_size=0;
    const uint8_t *sequence_payload=nullptr;
    size_t sequence_payload_size=0;
    bool picture=false;
};

inline bool parse_av1_unit(const uint8_t *bytes,size_t size,Av1Unit &unit) {
    unit={};
    size_t at=0;
    while(at<size) {
        size_t start=at;
        uint8_t header=bytes[at++];
        if((header&0x81) || !(header&2)) return false;
        if(header&4) {
            if(at==size || (bytes[at++]&7)) return false;
        }
        uint64_t length=0;
        unsigned shift=0;
        for(;;) {
            if(at==size || shift==56) return false;
            uint8_t byte=bytes[at++];
            length|=uint64_t(byte&0x7f)<<shift;
            if(!(byte&0x80)) break;
            shift+=7;
        }
        if(length>size-at) return false;
        size_t payload_size=static_cast<size_t>(length);
        unsigned type=(header>>3)&15;
        if(type==1) {
            if(payload_size==0 || payload_size>4096) return false;
            unit.sequence=bytes+start;
            unit.sequence_size=at-start+payload_size;
            unit.sequence_payload=bytes+at;
            unit.sequence_payload_size=payload_size;
        }
        unit.picture|=type==3 || type==6;
        at+=payload_size;
    }
    return true;
}

class Av1Bits {
    const uint8_t *const bytes;
    const size_t bit_size;
    size_t at=0;
public:
    bool valid=true;
    Av1Bits(const uint8_t *data,size_t size):bytes(data),bit_size(size*8) {}
    unsigned read(unsigned count) {
        if(!valid || count>32 || count>bit_size-at) { valid=false; return 0; }
        unsigned value=0;
        for(unsigned i=0;i<count;i++,at++) {
            value=(value<<1)|((bytes[at/8]>>(7-at%8))&1);
        }
        return value;
    }
    void skip_uvlc() {
        unsigned zeros=0;
        while(valid && zeros<32 && !read(1)) zeros++;
        if(zeros<32) read(zeros);
    }
};

inline std::vector<uint8_t> av1_config(const Av1Unit &unit,bool ten_bit,bool chroma444) {
    if(!unit.sequence) return {};
    Av1Bits bits(unit.sequence_payload,unit.sequence_payload_size);
    unsigned profile=bits.read(3);
    bits.read(1); // still_picture
    bool reduced=bits.read(1)!=0;
    if(!reduced) {
        if(bits.read(1)) { // timing_info_present_flag
            bits.read(32); // num_units_in_display_tick
            bits.read(32); // time_scale
            if(bits.read(1)) bits.skip_uvlc(); // equal_picture_interval
            if(bits.read(1)) { // decoder_model_info_present_flag
                bits.read(5);
                bits.read(32);
                bits.read(5);
                bits.read(5);
            }
        }
        bits.read(1); // initial_display_delay_present_flag
        bits.read(5); // operating_points_cnt_minus_1
        bits.read(12); // operating_point_idc[0]
    }
    unsigned level=bits.read(5);
    unsigned tier=(!reduced && level>7)?bits.read(1):0;
    if(!bits.valid || profile!=(chroma444?1u:0u)) return {};
    std::vector<uint8_t> config={0x81,uint8_t((profile<<5)|level),
        uint8_t((tier<<7)|(ten_bit?0x40:0)|(chroma444?0:0x0c)),0};
    config.insert(config.end(),unit.sequence,unit.sequence+unit.sequence_size);
    return config;
}
