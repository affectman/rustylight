#import <AppKit/AppKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <CoreImage/CoreImage.h>
#import <QuartzCore/CAMetalLayer.h>
#import <QuartzCore/CAMetalDisplayLink.h>
#import <QuartzCore/CAFrameRateRange.h>
#import <QuartzCore/CAEDRMetadata.h>
#import <Metal/Metal.h>
#import <CoreVideo/CVMetalTextureCache.h>
#include <array>
#include <vector>
#include <mutex>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <optional>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <new>
#include <cstring>
#include <utility>
#include "av1_config.hpp"
#include "frame_pacer.hpp"
#include "video_color.hpp"

// One pass from the decoder's planes to the drawable: YCbCr to R'G'B' (rl_video::convert), PQ to
// linear light for HDR, and the picture placed by the viewport and its source rectangle. Core
// Image did the same with a colour-managed graph and an intermediate per frame. SDR R'G'B' goes to
// the sRGB layer as it is, like the Windows renderer (G22, P709): the host encodes its sRGB desktop.
// Compiled at run time: the cross build has no Metal compiler.
static const char *const kVideoShader = R"(
#include <metal_stdlib>
using namespace metal;

struct Varyings {
    float4 position [[position]];
    float2 coordinate;
};

struct Conversion {
    float4 rows[3];
    float2 chromaOffset;
    uint pq;
    uint padding;
};

vertex Varyings rl_vertex(uint id [[vertex_id]], constant float4 &source [[buffer(0)]]) {
    const float2 corner = float2(float(id & 1u), float(id >> 1u));
    Varyings out;
    out.position = float4(corner.x * 2.0f - 1.0f, 1.0f - corner.y * 2.0f, 0.0f, 1.0f);
    out.coordinate = mix(source.xy, source.zw, corner);
    return out;
}

// SMPTE ST 2084 to linear light, 1.0 at 100 nits (rl_video::pqToLinear).
static float3 pq_to_linear(float3 encoded) {
    const float m1 = 2610.0f / 16384.0f, m2 = 2523.0f / 4096.0f * 128.0f;
    const float c1 = 3424.0f / 4096.0f, c2 = 2413.0f / 4096.0f * 32.0f, c3 = 2392.0f / 4096.0f * 32.0f;
    const float3 p = pow(encoded, float3(1.0f / m2));
    return pow(max(p - c1, float3(0.0f)) / (c2 - c3 * p), float3(1.0f / m1)) * 100.0f;
}

fragment float4 rl_fragment(Varyings in [[stage_in]],
                            texture2d<float> luma [[texture(0)]],
                            texture2d<float> chroma [[texture(1)]],
                            constant Conversion &conversion [[buffer(0)]]) {
    constexpr sampler bilinear(filter::linear, address::clamp_to_edge);
    const float4 ycc = float4(luma.sample(bilinear, in.coordinate).r,
                              chroma.sample(bilinear, in.coordinate + conversion.chromaOffset).rg, 1.0f);
    float3 rgb = saturate(float3(dot(conversion.rows[0], ycc), dot(conversion.rows[1], ycc),
                                 dot(conversion.rows[2], ycc)));
    if (conversion.pq != 0u) rgb = pq_to_linear(rgb);
    return float4(rgb, 1.0f);
}
)";

// SDL 2.32 asks `@available(macOS 14.0, *)` at run time (SDL_cocoaevents.m), which the compiler
// turns into a call that compiler-rt provides. Xcode links compiler-rt; the cross build from
// Windows (zig, lld) does not, and the link failed. Weak, so a real compiler-rt wins where it is
// linked. Platform 1 is macOS, the only one this file builds for.
extern "C" __attribute__((weak)) int32_t __isPlatformVersionAtLeast(uint32_t platform,uint32_t major,
    uint32_t minor,uint32_t subminor) {
    (void)platform;
    const NSOperatingSystemVersion version={NSInteger(major),NSInteger(minor),NSInteger(subminor)};
    return [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:version]?1:0;
}

// Built once per process: a decoder reopens on every size or codec change.
static id<MTLLibrary> rl_video_library(id<MTLDevice> gpu,NSError **error) {
    static std::mutex guard;
    static id<MTLLibrary> library=nil;
    static id<MTLDevice> owner=nil;
    std::lock_guard<std::mutex> lock(guard);
    if(library && owner==gpu) return library;
    library=[gpu newLibraryWithSource:@(kVideoShader) options:[MTLCompileOptions new] error:error];
    owner=library?gpu:nil;
    return library;
}

// Biplanar formats the shader reads; anything else goes through Core Image.
static bool rl_shader_format(OSType type,bool &wide,bool &fullRange,bool &halfWidth,bool &halfHeight) {
    switch(type) {
    case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange: wide=false; fullRange=false; halfWidth=halfHeight=true; return true;
    case kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: wide=false; fullRange=true; halfWidth=halfHeight=true; return true;
    case kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange: wide=false; fullRange=false; halfWidth=halfHeight=false; return true;
    case kCVPixelFormatType_444YpCbCr8BiPlanarFullRange: wide=false; fullRange=true; halfWidth=halfHeight=false; return true;
    case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange: wide=true; fullRange=false; halfWidth=halfHeight=true; return true;
    case kCVPixelFormatType_420YpCbCr10BiPlanarFullRange: wide=true; fullRange=true; halfWidth=halfHeight=true; return true;
    case kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange: wide=true; fullRange=false; halfWidth=halfHeight=false; return true;
    case kCVPixelFormatType_444YpCbCr10BiPlanarFullRange: wide=true; fullRange=true; halfWidth=halfHeight=false; return true;
    default: return false;
    }
}

// The decoder copies the stream's colour description onto each picture.
static rl_video::Matrix rl_matrix(CVImageBufferRef image,bool hdr) {
    rl_video::Matrix matrix=hdr?rl_video::Matrix::Bt2020:rl_video::Matrix::Bt709;
    CFTypeRef value=CVBufferCopyAttachment(image,kCVImageBufferYCbCrMatrixKey,nullptr);
    if(!value) return matrix;
    if(CFEqual(value,kCVImageBufferYCbCrMatrix_ITU_R_601_4) || CFEqual(value,kCVImageBufferYCbCrMatrix_SMPTE_240M_1995))
        matrix=rl_video::Matrix::Bt601;
    else if(CFEqual(value,kCVImageBufferYCbCrMatrix_ITU_R_2020)) matrix=rl_video::Matrix::Bt2020;
    else if(CFEqual(value,kCVImageBufferYCbCrMatrix_ITU_R_709_2)) matrix=rl_video::Matrix::Bt709;
    CFRelease(value);
    return matrix;
}

static rl_video::Siting rl_siting(CVImageBufferRef image) {
    rl_video::Siting siting=rl_video::Siting::Left;
    CFTypeRef value=CVBufferCopyAttachment(image,kCVImageBufferChromaLocationTopFieldKey,nullptr);
    if(!value) return siting;
    if(CFEqual(value,kCVImageBufferChromaLocation_Center)) siting=rl_video::Siting::Center;
    else if(CFEqual(value,kCVImageBufferChromaLocation_TopLeft)) siting=rl_video::Siting::TopLeft;
    else if(CFEqual(value,kCVImageBufferChromaLocation_Top)) siting=rl_video::Siting::Top;
    else if(CFEqual(value,kCVImageBufferChromaLocation_BottomLeft)) siting=rl_video::Siting::BottomLeft;
    else if(CFEqual(value,kCVImageBufferChromaLocation_Bottom)) siting=rl_video::Siting::Bottom;
    CFRelease(value);
    return siting;
}

// Metal may deliver completion/presentation callbacks after the decoder closes.
// The blocks retain this object and never dereference the C++ decoder.
@interface RLPresentationStats : NSObject {
@public
    std::atomic<uint64_t> displayed;
    std::atomic<uint64_t> decoded;
    std::atomic<unsigned> submitted;
    std::atomic<bool> failed;
}
@end
@implementation RLPresentationStats
- (instancetype)init {
    if ((self = [super init])) {
        displayed.store(0);
        decoded.store(0);
        submitted.store(0);
        failed.store(false);
    }
    return self;
}
@end

@protocol RLStoppable <NSObject>
- (void)stop;
@end

// A CAMetalDisplayLink on a thread of its own, as Apple's samples run it: the main thread runs
// SDL's event loop and must not decide when a frame reaches the screen. `draw` gets every update
// until `stop`, which returns once the thread has left the run loop.
API_AVAILABLE(macos(14.0))
@interface RLDisplayLink : NSObject <CAMetalDisplayLinkDelegate, RLStoppable>
- (instancetype)initWithLayer:(CAMetalLayer *)layer rate:(CAFrameRateRange)rate
                         draw:(void (^)(CAMetalDisplayLinkUpdate *))draw;
@end

@implementation RLDisplayLink {
    CAMetalDisplayLink *_link;
    void (^_draw)(CAMetalDisplayLinkUpdate *);
    dispatch_semaphore_t _finished;
    std::atomic<bool> _stopping;
}
- (instancetype)initWithLayer:(CAMetalLayer *)layer rate:(CAFrameRateRange)rate
                         draw:(void (^)(CAMetalDisplayLinkUpdate *))draw {
    if ((self = [super init])) {
        _draw = draw;
        _finished = dispatch_semaphore_create(0);
        _stopping.store(false);
        _link = [[CAMetalDisplayLink alloc] initWithMetalLayer:layer];
        _link.delegate = self;
        // Moonlight's choice (vt_metal.mm): the update comes one frame before the display needs it.
        _link.preferredFrameLatency = 1.0f;
        _link.preferredFrameRateRange = rate;
        NSThread *thread = [[NSThread alloc] initWithTarget:self selector:@selector(run) object:nil];
        thread.name = @"dev.rustylight.display-link";
        thread.qualityOfService = NSQualityOfServiceUserInteractive;
        [thread start];
    }
    return self;
}
- (void)run {
    @autoreleasepool {
        NSRunLoop *loop = NSRunLoop.currentRunLoop;
        [_link addToRunLoop:loop forMode:NSDefaultRunLoopMode];
        while (!_stopping.load()) {
            @autoreleasepool {
                [loop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
            }
        }
        [_link invalidate];
    }
    dispatch_semaphore_signal(_finished);
}
- (void)stop {
    if (_stopping.exchange(true)) return;
    dispatch_semaphore_wait(_finished, DISPATCH_TIME_FOREVER);
}
- (void)metalDisplayLink:(CAMetalDisplayLink *)link needsUpdate:(CAMetalDisplayLinkUpdate *)update {
    if (!_stopping.load()) _draw(update);
}
@end

// While the window moves between its Space and the desktop nothing new is presented: macOS
// takes the window through the move with a picture that stands still, as when the stream
// opens straight into full screen before its first frame. Moonlight closes its renderer for
// the same move. Set and cleared by rl_hold_frames.
static std::atomic<bool> rl_frames_held{false};

struct Decoder {
    bool hevc=false;
    bool av1=false;
    unsigned width=0,height=0;
    bool software=false;
    bool hdr=false,chroma444=false,fullRange=false;
    // 0 fits the picture with black bars, 1 stretches it over the window, 2 fills the window and
    // crops what does not fit.
    int scaling=0;
    bool formatDirty=false;
    CAMetalLayer *layer=nil;
    id<MTLCommandQueue> queue=nil;
    // The shader path: a pipeline for the layer's pixel format and the cache that wraps decoded
    // planes as textures without a copy. Without a pipeline every frame goes through Core Image.
    id<MTLRenderPipelineState> pipeline=nil;
    CVMetalTextureCacheRef textures=nullptr;
    // Core Image: the fallback, made on first use.
    CIContext *context=nil;
    RLPresentationStats *stats=[RLPresentationStats new];
    dispatch_queue_t renderQueue=dispatch_queue_create("dev.rustylight.video",DISPATCH_QUEUE_SERIAL);
    CGColorSpaceRef colorSpace=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    std::array<std::vector<uint8_t>,3> params;
    std::vector<uint8_t> av1Config;
    CMVideoFormatDescriptionRef format=nullptr;
    VTDecompressionSessionRef session=nullptr;
    CVImageBufferRef pending=nullptr;
    OSStatus callbackError=noErr;
    bool rendering=false;
    std::mutex lock;
    // On a display link (rl_set_presentation) the decoded frames wait in `pacer` and each refresh
    // takes what to show; otherwise `pending` goes to the screen as soon as a drawable is free.
    unsigned fps=0,displayFps=60;
    std::optional<rl_video::FramePacer<CVImageBufferRef>> pacer;
    std::condition_variable frameReady;
    // Held while the display link draws, so rl_hold_frames can wait for the frame in flight.
    std::mutex presenting;
    id<RLStoppable> link=nil;

    OSType pixelFormat() const {
        if(hdr)
            return chroma444?kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange:kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
        if(chroma444)
            return fullRange?kCVPixelFormatType_444YpCbCr8BiPlanarFullRange:kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange;
        return fullRange?kCVPixelFormatType_420YpCbCr8BiPlanarFullRange:kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    }

    void stop() {
        if(session) {
            VTDecompressionSessionWaitForAsynchronousFrames(session);
            VTDecompressionSessionInvalidate(session);
            CFRelease(session); session=nullptr;
        }
        if(format) { CFRelease(format); format=nullptr; }
        std::lock_guard<std::mutex> guard(lock);
        if(pending) { CVPixelBufferRelease(pending); pending=nullptr; }
        if(pacer) {
            std::vector<CVImageBufferRef> waiting;
            pacer->drain(waiting);
            for(CVImageBufferRef image:waiting) CVPixelBufferRelease(image);
        }
    }
    ~Decoder() {
        // The display link calls into this decoder: it stops first.
        if(link) [link stop];
        stop();
        // VT cannot issue another callback after stop(). Wait for the last
        // scheduled render task before releasing the layer and CIContext.
        if(renderQueue) dispatch_sync(renderQueue, ^{});
        // Textures still held by command buffers in flight keep their own references.
        if(textures) CFRelease(textures);
        if(colorSpace) CGColorSpaceRelease(colorSpace);
    }
    static void decoded(void *ref,void *,OSStatus error,VTDecodeInfoFlags flags,CVImageBufferRef image,CMTime,CMTime) {
        auto *self=static_cast<Decoder*>(ref);
        std::lock_guard<std::mutex> guard(self->lock);
        if(error) { self->callbackError=error; return; }
        if(!image) return;
        if((self->hdr || self->chroma444 || self->fullRange) && CVPixelBufferGetPixelFormatType(image)!=self->pixelFormat()) {
            self->callbackError=kVTVideoDecoderUnsupportedDataFormatErr;
            return;
        }
        if(self->hdr && (flags & kVTDecodeInfo_ImageBufferModifiable)) {
            CVBufferSetAttachment(image,kCVImageBufferColorPrimariesKey,kCVImageBufferColorPrimaries_ITU_R_2020,kCVAttachmentMode_ShouldPropagate);
            CVBufferSetAttachment(image,kCVImageBufferYCbCrMatrixKey,kCVImageBufferYCbCrMatrix_ITU_R_2020,kCVAttachmentMode_ShouldPropagate);
            CVBufferSetAttachment(image,kCVImageBufferTransferFunctionKey,kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,kCVAttachmentMode_ShouldPropagate);
        }
        self->stats->decoded.fetch_add(1,std::memory_order_relaxed);
        if(self->pacer) {
            // The display link takes it on a refresh.
            if(auto out=self->pacer->push(CVPixelBufferRetain(image))) CVPixelBufferRelease(*out);
            self->frameReady.notify_one();
            return;
        }
        if(self->pending) CVPixelBufferRelease(self->pending);
        self->pending=CVPixelBufferRetain(image);
        if(!self->rendering) {
            self->rendering=true;
            dispatch_async(self->renderQueue, ^{ self->renderLoop(); });
        }
    }
    OSStatus makeFormat() {
        NSMutableDictionary *extensions=[NSMutableDictionary dictionary];
        if(hdr) {
            extensions[(__bridge NSString*)kCMFormatDescriptionExtension_ColorPrimaries]=(__bridge NSString*)kCMFormatDescriptionColorPrimaries_ITU_R_2020;
            extensions[(__bridge NSString*)kCMFormatDescriptionExtension_YCbCrMatrix]=(__bridge NSString*)kCMFormatDescriptionYCbCrMatrix_ITU_R_2020;
            extensions[(__bridge NSString*)kCMFormatDescriptionExtension_TransferFunction]=(__bridge NSString*)kCMFormatDescriptionTransferFunction_SMPTE_ST_2084_PQ;
        }
        if(av1) {
            if(av1Config.empty()) return kVTVideoDecoderBadDataErr;
            NSData *record=[NSData dataWithBytes:av1Config.data() length:av1Config.size()];
            extensions[(__bridge NSString*)kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms]=@{@"av1C":record};
            return CMVideoFormatDescriptionCreate(nullptr,kCMVideoCodecType_AV1,width,height,
                (__bridge CFDictionaryRef)extensions,&format);
        }
        const size_t count=hevc?3:2;
        const uint8_t *ptr[3]; size_t len[3];
        for(size_t i=0;i<count;i++) {
            if(params[i].empty()) return kVTVideoDecoderBadDataErr;
            ptr[i]=params[i].data(); len[i]=params[i].size();
        }
        return hevc?
            CMVideoFormatDescriptionCreateFromHEVCParameterSets(nullptr,count,ptr,len,4,
                (__bridge CFDictionaryRef)extensions,&format):
            CMVideoFormatDescriptionCreateFromH264ParameterSets(nullptr,count,ptr,len,4,&format);
    }
    OSStatus configure() {
        stop();
        OSStatus result=makeFormat();
        if(result) return result;
        NSDictionary *decoder=software ?
            @{(__bridge NSString*)kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder:@NO} :
            @{(__bridge NSString*)kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder:@YES};
        NSDictionary *attributes=@{(__bridge NSString*)kCVPixelBufferMetalCompatibilityKey:@YES,
            (__bridge NSString*)kCVPixelBufferPixelFormatTypeKey:@(pixelFormat())};
        VTDecompressionOutputCallbackRecord callback={decoded,this};
        result=VTDecompressionSessionCreate(nullptr,format,(__bridge CFDictionaryRef)decoder,
            (__bridge CFDictionaryRef)attributes,&callback,&session);
        if(!result) VTSessionSetProperty(session,kVTDecompressionPropertyKey_RealTime,kCFBooleanTrue);
        return result;
    }
    // Shows the frame that waited while the window moved. A display link does on its next refresh.
    void resume() {
        std::lock_guard<std::mutex> guard(lock);
        if(pacer) return;
        if(pending && !rendering) {
            rendering=true;
            dispatch_async(renderQueue, ^{ this->renderLoop(); });
        }
    }
    void renderLoop() {
        for(;;) {
            {
                std::lock_guard<std::mutex> guard(lock);
                // A held frame stays pending: resume() or the next frame shows it.
                if(!pending || rl_frames_held.load()) { rendering=false; return; }
            }
            @autoreleasepool {
                // The SDL Metal view updates drawableSize on the main thread.
                // While waiting for the bounded drawable pool, keep replacing
                // the pending image so the next drawable gets the newest frame.
                id<CAMetalDrawable> surface=[layer nextDrawable];
                CVImageBufferRef image=nullptr;
                { std::lock_guard<std::mutex> guard(lock); std::swap(image,pending); }
                if(!image) continue;
                if(!surface) { CVPixelBufferRelease(image); continue; }
                present(surface,image);
                // Lets CoreVideo reuse textures whose command buffers have completed.
                if(textures) CVMetalTextureCacheFlush(textures,0);
            }
        }
    }

    // Frames go to the screen on the display's refresh: the newest one (vsync), or with `smooth`
    // one after the other from a short queue. Before the first frame.
    API_AVAILABLE(macos(14.0)) void startLink(bool smooth) {
        {
            std::lock_guard<std::mutex> guard(lock);
            pacer.emplace(smooth && fps>=displayFps,std::max(displayFps/2,1u));
        }
        // Moonlight asks for the stream's rate; a display slower than the stream keeps its own.
        const float rate=float(std::min(fps?fps:displayFps,displayFps));
        Decoder *decoder=this;
        link=[[RLDisplayLink alloc] initWithLayer:layer rate:CAFrameRateRangeMake(rate,float(displayFps),rate)
            draw:^(CAMetalDisplayLinkUpdate *update) {
                if(@available(macOS 14.0,*)) decoder->refresh(update);
            }];
    }

    // One refresh of the display, on the display link's thread.
    API_AVAILABLE(macos(14.0)) void refresh(CAMetalDisplayLinkUpdate *update) {
        std::lock_guard<std::mutex> drawing(presenting);
        if(rl_frames_held.load()) return;
        std::vector<CVImageBufferRef> dropped;
        CVImageBufferRef image=nullptr;
        {
            std::unique_lock<std::mutex> guard(lock);
            if(!pacer) return;
            auto frame=pacer->refresh(dropped);
            if(!frame) {
                // As in Moonlight: a frame may still come before the display needs the picture.
                const double wait=(update.targetTimestamp-CACurrentMediaTime())/2;
                if(wait>0 && frameReady.wait_for(guard,std::chrono::duration<double>(wait),
                        [this] { return !pacer->empty(); })) {
                    frame=pacer->take();
                }
            }
            if(frame) image=*frame;
        }
        for(CVImageBufferRef old:dropped) CVPixelBufferRelease(old);
        if(!image) return;
        @autoreleasepool {
            present(update.drawable,image);
            if(textures) CVMetalTextureCacheFlush(textures,0);
        }
    }

    void present(id<CAMetalDrawable> surface,CVImageBufferRef image) {
        id<MTLCommandBuffer> cmd=[queue commandBuffer];
        if(!cmd) { CVPixelBufferRelease(image); stats->failed.store(true); return; }
        bool wide=false,full=false,halfWidth=false,halfHeight=false;
        if(pipeline && rl_shader_format(CVPixelBufferGetPixelFormatType(image),wide,full,halfWidth,halfHeight) &&
            CVPixelBufferGetPlaneCount(image)==2) {
            if(drawShader(cmd,surface,image,wide,full,halfWidth,halfHeight)) return;
        }
        drawCoreImage(cmd,surface,image);
    }

    // False leaves the frame to Core Image.
    bool drawShader(id<MTLCommandBuffer> cmd,id<CAMetalDrawable> surface,CVImageBufferRef image,
                    bool wide,bool full,bool halfWidth,bool halfHeight) {
        const MTLPixelFormat formats[2]={wide?MTLPixelFormatR16Unorm:MTLPixelFormatR8Unorm,
                                         wide?MTLPixelFormatRG16Unorm:MTLPixelFormatRG8Unorm};
        CVMetalTextureRef planes[2]={nullptr,nullptr};
        for(size_t plane=0;plane<2;plane++) {
            const CVReturn status=CVMetalTextureCacheCreateTextureFromImage(kCFAllocatorDefault,textures,image,nullptr,
                formats[plane],CVPixelBufferGetWidthOfPlane(image,plane),CVPixelBufferGetHeightOfPlane(image,plane),
                plane,&planes[plane]);
            if(status!=kCVReturnSuccess || !planes[plane]) {
                for(CVMetalTextureRef made:planes) if(made) CFRelease(made);
                return false;
            }
        }
        const unsigned pictureWidth=unsigned(CVPixelBufferGetWidth(image));
        const unsigned pictureHeight=unsigned(CVPixelBufferGetHeight(image));
        rl_video::Conversion conversion{};
        rl_video::convert(conversion,rl_matrix(image,hdr),full,wide);
        rl_video::siteChroma(conversion,rl_siting(image),halfWidth,halfHeight,pictureWidth,pictureHeight);
        conversion.pq=hdr?1:0;
        id<MTLTexture> target=surface.texture;
        const rl_video::Placement placement=rl_video::place(unsigned(target.width),unsigned(target.height),
            pictureWidth,pictureHeight,scaling);

        MTLRenderPassDescriptor *pass=[MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture=target;
        pass.colorAttachments[0].loadAction=MTLLoadActionClear;
        pass.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,1);
        pass.colorAttachments[0].storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder> encoder=[cmd renderCommandEncoderWithDescriptor:pass];
        if(!encoder) {
            for(CVMetalTextureRef made:planes) CFRelease(made);
            return false;
        }
        if(placement.width>0 && placement.height>0) {
            [encoder setRenderPipelineState:pipeline];
            [encoder setViewport:(MTLViewport){placement.x,placement.y,placement.width,placement.height,0,1}];
            [encoder setVertexBytes:placement.source length:sizeof placement.source atIndex:0];
            [encoder setFragmentBytes:&conversion length:sizeof conversion atIndex:0];
            [encoder setFragmentTexture:CVMetalTextureGetTexture(planes[0]) atIndex:0];
            [encoder setFragmentTexture:CVMetalTextureGetTexture(planes[1]) atIndex:1];
            [encoder drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
        }
        [encoder endEncoding];
        CVMetalTextureRef luma=planes[0],chroma=planes[1];
        RLPresentationStats *counters=stats;
        // The planes' textures stay valid only while their CVMetalTextures live.
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> completed) {
            if(completed.status==MTLCommandBufferStatusError) counters->failed.store(true);
            CFRelease(luma); CFRelease(chroma);
            CVPixelBufferRelease(image);
        }];
        finish(cmd,surface);
        return true;
    }

    void drawCoreImage(id<MTLCommandBuffer> cmd,id<CAMetalDrawable> surface,CVImageBufferRef image) {
        if(!context) context=[CIContext contextWithMTLDevice:layer.device options:@{kCIContextCacheIntermediates:@NO}];
        if(!context) { CVPixelBufferRelease(image); stats->failed.store(true); return; }
        CIImage *frame=[CIImage imageWithCVPixelBuffer:image];
        const CGRect dst=CGRectMake(0,0,surface.texture.width,surface.texture.height);
        const CGRect src=frame.extent;
        CGFloat sx=dst.size.width/src.size.width, sy=dst.size.height/src.size.height;
        if(scaling==0) sx=sy=std::min(sx,sy);
        else if(scaling==2) sx=sy=std::max(sx,sy);
        // Centred; with filling, Core Image renders only `dst` and the overhang is cut off.
        CGAffineTransform t=CGAffineTransformMake(sx,0,0,sy,(dst.size.width-src.size.width*sx)/2,(dst.size.height-src.size.height*sy)/2);
        CIImage *bg=[[CIImage imageWithColor:CIColor.blackColor] imageByCroppingToRect:dst];
        CIImage *composite=[[frame imageByApplyingTransform:t] imageByCompositingOverImage:bg];
        [context render:composite toMTLTexture:surface.texture commandBuffer:cmd bounds:dst colorSpace:colorSpace];
        RLPresentationStats *counters=stats;
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> completed) {
            if(completed.status==MTLCommandBufferStatusError) counters->failed.store(true);
            CVPixelBufferRelease(image);
        }];
        finish(cmd,surface);
    }

    void finish(id<MTLCommandBuffer> cmd,id<CAMetalDrawable> surface) {
        RLPresentationStats *counters=stats;
        [surface addPresentedHandler:^(id<MTLDrawable> drawable) {
            if(drawable.presentedTime>0) counters->displayed.fetch_add(1,std::memory_order_relaxed);
        }];
        [cmd presentDrawable:surface]; [cmd commit];
        counters->submitted.fetch_add(1,std::memory_order_relaxed);
    }

    // RUSTYLIGHT_MAC_CORE_IMAGE=1 keeps the old Core Image path, for comparison on the same Mac.
    // A shader that does not build on this system falls back to it as well.
    void makePipeline(id<MTLDevice> gpu) {
        const char *forced=std::getenv("RUSTYLIGHT_MAC_CORE_IMAGE");
        if(forced && std::strcmp(forced,"1")==0) return;
        NSError *error=nil;
        id<MTLLibrary> library=rl_video_library(gpu,&error);
        MTLRenderPipelineDescriptor *description=[MTLRenderPipelineDescriptor new];
        description.vertexFunction=[library newFunctionWithName:@"rl_vertex"];
        description.fragmentFunction=[library newFunctionWithName:@"rl_fragment"];
        description.colorAttachments[0].pixelFormat=layer.pixelFormat;
        if(description.vertexFunction && description.fragmentFunction)
            pipeline=[gpu newRenderPipelineStateWithDescriptor:description error:&error];
        if(pipeline && CVMetalTextureCacheCreate(kCFAllocatorDefault,nullptr,gpu,nullptr,&textures)!=kCVReturnSuccess) {
            pipeline=nil; textures=nullptr;
        }
        if(!pipeline) {
            std::fprintf(stderr,"macOS video: the Metal shader is unavailable, using Core Image: %s\n",
                error?error.localizedDescription.UTF8String:"no texture cache");
        }
    }
    bool prepareNalUnits(const uint8_t *b,size_t n,std::vector<uint8_t> &sampleData) {
        bool picture=false;
        auto start=[&](size_t i)->size_t {
            if(i+3<=n && b[i]==0 && b[i+1]==0) {
                if(b[i+2]==1) return 3;
                if(i+4<=n && b[i+2]==0 && b[i+3]==1) return 4;
            } return 0;
        };
        size_t i=0;
        while(i<n && !start(i)) ++i;
        while(i<n) {
            size_t begin=i+start(i); i=begin;
            while(i<n && !start(i)) ++i;
            size_t end=i; while(end>begin && !b[end-1]) --end;
            if(end==begin) continue;
            int type=hevc?((b[begin]>>1)&63):(b[begin]&31);
            int index=hevc?(type>=32 && type<=34?type-32:-1):(type==7?0:type==8?1:-1);
            if(index>=0) {
                auto &param=params[index];
                if(param.size()!=end-begin || memcmp(param.data(),b+begin,end-begin)) { param.assign(b+begin,b+end); formatDirty=true; }
            } else {
                uint32_t length=static_cast<uint32_t>(end-begin);
                uint8_t prefix[4]={uint8_t(length>>24),uint8_t(length>>16),uint8_t(length>>8),uint8_t(length)};
                sampleData.insert(sampleData.end(),prefix,prefix+4); sampleData.insert(sampleData.end(),b+begin,b+end);
                picture|=hevc?type<=31:(type>=1 && type<=5);
            }
        }
        return picture;
    }
    // After kVTInvalidSessionErr and similar: drop the session; push() builds a new one from the
    // parameter sets of the next keyframe, which the worker waits for.
    void resetSession() {
        stop();
        std::lock_guard<std::mutex> guard(lock);
        callbackError=noErr;
    }
    OSStatus push(const uint8_t *b,size_t n,unsigned* shown) {
        std::vector<uint8_t> sampleData;
        bool picture=false;
        if(av1) {
            Av1Unit unit;
            if(!parse_av1_unit(b,n,unit)) return kVTVideoDecoderBadDataErr;
            if(unit.sequence) {
                auto config=av1_config(unit,hdr,chroma444);
                if(config.empty()) return kVTVideoDecoderUnsupportedDataFormatErr;
                if(config!=av1Config) { av1Config=std::move(config); formatDirty=true; }
            }
            picture=unit.picture;
        } else {
            picture=prepareNalUnits(b,n,sampleData);
        }
        if(shown) *shown=stats->submitted.exchange(0,std::memory_order_relaxed);
        if(stats->failed.load()) return kVTVideoDecoderMalfunctionErr;
        if(!picture) return noErr;
        if(formatDirty || !session) {
            auto status=configure();
            if(status) return status;
            formatDirty=false;
        }
        CMBlockBufferRef block=nullptr; CMSampleBufferRef sample=nullptr;
        size_t size=av1?n:sampleData.size();
        const uint8_t *sampleBytes=av1?b:sampleData.data();
        OSStatus result=CMBlockBufferCreateWithMemoryBlock(nullptr,nullptr,size,kCFAllocatorDefault,nullptr,0,size,0,&block);
        if(!result) result=CMBlockBufferReplaceDataBytes(sampleBytes,block,0,size);
        if(!result) result=CMSampleBufferCreateReady(nullptr,block,format,1,0,nullptr,1,&size,&sample);
        if(!result) result=VTDecompressionSessionDecodeFrame(session,sample,0,nullptr,nullptr);
        if(sample) CFRelease(sample);
        if(block) CFRelease(block);
        { std::lock_guard<std::mutex> guard(lock); if(!result) result=callbackError; callbackError=noErr; }
        return result;
    }
};

// The decoders drawing into the stream window: one, or two for a moment while one is reopened.
static std::mutex rl_decoders_lock;
static std::vector<Decoder*> rl_decoders;
static unsigned rl_hold_generation=0;

// 1 stops presenting and waits for the frame in flight, so nothing touches the layer after the
// call; 0 shows what arrived meanwhile. Main thread only.
extern "C" void rl_hold_frames(int held) {
    if(!NSThread.isMainThread) return;
    rl_frames_held.store(held!=0);
    {
        std::lock_guard<std::mutex> guard(rl_decoders_lock);
        for(Decoder *d : rl_decoders) {
            if(held) {
                dispatch_sync(d->renderQueue, ^{});
                // And a display link's refresh in progress.
                std::lock_guard<std::mutex> drawing(d->presenting);
            } else {
                d->resume();
            }
        }
    }
    if(!held) return;
    // A move macOS gives up announces no end: the picture must not stand still for good.
    const unsigned generation=++rl_hold_generation;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(int64_t)(5*NSEC_PER_SEC)),dispatch_get_main_queue(), ^{
        if(rl_frames_held.load() && rl_hold_generation==generation) {
            fprintf(stderr,"macOS: the window's move did not end in 5 s, frames go on\n");
            rl_hold_frames(0);
        }
    });
}

extern "C" int rl_open(void* handle,unsigned width,unsigned height,unsigned fps,int options,void** out) {
    @autoreleasepool {
        int codec=options&0xff;
        if(codec!=0 && codec!=1 && codec!=2) return kVTCouldNotFindVideoDecoderErr;
        auto *d=new(std::nothrow) Decoder;
        if(!d) return -1;
        d->hevc=codec==1;
        d->av1=codec==2;
        d->width=width; d->height=height;
        d->software=(options&0x100)!=0;
        d->hdr=(options&0x200)!=0;
        d->chroma444=(options&0x400)!=0;
        d->fullRange=(options&0x800)!=0;
        d->scaling=(options>>14)&3;
        if(d->scaling>2) { delete d; return kVTParameterErr; }
        NSView *view=(__bridge NSView*)handle;
        if(d->hdr && ((!d->hevc && !d->av1) || d->fullRange || view.window.screen.maximumPotentialExtendedDynamicRangeColorComponentValue<=1.0)) {
            delete d; return kVTVideoDecoderUnsupportedDataFormatErr;
        }
        d->layer=(CAMetalLayer*)view.layer;
        d->fps=fps;
        const NSInteger refreshRate=view.window.screen.maximumFramesPerSecond;
        if(refreshRate>0) d->displayFps=unsigned(refreshRate);
        id<MTLDevice> gpu=MTLCreateSystemDefaultDevice();
        CMVideoCodecType format=d->av1?kCMVideoCodecType_AV1:d->hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264;
        if(!gpu || ![d->layer isKindOfClass:CAMetalLayer.class] || (d->av1 && d->software) ||
            (!d->software && !VTIsHardwareDecodeSupported(format))) { delete d; return kVTCouldNotFindVideoDecoderErr; }
        if(d->hdr) {
            if(d->colorSpace) CGColorSpaceRelease(d->colorSpace);
            d->colorSpace=CGColorSpaceCreateWithName(kCGColorSpaceExtendedLinearITUR_2020);
        }
        d->layer.device=gpu;
        d->layer.pixelFormat=d->hdr?MTLPixelFormatRGBA16Float:MTLPixelFormatBGRA8Unorm;
        d->layer.colorspace=d->colorSpace;
        d->layer.wantsExtendedDynamicRangeContent=d->hdr;
        // Core Image may write the drawable from a compute kernel: it stays shader-writable for
        // the fallback, which can take over for a single frame in an unexpected format.
        d->layer.framebufferOnly=NO;
        // Three drawables, the CAMetalLayer default. With two, the render loop waited for one
        // while a newer frame replaced the frame that waited, which was never shown: about one
        // frame in seven at 120 fps on the owner's Mac (2560x1600, 120 Hz). With three it hands
        // over 96-100 % of the frames and presents them at once, so no latency is added without
        // vsync. RUSTYLIGHT_MAC_DRAWABLES=2 brings back two, for comparison on the same Mac.
        const char *drawables=std::getenv("RUSTYLIGHT_MAC_DRAWABLES");
        d->layer.maximumDrawableCount=(drawables && std::strcmp(drawables,"2")==0)?2:3;
        d->layer.allowsNextDrawableTimeout=YES;
        d->queue=[gpu newCommandQueue];
        if(!d->queue || !d->renderQueue || !d->stats || !d->colorSpace) { delete d; return -1; }
        d->makePipeline(gpu);
        { std::lock_guard<std::mutex> guard(rl_decoders_lock); rl_decoders.push_back(d); }
        *out=d; return 0;
    }
}
extern "C" int rl_push(void* ptr,const unsigned char* b,unsigned len,unsigned* shown) {
    @autoreleasepool { return static_cast<Decoder*>(ptr)->push(b,len,shown); }
}
// VideoToolbox decodes the next keyframe without a flush; only a stale callback error is cleared.
extern "C" void rl_flush(void* ptr) {
    auto *d=static_cast<Decoder*>(ptr);
    std::lock_guard<std::mutex> guard(d->lock);
    d->callbackError=noErr;
}
extern "C" void rl_reset_session(void* ptr) { @autoreleasepool { static_cast<Decoder*>(ptr)->resetSession(); } }
// 0: one undecodable frame; 1: the decompression session is gone; 2: anything the renderer or
// the system has to recover from by reopening the decoder.
extern "C" int rl_fault_class(int status) {
    switch (status) {
    case kVTVideoDecoderBadDataErr:
    case kVTVideoDecoderUnsupportedDataFormatErr:
    case kVTVideoDecoderReferenceMissingErr:
        return 0;
    case kVTInvalidSessionErr:
    case kVTVideoDecoderMalfunctionErr:
    case kVTVideoDecoderNotAvailableNowErr:
    case kVTVideoDecoderRemovedErr:
    case kVTSessionMalfunctionErr:
        return 1;
    default:
        return 2;
    }
}
extern "C" unsigned rl_submitted(void* ptr) { return static_cast<Decoder*>(ptr)->stats->submitted.load(std::memory_order_relaxed); }
// 1 when frames go through the Metal shader, 0 when through Core Image.
extern "C" int rl_output_shader(void* ptr) { return static_cast<Decoder*>(ptr)->pipeline!=nil; }

extern "C" uint64_t rl_clipboard_sequence() {
    @autoreleasepool { return static_cast<uint64_t>(NSPasteboard.generalPasteboard.changeCount); }
}

// SDL's menu binds Cmd+Q, Cmd+W, Cmd+H and Cmd+M to quit, close, hide and minimise: one stray
// press would end or hide the stream. During a stream these keys go to the host instead, the
// stream shortcuts (Ctrl+Shift+Option+Q) leave it, and the Dock menu can still quit.
// Ctrl+Cmd+F is the stream's own shortcut: left on the menu item, AppKit would toggle the full
// screen before the stream's code sees the key, and the two would answer one press.
static void rl_quiet_menu(NSMenu* menu) {
    for (NSMenuItem* item in menu.itemArray) {
        if (item.hasSubmenu) rl_quiet_menu(item.submenu);
        NSString* key = item.keyEquivalent.lowercaseString;
        if (item.action == @selector(toggleFullScreen:) ||
            ((item.keyEquivalentModifierMask & NSEventModifierFlagCommand) &&
             ([key isEqualToString:@"q"] || [key isEqualToString:@"w"] ||
              [key isEqualToString:@"h"] || [key isEqualToString:@"m"]))) {
            item.keyEquivalent = @"";
        }
    }
}

// What the stream needs of SDL's window listener, the delegate of every window SDL creates. It
// follows the window into and out of a fullscreen Space whoever asked for the move.
@protocol RLSpaceListener <NSObject>
- (BOOL)isInFullscreenSpace;
- (BOOL)isInFullscreenSpaceTransition;
@end

// Every step of a move into or out of full screen, as AppKit announces it. Frames are held
// from the first step to the last, whoever asked for the move (SDL, the green button, Mission
// Control), and each step goes to the viewer's log: it is the only witness of what macOS did
// with the window.
static void rl_watch_space_moves(NSWindow* window) {
    NSDictionary<NSNotificationName, NSNumber*>* steps = @{
        NSWindowWillEnterFullScreenNotification: @YES,
        NSWindowDidEnterFullScreenNotification: @NO,
        NSWindowWillExitFullScreenNotification: @YES,
        NSWindowDidExitFullScreenNotification: @NO,
    };
    for (NSNotificationName name in steps) {
        const int held = steps[name].boolValue;
        [NSNotificationCenter.defaultCenter addObserverForName:name object:window queue:nil
            usingBlock:^(NSNotification* note) {
                fprintf(stderr, "macOS: %s\n", note.name.UTF8String);
                rl_hold_frames(held);
            }];
    }
}

// With `spaces` macOS may give the fullscreen window a Space of its own: SDL asks for it, and
// so can the window's green button and the Window menu. Without, the window has no system full
// screen at all and SDL's borderless one is the only kind.
extern "C" int rl_prepare_window(void* handle, int spaces) {
    @autoreleasepool {
        NSView* view = (__bridge NSView*)handle;
        NSWindow* window = view.window;
        if (!window) return 0;
        if (NSMenu* menu = NSApp.mainMenu) rl_quiet_menu(menu);
        rl_watch_space_moves(window);
        if (spaces) return 1;
        // AppKit's menu can invoke toggleFullScreen: independently of the SDL hint.
        NSWindowCollectionBehavior behavior = window.collectionBehavior;
        behavior &= ~(NSWindowCollectionBehaviorFullScreenPrimary | NSWindowCollectionBehaviorFullScreenAuxiliary);
        window.collectionBehavior = behavior | NSWindowCollectionBehaviorFullScreenNone;
        return 1;
    }
}

// 1 while the window is in a fullscreen Space or on its way there, 0 otherwise. SDL's listener
// is asked first: its answer is the one SDL acts on, also in the middle of the system's
// animation. The style mask is the fallback for a window with another delegate.
extern "C" int rl_in_fullscreen_space(void* handle) {
    @autoreleasepool {
        NSWindow* window = ((__bridge NSView*)handle).window;
        if (!window) return 0;
        id<RLSpaceListener> listener = (id<RLSpaceListener>)window.delegate;
        if ([listener respondsToSelector:@selector(isInFullscreenSpace)]) {
            return [listener isInFullscreenSpace] ? 1 : 0;
        }
        return (window.styleMask & NSWindowStyleMaskFullScreen) != 0;
    }
}

// The window as the log describes it, bit by bit; the names are in `window_state` (video.rs).
extern "C" unsigned rl_window_state(void* handle) {
    @autoreleasepool {
        NSWindow* window = ((__bridge NSView*)handle).window;
        if (!window) return 0;
        unsigned state = 1u << 0;
        id<RLSpaceListener> listener = (id<RLSpaceListener>)window.delegate;
        if ([listener respondsToSelector:@selector(isInFullscreenSpace)]) {
            state |= 1u << 1;
            if ([listener isInFullscreenSpace]) state |= 1u << 2;
        }
        if ([listener respondsToSelector:@selector(isInFullscreenSpaceTransition)] &&
            [listener isInFullscreenSpaceTransition]) state |= 1u << 3;
        if (window.styleMask & NSWindowStyleMaskFullScreen) state |= 1u << 4;
        if (window.isKeyWindow) state |= 1u << 5;
        if (window.isVisible) state |= 1u << 6;
        if (window.isOnActiveSpace) state |= 1u << 7;
        if (window.collectionBehavior & NSWindowCollectionBehaviorFullScreenPrimary) state |= 1u << 8;
        if (window.collectionBehavior & NSWindowCollectionBehaviorFullScreenNone) state |= 1u << 9;
        if (NSApp.isActive) state |= 1u << 10;
        return state;
    }
}

// SDL hides the menu bar over a Space it entered itself, so the top edge of the stream stays
// the host's. After a move the system started, SDL may have missed that moment.
extern "C" void rl_hide_space_menu(void* handle) {
    @autoreleasepool {
        NSWindow* window = ((__bridge NSView*)handle).window;
        if (window.isKeyWindow && (window.styleMask & NSWindowStyleMaskFullScreen)) {
            [NSMenu setMenuBarVisible:NO];
        }
    }
}
extern "C" int rl_render_failed(void* ptr) { return static_cast<Decoder*>(ptr)->stats->failed.load(); }

// The same layout and bits as in windows.cpp: what this Mac decodes and shows, without a window.
struct rl_caps {
    uint32_t size;
    uint32_t flags;
    uint16_t max_width[3];
    uint16_t max_height[3];
};
enum : uint32_t {
    RL_CAP_H264=1u<<0, RL_CAP_HEVC=1u<<1, RL_CAP_HEVC_10=1u<<2, RL_CAP_HEVC_444=1u<<3,
    RL_CAP_HEVC_444_10=1u<<4, RL_CAP_AV1=1u<<5, RL_CAP_AV1_10=1u<<6, RL_CAP_SOFT_H264=1u<<9,
    RL_CAP_SOFT_HEVC=1u<<10, RL_CAP_HDR_DISPLAY=1u<<16, RL_CAP_PROBED=1u<<31,
};
// VideoToolbox names no profiles: a hardware HEVC decoder also takes Main10, and the Apple
// silicon media engine decodes HEVC 4:4:4. AV1 hardware (M3 and later) decodes Main up to 10 bits.
// VideoToolbox has software H.264 and HEVC decoders but none for AV1. Screens are AppKit state:
// off the main thread an HDR display is assumed and rl_open checks the window's screen.
extern "C" int rl_probe(rl_caps* caps) {
    if(!caps || caps->size!=sizeof(rl_caps)) return kVTParameterErr;
    @autoreleasepool {
        caps->flags=RL_CAP_SOFT_H264|RL_CAP_SOFT_HEVC|RL_CAP_PROBED;
        std::fill(std::begin(caps->max_width),std::end(caps->max_width),uint16_t(0));
        std::fill(std::begin(caps->max_height),std::end(caps->max_height),uint16_t(0));
        if(VTIsHardwareDecodeSupported(kCMVideoCodecType_H264)) caps->flags|=RL_CAP_H264;
        if(VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC)) {
            caps->flags|=RL_CAP_HEVC|RL_CAP_HEVC_10;
#if defined(__arm64__)
            caps->flags|=RL_CAP_HEVC_444|RL_CAP_HEVC_444_10;
#endif
        }
        if(VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)) caps->flags|=RL_CAP_AV1|RL_CAP_AV1_10;
        bool hdr=!NSThread.isMainThread;
        if(!hdr) {
            for(NSScreen *screen in NSScreen.screens) {
                if(screen.maximumPotentialExtendedDynamicRangeColorComponentValue>1.0) { hdr=true; break; }
            }
        }
        if(hdr) caps->flags|=RL_CAP_HDR_DISPLAY;
        return 0;
    }
}
// How frames reach the screen: 0 as soon as they are decoded (a full screen that goes straight to
// the display may tear), 1 the newest frame on each refresh (vsync), 2 one frame after the other
// on the refreshes (smooth). Returns what was set up: before macOS 14 there is no
// CAMetalDisplayLink, and 1 and 2 become 3, the layer's own vsync with frames presented as they
// are decoded. Called once, before the first frame.
extern "C" int rl_set_presentation(void* ptr,int mode) {
    auto *d=static_cast<Decoder*>(ptr);
    @autoreleasepool {
        d->layer.displaySyncEnabled=mode!=0;
        if(mode!=1 && mode!=2) return 0;
        if(@available(macOS 14.0,*)) {
            d->startLink(mode==2);
            return mode;
        }
        return 3;
    }
}
extern "C" int rl_set_hdr_metadata(void* ptr, const uint16_t* fields) {
    auto* decoder = static_cast<Decoder*>(ptr);
    @autoreleasepool {
        if (!fields || ![CAEDRMetadata isAvailable]) {
            decoder->layer.EDRMetadata = nil;
            return 0;
        }
        // Core Animation receives ST.2086 MDCV (G, B, R, white, luminance) and CLLI in network order.
        const uint16_t mdcv[] = {fields[2], fields[3], fields[4], fields[5], fields[0], fields[1], fields[6], fields[7]};
        uint8_t display[24], content[4];
        const auto write = [](uint8_t* bytes, uint32_t value, int length) {
            for (int index = 0; index < length; ++index) bytes[index] = uint8_t(value >> (8 * (length - 1 - index)));
        };
        for (int index = 0; index < 8; ++index) write(display + 2 * index, mdcv[index], 2);
        write(display + 16, uint32_t(fields[8]) * 10000, 4);
        write(display + 20, fields[9], 4);
        write(content, fields[10], 2);
        write(content + 2, fields[11], 2);
        NSData* light = (fields[10] || fields[11]) ? [NSData dataWithBytes:content length:sizeof content] : nil;
        // The shader's and Core Image's PQ conversions both put 100 nits at 1.0 in the linear drawable.
        decoder->layer.EDRMetadata = [CAEDRMetadata HDR10MetadataWithDisplayInfo:[NSData dataWithBytes:display length:sizeof display]
            contentInfo:light opticalOutputScale:100.0];
        return 0;
    }
}
extern "C" int rl_presented(void* ptr,uint64_t* value) {
    *value=static_cast<Decoder*>(ptr)->stats->displayed.load(std::memory_order_relaxed);
    return 1;
}
extern "C" void rl_close(void* p) {
    @autoreleasepool {
        auto *d=static_cast<Decoder*>(p);
        {
            std::lock_guard<std::mutex> guard(rl_decoders_lock);
            rl_decoders.erase(std::remove(rl_decoders.begin(),rl_decoders.end(),d),rl_decoders.end());
        }
        delete d;
    }
}

// The metrics view is a separate AppKit layer above the stream's CAMetalLayer.
// AppKit draws only the text panel; the video surface stays entirely on the GPU.
@interface RLStatsView : NSView
@property(nonatomic, copy) NSString *text;
- (void)fitToSuperview;
@end

@implementation RLStatsView
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return NO; }
- (BOOL)acceptsFirstResponder { return NO; }
- (NSView*)hitTest:(NSPoint)point { return nil; }
- (void)fitToSuperview {
    NSView *parent=self.superview;
    if(!parent) return;
    const NSRect bounds=parent.bounds;
    const CGFloat inset=12;
    const CGFloat width=std::max(CGFloat(0),std::min(CGFloat(560),bounds.size.width-2*inset));
    const NSUInteger lines=self.text.length?[[self.text componentsSeparatedByString:@"\n"] count]:1;
    const CGFloat height=std::max(CGFloat(0),std::min(CGFloat(lines*17+20),bounds.size.height-2*inset));
    const CGFloat x=NSMinX(bounds)+inset;
    const CGFloat y=parent.isFlipped?NSMinY(bounds)+inset:NSMaxY(bounds)-inset-height;
    self.frame=NSMakeRect(x,y,width,height);
}
- (void)resizeWithOldSuperviewSize:(NSSize)oldSize { [self fitToSuperview]; }
- (void)drawRect:(NSRect)dirtyRect {
    [[NSColor colorWithCalibratedRed:0.04 green:0.06 blue:0.09 alpha:0.86] setFill];
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:7 yRadius:7] fill];
    NSMutableParagraphStyle *paragraph=[[NSMutableParagraphStyle alloc] init];
    paragraph.lineBreakMode=NSLineBreakByClipping;
    paragraph.minimumLineHeight=17;
    paragraph.maximumLineHeight=17;
    NSDictionary *attributes=@{
        NSFontAttributeName:[NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular],
        NSForegroundColorAttributeName:NSColor.whiteColor,
        NSParagraphStyleAttributeName:paragraph
    };
    [self.text drawInRect:NSInsetRect(self.bounds,10,10) withAttributes:attributes];
}
@end

struct MetricsOverlay {
    RLStatsView *panel=nil;
    ~MetricsOverlay() { [panel removeFromSuperview]; }
};

extern "C" int rl_overlay_open(void* handle,void** out) {
    if(!out) return -1;
    *out=nullptr;
    if(!handle || !NSThread.isMainThread) return -1;
    @autoreleasepool {
        NSView *parent=(__bridge NSView*)handle;
        auto *overlay=new(std::nothrow) MetricsOverlay;
        if(!overlay) return -1;
        overlay->panel=[[RLStatsView alloc] initWithFrame:NSZeroRect];
        if(!overlay->panel) { delete overlay; return -1; }
        overlay->panel.text=@"";
        overlay->panel.hidden=YES;
        overlay->panel.wantsLayer=YES;
        overlay->panel.layer.zPosition=1000;
        // Request the resize callback while keeping placement calculated from
        // current bounds, including SDL fullscreen and Retina resizing.
        overlay->panel.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
        [parent addSubview:overlay->panel positioned:NSWindowAbove relativeTo:nil];
        [overlay->panel fitToSuperview];
        *out=overlay;
        return 0;
    }
}
extern "C" int rl_overlay_text(void* ptr,const char* utf8) {
    if(!ptr || !utf8 || !NSThread.isMainThread) return -1;
    @autoreleasepool {
        const size_t length=strnlen(utf8,8193);
        if(length>8192) return -1;
        NSString *text=[[NSString alloc] initWithBytes:utf8 length:length encoding:NSUTF8StringEncoding];
        if(!text) return -1;
        auto *overlay=static_cast<MetricsOverlay*>(ptr);
        overlay->panel.text=text;
        [overlay->panel fitToSuperview];
        overlay->panel.needsDisplay=YES;
        return 0;
    }
}
extern "C" int rl_overlay_visible(void* ptr,int visible) {
    if(!ptr || !NSThread.isMainThread) return -1;
    @autoreleasepool {
        auto *overlay=static_cast<MetricsOverlay*>(ptr);
        [overlay->panel fitToSuperview];
        overlay->panel.hidden=visible==0;
        overlay->panel.needsDisplay=visible!=0;
        return 0;
    }
}
extern "C" void rl_overlay_close(void* ptr) {
    @autoreleasepool { delete static_cast<MetricsOverlay*>(ptr); }
}

// ---- The pointer: relative motion that keeps fractions, and the host's cursor at Retina scale.

// macOS reports mouse deltas in fractions of a point. In relative mode SDL 2 truncates each one
// to whole pixels (SDL_cocoamouse.m: `(int)deltaX`), so slow motion is lost or comes in jerks.
// A local monitor sums the exact deltas while relative mode is on; the player sends their whole
// part and keeps the rest. It runs on the main thread inside SDL's event pump, as the reader.
static double rlMotionX=0, rlMotionY=0;
static bool rlMotionOn=false, rlMotionSkip=false;
static id rlMotionMonitor=nil;
static void (*rlMotionWake)(void)=nullptr;

extern "C" void rl_motion_install(void (*wake)(void)) {
    @autoreleasepool {
        rlMotionWake=wake;
        if(rlMotionMonitor) return;
        const NSEventMask mask=NSEventMaskMouseMoved|NSEventMaskLeftMouseDragged|
            NSEventMaskRightMouseDragged|NSEventMaskOtherMouseDragged;
        rlMotionMonitor=[NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent*(NSEvent* event) {
            if(!rlMotionOn) return event;
            // SDL drops the first motion after relative mode starts (a warp's leftover); so do we.
            if(rlMotionSkip) { rlMotionSkip=false; return event; }
            NSWindow* window=event.window;
            if(window && !NSMouseInRect(event.locationInWindow,window.contentView.frame,NO)) return event;
            const double dx=event.deltaX, dy=event.deltaY;
            rlMotionX+=dx;
            rlMotionY+=dy;
            // SDL posts an event only for a whole pixel. Wake the loop for motion that only adds
            // up to one here.
            if(rlMotionWake && (int)dx==0 && (int)dy==0 && ((int)rlMotionX!=0 || (int)rlMotionY!=0))
                rlMotionWake();
            return event;
        }];
    }
}
extern "C" void rl_motion_enable(int on) {
    rlMotionOn=on!=0;
    rlMotionSkip=rlMotionOn;
    rlMotionX=rlMotionY=0;
}
// The whole points of motion since the last call; the fraction stays for the next.
extern "C" void rl_motion_take(int* dx,int* dy) {
    *dx=(int)rlMotionX;
    *dy=(int)rlMotionY;
    rlMotionX-=*dx;
    rlMotionY-=*dy;
}

// SDL 2's SDL_Cursor (src/events/SDL_mouse_c.h). The Cocoa driver keeps a retained NSCursor in
// `driverdata` and frees it with CFBridgingRelease. Cargo.lock pins the bundled SDL (2.32).
struct RlSdlCursor { void* next; void* driverdata; };

// SDL makes an NSImage one point per pixel: on a Retina screen the host's 48-pixel cursor would
// show 96 pixels tall. This gives the cursor of `sdl_cursor` the same pixels at
// `points_per_pixel`, so it is as large as the pointer in the picture and as sharp as the screen.
extern "C" int rl_cursor_retina(void* sdl_cursor,const uint8_t* rgba,int width,int height,
        int hot_x,int hot_y,double points_per_pixel) {
    if(!sdl_cursor || !rgba || width<=0 || height<=0 || !(points_per_pixel>0)) return 0;
    @autoreleasepool {
        NSBitmapImageRep* rep=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:nullptr
            pixelsWide:width pixelsHigh:height bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES
            isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:width*4 bitsPerPixel:32];
        if(!rep) return 0;
        uint8_t* pixels=rep.bitmapData;
        for(int i=0;i<width*height;i++) {
            const uint8_t alpha=rgba[i*4+3];
            for(int c=0;c<3;c++) pixels[i*4+c]=(uint8_t)(rgba[i*4+c]*alpha/255);
            pixels[i*4+3]=alpha;
        }
        NSImage* image=[[NSImage alloc] initWithSize:NSMakeSize(width*points_per_pixel,height*points_per_pixel)];
        [image addRepresentation:rep];
        NSCursor* cursor=[[NSCursor alloc] initWithImage:image
            hotSpot:NSMakePoint(hot_x*points_per_pixel,hot_y*points_per_pixel)];
        if(!cursor) return 0;
        auto* raw=static_cast<RlSdlCursor*>(sdl_cursor);
        if(raw->driverdata) (void)CFBridgingRelease(raw->driverdata);
        raw->driverdata=(void*)CFBridgingRetain(cursor);
        return 1;
    }
}