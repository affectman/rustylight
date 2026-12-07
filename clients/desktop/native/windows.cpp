#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <commctrl.h>
#include <d3d11.h>
#include <d3d11_1.h>
#include <d3d10.h>
#include <dxgi1_6.h>
#include <d2d1.h>
#include <dwrite.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <mferror.h>
#include <codecapi.h>
#include <wrl/client.h>
#include <algorithm>
#include <new>
#include <cstring>
#include <cstdint>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;
#define CHECK(expr) do { HRESULT hr_ = (expr); if (FAILED(hr_)) return hr_; } while (0)

// The decoder runs on one thread of its own (`video-decode` in video/worker.rs): rl_open,
// rl_decode, rl_present, rl_wait and rl_close are called there, so the COM apartment, the Media
// Foundation transform and the D3D11 immediate context never see a second thread. The window
// thread only pumps messages; rl_wait returns when the player signals new input.
struct Decoder {
    HWND window = nullptr;
    UINT width = 0, height = 0, fps = 0;
    LONGLONG frame = 0;
    uint64_t decoded = 0, replaced = 0;
    bool com = false, mf = false;
    bool vsync = false;
    // The swap chain may tear: with V-Sync off a frame is shown at once instead of at the next
    // refresh (DXGI_FEATURE_PRESENT_ALLOW_TEARING).
    bool tearing = false;
    bool hdr = false, chroma444 = false, fullRange = false;
    // 0 fits the picture with black bars, 1 stretches it over the window, 2 fills the window and
    // crops what does not fit.
    int scaling = 0;
    // The swapchain presents PQ. False after the window moved to a display without HDR: the
    // HDR10 stream is then mapped to SDR by the video processor instead of ending the session.
    bool hdrOutput = true;
    DXGI_FORMAT outputFormat = DXGI_FORMAT_NV12;
    UINT swapFlags=0;
    // Signalled while the swap chain can take another frame without blocking in Present.
    HANDLE frameReady=nullptr;
    // rl_wait (or rl_present) took a slot from frameReady that no Present has used yet.
    bool slotHeld=false;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> ctx;
    ComPtr<ID3D11VideoDevice> video;
    ComPtr<ID3D11VideoContext> vctx;
    ComPtr<IMFDXGIDeviceManager> manager;
    ComPtr<IDXGISwapChain1> chain;
    ComPtr<IMFTransform> mft;
    ComPtr<ID3D11VideoProcessorEnumerator> enumerator;
    ComPtr<ID3D11VideoProcessor> proc;
    ComPtr<ID3D11Texture2D> uploadTexture;
    // The output view of back buffer 0, which follows the flip rotation in D3D11. Released before
    // ResizeBuffers, which fails while a view of a back buffer exists.
    ComPtr<ID3D11VideoProcessorOutputView> outputView;
    // Input views of the decoder's surfaces: the texture array and its slices stay the same until
    // the output type changes, so a view is made once per surface instead of once per frame.
    struct InputView {
        ComPtr<ID3D11Texture2D> texture;
        UINT slice = 0;
        ComPtr<ID3D11VideoProcessorInputView> view;
    };
    std::vector<InputView> inputViews;
    UINT inputWidth = 0, inputHeight = 0, targetWidth = 0, targetHeight = 0;
    DXGI_FORMAT inputFormat = DXGI_FORMAT_UNKNOWN;
    // The newest decoded frame that is not shown yet. A newer one replaces it, so a stream faster
    // than the display is decoded in full and shown at the display's pace without a backlog.
    ComPtr<IMFSample> pending;
    // The metrics panel and notices, drawn into the swap chain over the picture. A window above
    // the swap chain would make DWM compose the stream, a frame later, while it shows. SDR only:
    // Direct2D cannot draw on the R10G10B10A2 buffers of HDR, which keep the window (rl_overlay_*).
    std::wstring overlayText;
    // The text changed since the last Present: the last picture is shown again with it.
    bool overlayDirty = false;
    // The picture last shown. Notices come exactly when frames stop (recovery), so it is kept.
    ComPtr<IMFSample> lastShown;
    ComPtr<ID2D1Factory> d2d;
    ComPtr<IDWriteFactory> dwrite;
    ComPtr<IDWriteTextFormat> overlayFont;
    // Over back buffer 0, like outputView, and released with it before ResizeBuffers.
    ComPtr<ID2D1RenderTarget> overlayTarget;
    ComPtr<ID2D1SolidColorBrush> panelBrush, textBrush;
    UINT overlayDpi = 0;
    ~Decoder() {
        pending.Reset(); lastShown.Reset();
        textBrush.Reset(); panelBrush.Reset(); overlayTarget.Reset(); overlayFont.Reset(); dwrite.Reset(); d2d.Reset();
        inputViews.clear(); outputView.Reset();
        if (mft) mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        proc.Reset(); enumerator.Reset(); mft.Reset(); manager.Reset(); chain.Reset(); vctx.Reset(); video.Reset(); ctx.Reset(); device.Reset();
        if (frameReady) CloseHandle(frameReady);
        if (mf) MFShutdown();
        if (com) CoUninitialize();
    }

    HRESULT outputType() {
        for (DWORD i = 0; ; ++i) {
            ComPtr<IMFMediaType> t;
            CHECK(mft->GetOutputAvailableType(0, i, &t));
            GUID sub{};
            if (FAILED(t->GetGUID(MF_MT_SUBTYPE,&sub))) continue;
            const bool matches = hdr ? (chroma444 ? sub==MFVideoFormat_Y410 || sub==MFVideoFormat_Y416 : sub==MFVideoFormat_P010)
                                     : (chroma444 ? sub==MFVideoFormat_AYUV : sub==MFVideoFormat_NV12);
            if (!matches) continue;
            CHECK(mft->SetOutputType(0,t.Get(),0));
            outputFormat = sub==MFVideoFormat_P010 ? DXGI_FORMAT_P010 :
                sub==MFVideoFormat_Y410 ? DXGI_FORMAT_Y410 :
                sub==MFVideoFormat_Y416 ? DXGI_FORMAT_Y416 :
                sub==MFVideoFormat_AYUV ? DXGI_FORMAT_AYUV : DXGI_FORMAT_NV12;
            // New output type, new surfaces: views of the old ones must not be reused.
            inputViews.clear();
            return S_OK;
        }
    }

    HRESULT init(HWND w, UINT x, UINT y, UINT hz, int options) {
        const int codec=options&0xff;
        const bool software=(options&0x100)!=0;
        if (x<320 || y<200 || x>8192 || y>4320 || x%2 || y%2 || hz<1 || hz>360)
            return E_INVALIDARG;
        hdr=(options&0x200)!=0;
        chroma444=(options&0x400)!=0;
        fullRange=(options&0x800)!=0;
        const bool framePacing=(options&0x1000)!=0;
        vsync=(options&0x2000)!=0;
        scaling=(options>>14)&3;
        if (scaling>2) return E_INVALIDARG;
        if (hdr && (codec==0 || fullRange)) return E_INVALIDARG;
        window = w; width = x; height = y; fps = hz;
        HRESULT apartment = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (FAILED(apartment) && apartment != RPC_E_CHANGED_MODE) return apartment;
        com = SUCCEEDED(apartment);
        CHECK(MFStartup(MF_VERSION)); mf = true;
        CHECK(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, D3D11_CREATE_DEVICE_VIDEO_SUPPORT|D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &ctx));
        ComPtr<ID3D10Multithread> multithread;
        if (SUCCEEDED(ctx.As(&multithread))) multithread->SetMultithreadProtected(TRUE);
        CHECK(device.As(&video)); CHECK(ctx.As(&vctx));
        UINT token = 0;
        CHECK(MFCreateDXGIDeviceManager(&token, &manager)); CHECK(manager->ResetDevice(device.Get(), token));

        MFT_REGISTER_TYPE_INFO requested{MFMediaType_Video, codec==1 ? MFVideoFormat_HEVC : (codec==2 ? MFVideoFormat_AV1 : MFVideoFormat_H264)};
        ComPtr<IMFMediaType> type;
        CHECK(MFCreateMediaType(&type)); CHECK(type->SetGUID(MF_MT_MAJOR_TYPE,MFMediaType_Video));
        CHECK(type->SetGUID(MF_MT_SUBTYPE,requested.guidSubtype));
        CHECK(MFSetAttributeSize(type.Get(),MF_MT_FRAME_SIZE,width,height));
        CHECK(MFSetAttributeRatio(type.Get(),MF_MT_FRAME_RATE,fps,1));
        CHECK(type->SetUINT32(MF_MT_INTERLACE_MODE,MFVideoInterlace_Progressive));
        if (hdr || chroma444) {
            UINT32 profile;
            if (codec==2) {
                profile=chroma444?(hdr?eAVEncAV1VProfile_High_444_10:eAVEncAV1VProfile_High_444_8)
                                 :eAVEncAV1VProfile_Main_420_10;
            } else if (codec==1) {
                profile=chroma444?(hdr?eAVEncH265VProfile_Main_444_10:eAVEncH265VProfile_Main_444_8)
                                 :eAVEncH265VProfile_Main_420_10;
            } else {
                profile=eAVEncH264VProfile_444;
            }
            CHECK(type->SetUINT32(MF_MT_MPEG2_PROFILE,profile));
        }
        if (hdr) {
            CHECK(type->SetUINT32(MF_MT_VIDEO_PRIMARIES,MFVideoPrimaries_BT2020));
            CHECK(type->SetUINT32(MF_MT_TRANSFER_FUNCTION,MFVideoTransFunc_2084));
            CHECK(type->SetUINT32(MF_MT_YUV_MATRIX,MFVideoTransferMatrix_BT2020_10));
        }
        if (fullRange) CHECK(type->SetUINT32(MF_MT_VIDEO_NOMINAL_RANGE,MFNominalRange_0_255));
        IMFActivate** list = nullptr; UINT count = 0;
        CHECK(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT|MFT_ENUM_FLAG_LOCALMFT|MFT_ENUM_FLAG_SORTANDFILTER,
            &requested, nullptr, &list, &count));
        HRESULT result = MF_E_TOPO_CODEC_NOT_FOUND;
        for (UINT i = 0; i < count; ++i) {
            if (!mft) {
                ComPtr<IMFTransform> candidate;
                if (SUCCEEDED(list[i]->ActivateObject(IID_PPV_ARGS(&candidate)))) {
                    ComPtr<IMFAttributes> attrs;
                    if (SUCCEEDED(candidate->GetAttributes(&attrs))) attrs->SetUINT32(MF_LOW_LATENCY, TRUE);
                    if (software) {
                        mft = candidate;
                    } else if (attrs && MFGetAttributeUINT32(attrs.Get(), MF_SA_D3D11_AWARE, FALSE)) {
                        result = candidate->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, reinterpret_cast<ULONG_PTR>(manager.Get()));
                        if (SUCCEEDED(result)) mft = candidate;
                    }
                    if (mft) {
                        result=mft->SetInputType(0,type.Get(),0);
                        if (SUCCEEDED(result)) result=outputType();
                        if (FAILED(result)) mft.Reset();
                    }
                }
            }
            list[i]->Release();
        }
        CoTaskMemFree(list);
        if (!mft) return FAILED(result) ? result : MF_E_TOPO_CODEC_NOT_FOUND;
        CHECK(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,0));
        CHECK(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM,0));
        ComPtr<IDXGIDevice> dxgi; ComPtr<IDXGIAdapter> adapter; ComPtr<IDXGIFactory2> factory;
        CHECK(device.As(&dxgi)); CHECK(dxgi->GetAdapter(&adapter)); CHECK(adapter->GetParent(IID_PPV_ARGS(&factory)));
        // The flag is fixed when the swap chain is created, so V-Sync comes with the options.
        ComPtr<IDXGIFactory5> tearingFactory;
        BOOL allowTearing=FALSE;
        if (!vsync && SUCCEEDED(factory.As(&tearingFactory)) &&
            SUCCEEDED(tearingFactory->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING,&allowTearing,sizeof allowTearing)) &&
            allowTearing) {
            swapFlags|=DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING;
            tearing=true;
        }
        // Always waitable: a frame is presented only when the swap chain has room for it, so
        // Present never blocks the decoding thread. Frame pacing keeps one frame in flight
        // instead of two, for the lowest latency at the cost of throughput.
        swapFlags|=DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
        DXGI_SWAP_CHAIN_DESC1 desc{};
        desc.Format = hdr ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.SampleDesc.Count=1; desc.BufferCount=framePacing ? 2 : 3;
        desc.BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT; desc.SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD;
        desc.Flags=swapFlags;
        CHECK(factory->CreateSwapChainForHwnd(device.Get(),window,&desc,nullptr,nullptr,&chain));
        factory->MakeWindowAssociation(window,DXGI_MWA_NO_ALT_ENTER);
        ComPtr<IDXGISwapChain2> pacedChain;
        CHECK(chain.As(&pacedChain));
        // One frame in flight with frame pacing and with vsync: the newest decoded frame
        // replaces an older one instead of queueing a refresh behind it.
        CHECK(pacedChain->SetMaximumFrameLatency(framePacing || vsync ? 1 : 2));
        frameReady=pacedChain->GetFrameLatencyWaitableObject();
        if (!frameReady) return DXGI_ERROR_UNSUPPORTED;
        if (hdr) {
            ComPtr<IDXGIOutput> monitor;
            ComPtr<IDXGIOutput6> hdrMonitor;
            DXGI_OUTPUT_DESC1 monitorDesc{};
            CHECK(chain->GetContainingOutput(&monitor));
            CHECK(monitor.As(&hdrMonitor));
            CHECK(hdrMonitor->GetDesc1(&monitorDesc));
            if (monitorDesc.ColorSpace!=DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
                return DXGI_ERROR_UNSUPPORTED;
            CHECK(setHdrColorSpace(true));
        }
        return S_OK;
    }

    // At open an HDR display is required (the player then asks the host for SDR instead); after
    // a resize the output follows the display the window is on now.
    HRESULT setHdrColorSpace(bool required) {
        ComPtr<IDXGISwapChain3> hdrChain;
        CHECK(chain.As(&hdrChain));
        UINT capabilities=0;
        CHECK(hdrChain->CheckColorSpaceSupport(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,&capabilities));
        hdrOutput=(capabilities&DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT)!=0;
        if (!hdrOutput && required) return DXGI_ERROR_UNSUPPORTED;
        return hdrChain->SetColorSpace1(hdrOutput ? DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                                                  : DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
    }

    HRESULT upload(IMFSample* sample, ID3D11Texture2D** out) {
        ComPtr<IMFMediaType> type;
        CHECK(mft->GetOutputCurrentType(0,&type));
        UINT x=0,y=0;
        CHECK(MFGetAttributeSize(type.Get(),MF_MT_FRAME_SIZE,&x,&y));
        const bool planar=outputFormat==DXGI_FORMAT_NV12 || outputFormat==DXGI_FORMAT_P010;
        const UINT bytesPerPixel=outputFormat==DXGI_FORMAT_NV12 ? 1u : outputFormat==DXGI_FORMAT_P010 ? 2u :
                                 outputFormat==DXGI_FORMAT_Y416 ? 8u : 4u;
        if (x==0 || y==0 || x>8192 || y>4320 || (planar && (x%2 || y%2))) return E_INVALIDARG;
        UINT pitch=MFGetAttributeUINT32(type.Get(),MF_MT_DEFAULT_STRIDE,x*bytesPerPixel);
        if (pitch<x*bytesPerPixel || pitch>INT32_MAX) return E_INVALIDARG;

        D3D11_TEXTURE2D_DESC desc{};
        if (uploadTexture) uploadTexture->GetDesc(&desc);
        if (desc.Width!=x || desc.Height!=y || desc.Format!=outputFormat) {
            desc={}; desc.Width=x; desc.Height=y; desc.MipLevels=1; desc.ArraySize=1;
            desc.Format=outputFormat; desc.SampleDesc.Count=1;
            inputViews.clear();
            CHECK(device->CreateTexture2D(&desc,nullptr,uploadTexture.ReleaseAndGetAddressOf()));
        }
        ComPtr<IMFMediaBuffer> mb;
        CHECK(sample->ConvertToContiguousBuffer(&mb));
        BYTE* data=nullptr; DWORD size=0;
        CHECK(mb->Lock(&data,nullptr,&size));
        bool valid=uint64_t(pitch)*(uint64_t(y)+(planar?y/2:0))<=size;
        if (valid) ctx->UpdateSubresource(uploadTexture.Get(),0,nullptr,data,pitch,0);
        CHECK(mb->Unlock());
        return valid ? uploadTexture.CopyTo(out) : E_INVALIDARG;
    }

    // Shows the newest decoded frame when the swap chain has room for it. `shown` is 1 after a
    // Present the compositor accepted, 0 when nothing was due, the window is minimised or the
    // swap chain is still busy (the frame stays pending, rl_wait wakes up when it can go).
    HRESULT present(unsigned* shown) {
        *shown=0;
        // A changed panel shows the last picture again when no new one is due.
        const bool repaint=!pending && overlayDirty && lastShown;
        if (!pending && !repaint) return S_OK;
        RECT rect{}; GetClientRect(window,&rect);
        if (rect.right<=0 || rect.bottom<=0) return S_OK;
        if (!slotHeld) {
            const DWORD ready=WaitForSingleObject(frameReady,0);
            if (ready==WAIT_TIMEOUT) return S_OK;
            if (ready==WAIT_FAILED) return HRESULT_FROM_WIN32(GetLastError());
            slotHeld=true;
        }
        ComPtr<IMFSample> sample=pending ? std::move(pending) : lastShown;
        const HRESULT p=render(sample.Get(),UINT(rect.right),UINT(rect.bottom));
        // Present takes the slot even when it fails; the next frame waits for a new one.
        slotHeld=false;
        CHECK(p);
        overlayDirty=false;
        lastShown=std::move(sample);
        if (p==S_OK && !repaint) *shown=1;
        return S_OK;
    }

    // Waits up to `ms` for the player's signal or, while a frame is pending, for room in the swap
    // chain.
    HRESULT wait(HANDLE wake, DWORD ms) {
        HANDLE handles[2]={wake,frameReady};
        const DWORD count=(pending && !slotHeld) ? 2 : 1;
        const DWORD result=WaitForMultipleObjects(count,handles,FALSE,ms);
        if (result==WAIT_OBJECT_0+1) slotHeld=true;
        if (result==WAIT_FAILED) return HRESULT_FROM_WIN32(GetLastError());
        return S_OK;
    }

    HRESULT inputView(ID3D11Texture2D* texture, UINT slice, ID3D11VideoProcessorInputView** out) {
        for (auto& cached : inputViews) {
            if (cached.texture.Get()==texture && cached.slice==slice) return cached.view.CopyTo(out);
        }
        // A decoder pool has a few dozen surfaces at most; more means the surfaces changed.
        if (inputViews.size()>=64) inputViews.clear();
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC iv{}; iv.ViewDimension=D3D11_VPIV_DIMENSION_TEXTURE2D; iv.Texture2D.ArraySlice=slice;
        InputView entry;
        CHECK(video->CreateVideoProcessorInputView(texture,enumerator.Get(),&iv,&entry.view));
        entry.texture=texture; entry.slice=slice;
        CHECK(entry.view.CopyTo(out));
        try { inputViews.push_back(std::move(entry)); } catch (const std::bad_alloc&) { return E_OUTOFMEMORY; }
        return S_OK;
    }

    HRESULT render(IMFSample* sample, UINT x, UINT y) {
        ComPtr<IMFMediaBuffer> mb; ComPtr<IMFDXGIBuffer> dx; ComPtr<ID3D11Texture2D> src;
        UINT slice=0; CHECK(sample->GetBufferByIndex(0,&mb));
        if (SUCCEEDED(mb.As(&dx))) {
            CHECK(dx->GetResource(IID_PPV_ARGS(&src))); CHECK(dx->GetSubresourceIndex(&slice));
        } else {
            CHECK(upload(sample,&src));
        }
        D3D11_TEXTURE2D_DESC texture{}; src->GetDesc(&texture);
        if (texture.Format!=outputFormat) return MF_E_INVALIDMEDIATYPE;
        if (!proc || !outputView || x!=targetWidth || y!=targetHeight || texture.Width!=inputWidth ||
            texture.Height!=inputHeight || texture.Format!=inputFormat) {
            // Views of the back buffers and of the old processor go first: ResizeBuffers fails
            // while one exists.
            overlayTarget.Reset(); panelBrush.Reset(); textBrush.Reset();
            outputView.Reset(); inputViews.clear(); proc.Reset(); enumerator.Reset();
            CHECK(chain->ResizeBuffers(0,x,y,DXGI_FORMAT_UNKNOWN,swapFlags));
            if (hdr) CHECK(setHdrColorSpace(false));
            D3D11_VIDEO_PROCESSOR_CONTENT_DESC d{}; d.InputFrameFormat=D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
            d.InputWidth=texture.Width; d.InputHeight=texture.Height; d.OutputWidth=x; d.OutputHeight=y;
            d.InputFrameRate={fps,1}; d.OutputFrameRate={fps,1}; d.Usage=D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
            CHECK(video->CreateVideoProcessorEnumerator(&d,&enumerator));
            CHECK(video->CreateVideoProcessor(enumerator.Get(),0,&proc));
            vctx->VideoProcessorSetStreamAutoProcessingMode(proc.Get(),0,FALSE);
            if (hdr || chroma444 || fullRange) {
                ComPtr<ID3D11VideoProcessorEnumerator1> formats;
                ComPtr<ID3D11VideoContext1> colorContext;
                CHECK(enumerator.As(&formats)); CHECK(vctx.As(&colorContext));
                const DXGI_COLOR_SPACE_TYPE sourceColor=hdr ? DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020 :
                    fullRange ? DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709 : DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
                const DXGI_COLOR_SPACE_TYPE targetColor=hdr && hdrOutput ? DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 :
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
                const DXGI_FORMAT targetFormat=hdr ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_B8G8R8A8_UNORM;
                BOOL supported=FALSE;
                CHECK(formats->CheckVideoProcessorFormatConversion(texture.Format,sourceColor,targetFormat,targetColor,&supported));
                if (!supported) return DXGI_ERROR_UNSUPPORTED;
                colorContext->VideoProcessorSetStreamColorSpace1(proc.Get(),0,sourceColor);
                colorContext->VideoProcessorSetOutputColorSpace1(proc.Get(),targetColor);
            } else {
                D3D11_VIDEO_PROCESSOR_COLOR_SPACE color{}; color.YCbCr_Matrix=1;
                vctx->VideoProcessorSetStreamColorSpace(proc.Get(),0,&color);
            }
            RECT crop{0,0,static_cast<LONG>(width),static_cast<LONG>(height)};
            RECT target{0,0,LONG(x),LONG(y)};
            if (scaling==0) {
                // Fit: the whole picture, black bars where the window's shape differs.
                const double scale=std::min(double(x)/width,double(y)/height);
                const LONG dw=LONG(width*scale), dh=LONG(height*scale);
                target={(LONG(x)-dw)/2,(LONG(y)-dh)/2,(LONG(x)+dw)/2,(LONG(y)+dh)/2};
            } else if (scaling==2) {
                // Fill: the window is covered and the edges of the picture that do not fit are cut.
                const double scale=std::max(double(x)/width,double(y)/height);
                const LONG cw=std::min(LONG(width),LONG(x/scale)), ch=std::min(LONG(height),LONG(y/scale));
                crop={(LONG(width)-cw)/2,(LONG(height)-ch)/2,(LONG(width)+cw)/2,(LONG(height)+ch)/2};
            }
            vctx->VideoProcessorSetStreamSourceRect(proc.Get(),0,TRUE,&crop);
            vctx->VideoProcessorSetStreamDestRect(proc.Get(),0,TRUE,&target);
            ComPtr<ID3D11Texture2D> back;
            CHECK(chain->GetBuffer(0,IID_PPV_ARGS(&back)));
            D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC ov{}; ov.ViewDimension=D3D11_VPOV_DIMENSION_TEXTURE2D;
            CHECK(video->CreateVideoProcessorOutputView(back.Get(),enumerator.Get(),&ov,&outputView));
            inputWidth=texture.Width; inputHeight=texture.Height; inputFormat=texture.Format; targetWidth=x; targetHeight=y;
        }
        ComPtr<ID3D11VideoProcessorInputView> in; CHECK(inputView(src.Get(),slice,&in));
        D3D11_VIDEO_PROCESSOR_STREAM s{}; s.Enable=TRUE; s.pInputSurface=in.Get();
        CHECK(vctx->VideoProcessorBlt(proc.Get(),outputView.Get(),0,1,&s));
        if (!overlayText.empty() && !hdr) {
            // The picture still goes out if the panel cannot be drawn.
            const HRESULT drawn=drawOverlay(x,y);
            if (FAILED(drawn)) { overlayTarget.Reset(); panelBrush.Reset(); textBrush.Reset(); }
        }
        return chain->Present(vsync?1:0,!vsync && tearing ? DXGI_PRESENT_ALLOW_TEARING : 0);
    }

    // Takes every frame the transform has ready. Only the newest stays pending for rl_present.
    HRESULT drain(unsigned* outputs) {
        for (;;) {
            MFT_OUTPUT_DATA_BUFFER out{}; DWORD status=0;
            MFT_OUTPUT_STREAM_INFO info{};
            CHECK(mft->GetOutputStreamInfo(0,&info));
            ComPtr<IMFSample> supplied;
            if (!(info.dwFlags&(MFT_OUTPUT_STREAM_PROVIDES_SAMPLES|MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES))) {
                ComPtr<IMFMediaBuffer> buffer;
                CHECK(MFCreateSample(&supplied));
                CHECK(MFCreateAlignedMemoryBuffer(info.cbSize,info.cbAlignment?info.cbAlignment-1:0,&buffer));
                CHECK(supplied->AddBuffer(buffer.Get()));
                out.pSample=supplied.Get();
            }
            HRESULT hr=mft->ProcessOutput(0,1,&out,&status);
            ComPtr<IMFSample> sample;
            if (out.pSample==supplied.Get()) sample=std::move(supplied);
            else sample.Attach(out.pSample);
            if (out.pEvents) out.pEvents->Release();
            if (hr==MF_E_TRANSFORM_NEED_MORE_INPUT) return S_OK;
            if (hr==MF_E_TRANSFORM_STREAM_CHANGE) { pending.Reset(); CHECK(outputType()); continue; }
            CHECK(hr);
            if (!sample) return E_UNEXPECTED;
            ++decoded; ++*outputs;
            if (pending) ++replaced;
            pending=std::move(sample);
        }
    }

    // The panel over the picture, in DIPs: 12 from the corner, up to 620 wide, 10 of padding.
    HRESULT drawOverlay(UINT x, UINT y) {
        if (!overlayFont) {
            CHECK(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED,d2d.ReleaseAndGetAddressOf()));
            CHECK(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED,__uuidof(IDWriteFactory),
                reinterpret_cast<IUnknown**>(dwrite.ReleaseAndGetAddressOf())));
            // The window's panel uses Consolas 12 pt, 16 DIPs.
            CHECK(dwrite->CreateTextFormat(L"Consolas",nullptr,DWRITE_FONT_WEIGHT_NORMAL,DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,16.0f,L"",&overlayFont));
            CHECK(overlayFont->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP));
        }
        UINT dpi=GetDpiForWindow(window);
        if (!dpi) dpi=96;
        if (!overlayTarget || dpi!=overlayDpi) {
            overlayTarget.Reset(); panelBrush.Reset(); textBrush.Reset();
            ComPtr<IDXGISurface> surface;
            CHECK(chain->GetBuffer(0,IID_PPV_ARGS(&surface)));
            const D2D1_RENDER_TARGET_PROPERTIES properties=D2D1::RenderTargetProperties(D2D1_RENDER_TARGET_TYPE_DEFAULT,
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM,D2D1_ALPHA_MODE_PREMULTIPLIED),float(dpi),float(dpi));
            CHECK(d2d->CreateDxgiSurfaceRenderTarget(surface.Get(),&properties,&overlayTarget));
            CHECK(overlayTarget->CreateSolidColorBrush(D2D1::ColorF(10/255.0f,15/255.0f,23/255.0f,0.9f),&panelBrush));
            CHECK(overlayTarget->CreateSolidColorBrush(D2D1::ColorF(245/255.0f,247/255.0f,250/255.0f),&textBrush));
            overlayDpi=dpi;
        }
        const float toDips=96.0f/float(dpi), inset=12.0f, padding=10.0f;
        const float width=std::min(620.0f,float(x)*toDips-2*inset);
        const float tallest=float(y)*toDips-2*inset;
        if (width<=2*padding || tallest<=2*padding) return S_OK;
        ComPtr<IDWriteTextLayout> layout;
        CHECK(dwrite->CreateTextLayout(overlayText.c_str(),UINT32(overlayText.size()),overlayFont.Get(),
            width-2*padding,tallest-2*padding,&layout));
        DWRITE_TEXT_METRICS metrics{};
        CHECK(layout->GetMetrics(&metrics));
        const float height=std::min(tallest,metrics.height+2*padding);
        const D2D1_RECT_F panel=D2D1::RectF(inset,inset,inset+width,inset+height);
        overlayTarget->BeginDraw();
        overlayTarget->FillRoundedRectangle(D2D1::RoundedRect(panel,7.0f,7.0f),panelBrush.Get());
        overlayTarget->PushAxisAlignedClip(D2D1::RectF(inset+padding,inset+padding,inset+width-padding,inset+height-padding),
            D2D1_ANTIALIAS_MODE_ALIASED);
        overlayTarget->DrawTextLayout(D2D1::Point2F(inset+padding,inset+padding),layout.Get(),textBrush.Get());
        overlayTarget->PopAxisAlignedClip();
        return overlayTarget->EndDraw();
    }

    // 1: the panel goes into the swap chain from the next Present; 0 with HDR, where the caller
    // keeps its window.
    int setOverlay(const char* utf8) {
        if (hdr) return 0;
        const size_t length=strnlen_s(utf8,8193);
        if (length>8192) return E_INVALIDARG;
        std::wstring text;
        if (length) {
            const int count=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,utf8,int(length),nullptr,0);
            if (!count) return HRESULT_FROM_WIN32(GetLastError());
            try { text.assign(size_t(count),L'\0'); } catch (const std::bad_alloc&) { return E_OUTOFMEMORY; }
            if (!MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,utf8,int(length),text.data(),count))
                return HRESULT_FROM_WIN32(GetLastError());
        }
        if (text!=overlayText) { overlayText=std::move(text); overlayDirty=true; }
        return 1;
    }

    // Drops queued input after a frame the decoder rejected; the next keyframe starts clean.
    void flush() {
        pending.Reset();
        if (mft) mft->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    }

    HRESULT decode(const unsigned char* data, unsigned len, unsigned* outputs) {
        ComPtr<IMFSample> sample; ComPtr<IMFMediaBuffer> b;
        CHECK(MFCreateSample(&sample)); CHECK(MFCreateMemoryBuffer(len,&b));
        BYTE* dest=nullptr; CHECK(b->Lock(&dest,nullptr,nullptr)); memcpy(dest,data,len); CHECK(b->Unlock());
        CHECK(b->SetCurrentLength(len)); CHECK(sample->AddBuffer(b.Get()));
        CHECK(sample->SetSampleTime(frame*10000000/fps)); CHECK(sample->SetSampleDuration(10000000/fps)); ++frame;
        HRESULT hr=mft->ProcessInput(0,sample.Get(),0);
        if (hr==MF_E_NOTACCEPTING) { CHECK(drain(outputs)); hr=mft->ProcessInput(0,sample.Get(),0); }
        CHECK(hr); return drain(outputs);
    }
};
extern "C" int rl_open(void* view, unsigned w,unsigned h,unsigned fps,int options,void** out) {
    int codec=options&0xff;
    if (codec>2) return E_INVALIDARG;
    auto p=new(std::nothrow) Decoder;
    if (!p) return E_OUTOFMEMORY;
    HRESULT hr=p->init(static_cast<HWND>(view),w,h,fps,options);
    if (FAILED(hr)) { delete p; return hr; } *out=p; return 0;
}
// Decodes one frame. `outputs` counts the pictures it produced; the newest waits for rl_present.
extern "C" int rl_decode(void* p,const unsigned char* b,unsigned len,unsigned* outputs) {
    *outputs=0; return static_cast<Decoder*>(p)->decode(b,len,outputs);
}
extern "C" int rl_present(void* p,unsigned* shown) { return static_cast<Decoder*>(p)->present(shown); }
// The metrics panel and notices for the swap chain (UTF-8, empty hides it). 1 when drawn there,
// 0 when the caller keeps its own window (HDR), negative on an error.
extern "C" int rl_set_overlay(void* p,const char* utf8) {
    return utf8 ? static_cast<Decoder*>(p)->setOverlay(utf8) : E_INVALIDARG;
}
extern "C" int rl_wait(void* p,void* wake,unsigned ms) {
    return static_cast<Decoder*>(p)->wait(static_cast<HANDLE>(wake),ms);
}
// Decoded pictures a newer one replaced before they could be shown.
extern "C" uint64_t rl_replaced(void* p) { return static_cast<Decoder*>(p)->replaced; }
extern "C" void rl_close(void* p) { delete static_cast<Decoder*>(p); }
extern "C" void rl_flush(void* p) { static_cast<Decoder*>(p)->flush(); }
// 0: a frame the decoder could not handle (flush, wait for a keyframe); 2: the device, swap chain
// or Media Foundation session is gone and the decoder has to be opened again.
extern "C" int rl_fault_class(int status) {
    switch (static_cast<HRESULT>(status)) {
    case DXGI_ERROR_DEVICE_REMOVED:
    case DXGI_ERROR_DEVICE_HUNG:
    case DXGI_ERROR_DEVICE_RESET:
    case DXGI_ERROR_DRIVER_INTERNAL_ERROR:
    case DXGI_ERROR_INVALID_CALL:
    case E_OUTOFMEMORY:
    case MF_E_DXGI_DEVICE_NOT_INITIALIZED:
    case MF_E_DXGI_NEW_VIDEO_DEVICE:
    case MF_E_DXGI_VIDEO_DEVICE_LOCKED:
    case MF_E_SHUTDOWN:
        return 2;
    default:
        return 0;
    }
}
extern "C" int rl_set_hdr_metadata(void* p, const uint16_t* fields) {
    auto* decoder = static_cast<Decoder*>(p);
    if (!decoder->hdr) return E_INVALIDARG;
    ComPtr<IDXGISwapChain4> swap;
    CHECK(decoder->chain.As(&swap));
    if (!fields) return swap->SetHDRMetaData(DXGI_HDR_METADATA_TYPE_NONE, 0, nullptr);
    DXGI_HDR_METADATA_HDR10 metadata = {
        {fields[0], fields[1]}, {fields[2], fields[3]}, {fields[4], fields[5]}, {fields[6], fields[7]},
        fields[8], fields[9], fields[10], fields[11],
    };
    return swap->SetHDRMetaData(DXGI_HDR_METADATA_TYPE_HDR10, sizeof metadata, &metadata);
}

// What this computer can decode and show, without a window. Hardware decoding needs both a
// Media Foundation decoder that works with D3D11 and the DXVA profile on the GPU; a decoder
// without the profile decodes in software.
struct rl_caps {
    uint32_t size;
    uint32_t flags;
    uint16_t max_width[3];
    uint16_t max_height[3];
};
enum : uint32_t {
    RL_CAP_H264=1u<<0, RL_CAP_HEVC=1u<<1, RL_CAP_HEVC_10=1u<<2, RL_CAP_HEVC_444=1u<<3,
    RL_CAP_HEVC_444_10=1u<<4, RL_CAP_AV1=1u<<5, RL_CAP_AV1_10=1u<<6, RL_CAP_AV1_444=1u<<7,
    RL_CAP_AV1_444_10=1u<<8, RL_CAP_SOFT_H264=1u<<9, RL_CAP_SOFT_HEVC=1u<<10,
    RL_CAP_SOFT_AV1=1u<<11, RL_CAP_HDR_DISPLAY=1u<<16, RL_CAP_TEARING=1u<<17,
    RL_CAP_PROBED=1u<<31,
};
namespace {
// DXVA decoder profiles (values from d3d11.h), here so that older Windows SDKs build too.
constexpr GUID profileH264={0x1b81be68,0xa0c7,0x11d3,{0xb9,0x84,0x00,0xc0,0x4f,0x2e,0x73,0xc5}};
constexpr GUID profileHevcMain={0x5b11d51b,0x2f4c,0x4452,{0xbc,0xc3,0x09,0xf2,0xa1,0x16,0x0c,0xc0}};
constexpr GUID profileHevcMain10={0x107af0e0,0xef1a,0x4d19,{0xab,0xa8,0x67,0xa1,0x63,0x07,0x3d,0x13}};
constexpr GUID profileHevcMain444={0x4008018f,0xf537,0x4b36,{0x98,0xcf,0x61,0xaf,0x8a,0x2c,0x1a,0x33}};
constexpr GUID profileHevcMain10_444={0x0dabeffa,0x4458,0x4602,{0xbc,0x03,0x07,0x95,0x65,0x9d,0x61,0x7c}};
constexpr GUID profileAv1Main={0xb8be4ccb,0xcf53,0x46ba,{0x8d,0x59,0xd6,0xb8,0xa6,0xda,0x5d,0x2a}};
constexpr GUID profileAv1High={0x6936ff0f,0x45b1,0x4163,{0x9c,0xc1,0x64,0x6e,0xf6,0x94,0x61,0x08}};

// 0: no decoder, 1: a decoder (software at least), 2: one that decodes into D3D11 surfaces.
int mftKind(const GUID& codec) {
    MFT_REGISTER_TYPE_INFO type{MFMediaType_Video,codec};
    IMFActivate** list=nullptr; UINT count=0;
    if (FAILED(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER,MFT_ENUM_FLAG_SYNCMFT|MFT_ENUM_FLAG_LOCALMFT|MFT_ENUM_FLAG_SORTANDFILTER,
        &type,nullptr,&list,&count))) return 0;
    int kind=count ? 1 : 0;
    for (UINT i=0;i<count;++i) {
        ComPtr<IMFTransform> mft; ComPtr<IMFAttributes> attributes;
        if (kind<2 && SUCCEEDED(list[i]->ActivateObject(IID_PPV_ARGS(&mft))) &&
            SUCCEEDED(mft->GetAttributes(&attributes)) && MFGetAttributeUINT32(attributes.Get(),MF_SA_D3D11_AWARE,0)) kind=2;
        if (mft) list[i]->ShutdownObject();
        list[i]->Release();
    }
    CoTaskMemFree(list);
    return kind;
}

bool hasProfile(ID3D11VideoDevice* video, const GUID& profile) {
    const UINT count=video->GetVideoDecoderProfileCount();
    for (UINT i=0;i<count;++i) {
        GUID candidate{};
        if (SUCCEEDED(video->GetVideoDecoderProfile(i,&candidate)) && candidate==profile) return true;
    }
    return false;
}

bool decodesFormat(ID3D11VideoDevice* video, const GUID& profile, DXGI_FORMAT format) {
    BOOL supported=FALSE;
    return hasProfile(video,profile) && SUCCEEDED(video->CheckVideoDecoderFormat(&profile,format,&supported)) && supported;
}

// The largest common stream size the profile decodes; 0 × 0 when the driver accepts none.
void maxSize(ID3D11VideoDevice* video, const GUID& profile, uint16_t* width, uint16_t* height) {
    static const UINT sizes[][2]={{8192,4352},{7680,4320},{5120,2880},{4096,2304},{3840,2160},{2560,1600},{1920,1088},{1280,720}};
    *width=0; *height=0;
    for (const auto& size : sizes) {
        D3D11_VIDEO_DECODER_DESC desc{profile,size[0],size[1],DXGI_FORMAT_NV12};
        UINT configs=0;
        if (SUCCEEDED(video->GetVideoDecoderConfigCount(&desc,&configs)) && configs) {
            *width=uint16_t(size[0]); *height=uint16_t(size[1]);
            return;
        }
    }
}

bool anyHdrDisplay(IDXGIFactory1* factory) {
    ComPtr<IDXGIAdapter1> adapter;
    for (UINT a=0; factory->EnumAdapters1(a,adapter.ReleaseAndGetAddressOf())!=DXGI_ERROR_NOT_FOUND; ++a) {
        ComPtr<IDXGIOutput> output;
        for (UINT o=0; adapter->EnumOutputs(o,output.ReleaseAndGetAddressOf())!=DXGI_ERROR_NOT_FOUND; ++o) {
            ComPtr<IDXGIOutput6> hdr; DXGI_OUTPUT_DESC1 desc{};
            if (SUCCEEDED(output.As(&hdr)) && SUCCEEDED(hdr->GetDesc1(&desc)) &&
                desc.ColorSpace==DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) return true;
        }
    }
    return false;
}
}

extern "C" int rl_probe(rl_caps* caps) {
    if (!caps || caps->size!=sizeof(rl_caps)) return E_INVALIDARG;
    caps->flags=0;
    std::fill(std::begin(caps->max_width),std::end(caps->max_width),uint16_t(0));
    std::fill(std::begin(caps->max_height),std::end(caps->max_height),uint16_t(0));
    const HRESULT apartment=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    if (FAILED(apartment) && apartment!=RPC_E_CHANGED_MODE) return apartment;
    HRESULT result=MFStartup(MF_VERSION);
    if (SUCCEEDED(result)) {
        const int h264=mftKind(MFVideoFormat_H264), hevc=mftKind(MFVideoFormat_HEVC), av1=mftKind(MFVideoFormat_AV1);
        if (h264) caps->flags|=RL_CAP_SOFT_H264;
        if (hevc) caps->flags|=RL_CAP_SOFT_HEVC;
        if (av1) caps->flags|=RL_CAP_SOFT_AV1;
        ComPtr<ID3D11Device> device; ComPtr<ID3D11VideoDevice> video;
        if (SUCCEEDED(D3D11CreateDevice(nullptr,D3D_DRIVER_TYPE_HARDWARE,nullptr,D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                nullptr,0,D3D11_SDK_VERSION,&device,nullptr,nullptr)) && SUCCEEDED(device.As(&video))) {
            struct Check { int kind; const GUID* profile; DXGI_FORMAT format; uint32_t flag; };
            const Check checks[]={
                {h264,&profileH264,DXGI_FORMAT_NV12,RL_CAP_H264},
                {hevc,&profileHevcMain,DXGI_FORMAT_NV12,RL_CAP_HEVC},
                {hevc,&profileHevcMain10,DXGI_FORMAT_P010,RL_CAP_HEVC_10},
                {hevc,&profileHevcMain444,DXGI_FORMAT_AYUV,RL_CAP_HEVC_444},
                {hevc,&profileHevcMain10_444,DXGI_FORMAT_Y410,RL_CAP_HEVC_444_10},
                {av1,&profileAv1Main,DXGI_FORMAT_NV12,RL_CAP_AV1},
                {av1,&profileAv1Main,DXGI_FORMAT_P010,RL_CAP_AV1_10},
                {av1,&profileAv1High,DXGI_FORMAT_AYUV,RL_CAP_AV1_444},
                {av1,&profileAv1High,DXGI_FORMAT_Y410,RL_CAP_AV1_444_10},
            };
            for (const auto& check : checks) {
                if (check.kind==2 && decodesFormat(video.Get(),*check.profile,check.format)) caps->flags|=check.flag;
            }
            if (caps->flags&RL_CAP_H264) maxSize(video.Get(),profileH264,&caps->max_width[0],&caps->max_height[0]);
            if (caps->flags&RL_CAP_HEVC) maxSize(video.Get(),profileHevcMain,&caps->max_width[1],&caps->max_height[1]);
            if (caps->flags&RL_CAP_AV1) maxSize(video.Get(),profileAv1Main,&caps->max_width[2],&caps->max_height[2]);
            ComPtr<IDXGIDevice> dxgi; ComPtr<IDXGIAdapter> adapter; ComPtr<IDXGIFactory1> factory;
            if (SUCCEEDED(device.As(&dxgi)) && SUCCEEDED(dxgi->GetAdapter(&adapter)) &&
                SUCCEEDED(adapter->GetParent(IID_PPV_ARGS(&factory)))) {
                if (anyHdrDisplay(factory.Get())) caps->flags|=RL_CAP_HDR_DISPLAY;
                ComPtr<IDXGIFactory5> tearing; BOOL allowed=FALSE;
                if (SUCCEEDED(factory.As(&tearing)) &&
                    SUCCEEDED(tearing->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING,&allowed,sizeof allowed)) && allowed)
                    caps->flags|=RL_CAP_TEARING;
            }
        }
        caps->flags|=RL_CAP_PROBED;
        MFShutdown();
    }
    if (SUCCEEDED(apartment)) CoUninitialize();
    return result;
}

namespace {
constexpr wchar_t overlayClass[]=L"RustylightMetricsOverlay";

HRESULT overlayError() {
    const DWORD error=GetLastError();
    return error?HRESULT_FROM_WIN32(error):E_FAIL;
}

struct MetricsOverlay {
    HWND owner=nullptr;
    HWND panel=nullptr;
    HFONT font=nullptr;
    UINT dpi=0;
    int lineHeight=18;
    bool visible=false;
    bool subclassed=false;
    std::wstring text;
    HRESULT layoutError=S_OK;

    ~MetricsOverlay() {
        if(subclassed && owner) RemoveWindowSubclass(owner,ownerProc,reinterpret_cast<UINT_PTR>(this));
        if(panel) DestroyWindow(panel);
        if(font) DeleteObject(font);
    }

    HRESULT layout() {
        if(!owner || !panel) return E_HANDLE;
        if(!visible || IsIconic(owner) || !IsWindowVisible(owner)) {
            ShowWindow(panel,SW_HIDE);
            return S_OK;
        }
        UINT currentDpi=GetDpiForWindow(owner);
        if(!currentDpi) currentDpi=96;
        if(dpi!=currentDpi) {
            HFONT replacement=CreateFontW(-MulDiv(12,currentDpi,72),0,0,0,FW_NORMAL,FALSE,FALSE,FALSE,
                DEFAULT_CHARSET,OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,ANTIALIASED_QUALITY,FIXED_PITCH,L"Consolas");
            if(!replacement) return overlayError();
            HDC dc=GetDC(owner);
            if(!dc) { DeleteObject(replacement); return overlayError(); }
            HGDIOBJ previous=SelectObject(dc,replacement);
            TEXTMETRICW metrics{};
            const BOOL measured=GetTextMetricsW(dc,&metrics);
            if(previous) SelectObject(dc,previous);
            ReleaseDC(owner,dc);
            if(!measured) { DeleteObject(replacement); return E_FAIL; }
            if(font) DeleteObject(font);
            font=replacement;
            dpi=currentDpi;
            lineHeight=metrics.tmHeight;
        }
        RECT bounds{};
        POINT origin{};
        if(!GetClientRect(owner,&bounds) || !ClientToScreen(owner,&origin)) return overlayError();
        const int inset=MulDiv(12,dpi,96);
        const int padding=MulDiv(10,dpi,96);
        const int width=std::min(MulDiv(620,dpi,96),static_cast<int>(bounds.right)-2*inset);
        const size_t lines=std::count(text.begin(),text.end(),L'\n')+1;
        const int height=std::min(static_cast<int>(lines)*lineHeight+2*padding,
            static_cast<int>(bounds.bottom)-2*inset);
        if(width<=0 || height<=0) {
            ShowWindow(panel,SW_HIDE);
            return S_OK;
        }
        if(!SetWindowPos(panel,nullptr,origin.x+inset,origin.y+inset,width,height,
            SWP_NOZORDER|SWP_NOOWNERZORDER|SWP_NOACTIVATE)) return overlayError();
        ShowWindow(panel,SW_SHOWNOACTIVATE);
        if(!InvalidateRect(panel,nullptr,FALSE)) return overlayError();
        return S_OK;
    }

    static LRESULT CALLBACK panelProc(HWND window,UINT message,WPARAM w,LPARAM l) {
        auto *self=reinterpret_cast<MetricsOverlay*>(GetWindowLongPtrW(window,GWLP_USERDATA));
        if(message==WM_NCCREATE) {
            self=static_cast<MetricsOverlay*>(reinterpret_cast<CREATESTRUCTW*>(l)->lpCreateParams);
            SetWindowLongPtrW(window,GWLP_USERDATA,reinterpret_cast<LONG_PTR>(self));
        }
        if(message==WM_NCHITTEST) return HTTRANSPARENT;
        if(message==WM_MOUSEACTIVATE) return MA_NOACTIVATE;
        if(message==WM_ERASEBKGND) return 1;
        if(message==WM_PAINT && self) {
            PAINTSTRUCT paint{};
            HDC dc=BeginPaint(window,&paint);
            RECT bounds{};
            GetClientRect(window,&bounds);
            HBRUSH brush=CreateSolidBrush(RGB(10,15,23));
            if(brush) { FillRect(dc,&bounds,brush); DeleteObject(brush); }
            SetTextColor(dc,RGB(245,247,250));
            SetBkMode(dc,TRANSPARENT);
            HGDIOBJ previous=self->font?SelectObject(dc,self->font):nullptr;
            const int padding=MulDiv(10,self->dpi?self->dpi:96,96);
            InflateRect(&bounds,-padding,-padding);
            DrawTextW(dc,self->text.c_str(),static_cast<int>(self->text.size()),&bounds,
                DT_LEFT|DT_TOP|DT_NOPREFIX|DT_EXPANDTABS);
            if(previous) SelectObject(dc,previous);
            EndPaint(window,&paint);
            return 0;
        }
        if(message==WM_NCDESTROY && self) {
            self->panel=nullptr;
            SetWindowLongPtrW(window,GWLP_USERDATA,0);
        }
        return DefWindowProcW(window,message,w,l);
    }

    static LRESULT CALLBACK ownerProc(HWND window,UINT message,WPARAM w,LPARAM l,
        UINT_PTR id,DWORD_PTR data) {
        auto *self=reinterpret_cast<MetricsOverlay*>(data);
        if(message==WM_NCDESTROY) {
            RemoveWindowSubclass(window,ownerProc,id);
            self->subclassed=false;
            self->owner=nullptr;
            if(self->panel) DestroyWindow(self->panel);
            return DefSubclassProc(window,message,w,l);
        }
        const LRESULT result=DefSubclassProc(window,message,w,l);
        if(message==WM_WINDOWPOSCHANGED || message==WM_SIZE || message==WM_DPICHANGED || message==WM_SHOWWINDOW) {
            self->layoutError=self->layout();
        }
        return result;
    }
};
}

extern "C" int rl_overlay_open(void* handle,void** out) {
    if(!out) return E_POINTER;
    *out=nullptr;
    HWND owner=static_cast<HWND>(handle);
    if(!IsWindow(owner) || GetWindowThreadProcessId(owner,nullptr)!=GetCurrentThreadId()) return E_INVALIDARG;
    WNDCLASSEXW cls{};
    cls.cbSize=sizeof(cls);
    cls.hInstance=GetModuleHandleW(nullptr);
    cls.lpfnWndProc=MetricsOverlay::panelProc;
    cls.lpszClassName=overlayClass;
    if(!RegisterClassExW(&cls) && GetLastError()!=ERROR_CLASS_ALREADY_EXISTS) return overlayError();
    auto *overlay=new(std::nothrow) MetricsOverlay;
    if(!overlay) return E_OUTOFMEMORY;
    overlay->owner=owner;
    // An owned, non-activating window composites above the swapchain without
    // changing its parent styles or reading any video pixels back to the CPU.
    overlay->panel=CreateWindowExW(WS_EX_LAYERED|WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE|WS_EX_TRANSPARENT,
        overlayClass,L"",WS_POPUP,0,0,1,1,owner,nullptr,cls.hInstance,overlay);
    if(!overlay->panel) { HRESULT error=overlayError(); delete overlay; return error; }
    if(!SetLayeredWindowAttributes(overlay->panel,0,230,LWA_ALPHA)) {
        HRESULT error=overlayError(); delete overlay; return error;
    }
    if(!SetWindowSubclass(owner,MetricsOverlay::ownerProc,reinterpret_cast<UINT_PTR>(overlay),reinterpret_cast<DWORD_PTR>(overlay))) {
        HRESULT error=overlayError(); delete overlay; return error;
    }
    overlay->subclassed=true;
    *out=overlay;
    return 0;
}
extern "C" int rl_overlay_text(void* ptr,const char* utf8) {
    if(!ptr || !utf8) return E_INVALIDARG;
    auto *overlay=static_cast<MetricsOverlay*>(ptr);
    if(!overlay->owner || GetWindowThreadProcessId(overlay->owner,nullptr)!=GetCurrentThreadId()) return E_HANDLE;
    const size_t length=strnlen_s(utf8,8193);
    if(length>8192) return E_INVALIDARG;
    if(!length) { overlay->text.clear(); return overlay->layoutError=overlay->layout(); }
    const int count=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,utf8,static_cast<int>(length),nullptr,0);
    if(!count) return overlayError();
    try {
        std::wstring text(count,L'\0');
        if(!MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,utf8,static_cast<int>(length),text.data(),count)) return overlayError();
        overlay->text=std::move(text);
    } catch(const std::bad_alloc&) { return E_OUTOFMEMORY; }
    return overlay->layoutError=overlay->layout();
}
extern "C" int rl_overlay_visible(void* ptr,int visible) {
    if(!ptr) return E_INVALIDARG;
    auto *overlay=static_cast<MetricsOverlay*>(ptr);
    if(!overlay->owner || GetWindowThreadProcessId(overlay->owner,nullptr)!=GetCurrentThreadId()) return E_HANDLE;
    overlay->visible=visible!=0;
    return overlay->layoutError=overlay->layout();
}
extern "C" void rl_overlay_close(void* ptr) { delete static_cast<MetricsOverlay*>(ptr); }
