// Run in an active macOS GUI session. Exercise display-confirmed frames and
// submit codec parameters separately, including a midstream format change.
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <vector>

extern "C" int rl_open(void*, unsigned, unsigned, unsigned, int, void**);
extern "C" int rl_push(void*, const unsigned char*, unsigned, unsigned*);
extern "C" int rl_presented(void*, uint64_t*);
extern "C" int rl_output_shader(void*);
extern "C" void rl_close(void*);
using Bytes = std::vector<uint8_t>;
using Clock = std::chrono::steady_clock;

static bool readWord(std::ifstream& file, uint32_t& value) {
    return static_cast<bool>(file.read(reinterpret_cast<char*>(&value), sizeof(value)));
}

static void pumpUntil(Clock::time_point deadline) {
    while (Clock::now() < deadline) {
        @autoreleasepool {
            const double seconds = std::chrono::duration<double>(deadline-Clock::now()).count();
            NSDate* until = [NSDate dateWithTimeIntervalSinceNow:std::min(seconds, 0.005)];
            NSEvent* event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:until
                inMode:NSDefaultRunLoopMode dequeue:YES];
            if (event) [NSApp sendEvent:event];
            [NSApp updateWindows];
        }
    }
}

static unsigned startCode(const Bytes& frame, size_t i) {
    if (i+3 > frame.size() || frame[i] || frame[i+1]) return 0;
    if (frame[i+2] == 1) return 3;
    return i+4 <= frame.size() && frame[i+2] == 0 && frame[i+3] == 1 ? 4 : 0;
}

static bool pushFrame(void* decoder, const Bytes& frame, unsigned codec) {
    if(codec==2) {
        unsigned submitted=0;
        return rl_push(decoder,frame.data(),static_cast<unsigned>(frame.size()),&submitted)==0;
    }
    const bool hevc=codec==1;
    Bytes picture;
    for (size_t i=0; i<frame.size();) {
        const size_t start = i;
        unsigned prefix = startCode(frame,i);
        if (!prefix || start+prefix >= frame.size()) return false;
        i += prefix;
        const auto type = hevc ? (frame[i] >> 1) & 63 : frame[i] & 31;
        while (i<frame.size() && !startCode(frame,i)) ++i;
        const bool parameter = hevc ? type >= 32 && type <= 34 : type == 7 || type == 8;
        if (parameter) {
            unsigned submitted = 0;
            if (rl_push(decoder,frame.data()+start,static_cast<unsigned>(i-start),&submitted)) return false;
        } else {
            picture.insert(picture.end(),frame.begin()+start,frame.begin()+i);
        }
    }
    unsigned submitted = 0;
    return !picture.empty() && rl_push(decoder,picture.data(),static_cast<unsigned>(picture.size()),&submitted)==0;
}

int main(int argc, char** argv) {
    @autoreleasepool {
        if (argc != 2) { std::fprintf(stderr,"usage: video-check generated.rlav\n"); return 2; }
        std::ifstream file(argv[1],std::ios::binary);
        uint32_t magic,width,height,fps,count,codec;
        if (!readWord(file,magic) || magic!=0x56414c52 || !readWord(file,width)
            || !readWord(file,height) || !readWord(file,fps) || !readWord(file,count)
            || !readWord(file,codec) || codec>2 || !width || width>8192 || !height || height>8192
            || !fps || fps>240 || count<2 || count>1200) return 2;
        std::vector<Bytes> frames(count);
        for (auto& frame:frames) {
            uint32_t size;
            if (!readWord(file,size) || !size || size>8*1024*1024) return 2;
            frame.resize(size);
            if (!file.read(reinterpret_cast<char*>(frame.data()),size)) return 2;
        }
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        [NSApp finishLaunching];
        NSWindow* window=[[NSWindow alloc] initWithContentRect:NSMakeRect(100,100,960,600)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title=@"Rustylight hardware decoder check";
        window.releasedWhenClosed=NO;
        NSView* view=window.contentView;
        view.wantsLayer=YES;
        view.layer=[CAMetalLayer layer];
        ((CAMetalLayer*)view.layer).drawableSize=[view convertRectToBacking:view.bounds].size;
        [window makeKeyAndOrderFront:nil];
        [NSApp activateIgnoringOtherApps:YES];
        pumpUntil(Clock::now()+std::chrono::milliseconds(200));
        void* decoder=nullptr;
        int status=rl_open((__bridge void*)view,width,height,fps,codec,&decoder);
        if (status) { std::fprintf(stderr,"rl_open returned %d\n",status); return 1; }
        // The Metal shader draws unless RUSTYLIGHT_MAC_CORE_IMAGE=1 asks for Core Image; a shader
        // that does not build here falls back silently in the player, so the check says so.
        const char* coreImage=std::getenv("RUSTYLIGHT_MAC_CORE_IMAGE");
        const bool wantShader=!coreImage || std::strcmp(coreImage,"1")!=0;
        const bool shader=rl_output_shader(decoder)!=0;
        std::printf("output=%s\n",shader?"metal-shader":"core-image");
        auto start=Clock::now();
        bool ok=shader==wantShader;
        for (size_t i=0;i<frames.size();++i) {
            pumpUntil(start+std::chrono::microseconds(i*1000000/fps));
            if (!pushFrame(decoder,frames[i],codec)) {
                std::fprintf(stderr,"rl_push failed at frame %zu\n",i); ok=false; break;
            }
        }
        const double sourceSeconds=std::max(std::chrono::duration<double>(Clock::now()-start).count(),double(count)/fps);
        pumpUntil(Clock::now()+std::chrono::milliseconds(200));
        uint64_t shown=0;
        ok=ok && rl_presented(decoder,&shown)==1;
        rl_close(decoder);
        [window close];
        const double actual=shown/sourceSeconds;
        std::printf("input=%u display-confirmed=%llu presented/s=%.2f\n",count,static_cast<unsigned long long>(shown),actual);
        return ok && actual>=(fps==120 ? 118.0 : 0.9*fps) ? 0 : 1;
    }
}
