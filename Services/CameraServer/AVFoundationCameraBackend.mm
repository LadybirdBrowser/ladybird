/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <CameraServer/CameraBackend.h>
#include <CameraServer/FrameConversion.h>
#include <LibCore/EventLoop.h>

#import <AVFoundation/AVFoundation.h>

@interface LadybirdCameraCapture : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
{
@public
    RefPtr<CameraServer::CameraStreamListener> listener;
    dispatch_queue_t queue;
    AVCaptureSession* session;
    AVCaptureVideoDataOutput* output;
    id errorObserver;
    bool closed;
    u32 frameRate;
    CameraServer::PictureSize pictureSize;
}
- (void)startDevice:(AVCaptureDevice*)device request:(Camera::StreamRequest)request;
@end

@implementation LadybirdCameraCapture
- (void)startDevice:(AVCaptureDevice*)device request:(Camera::StreamRequest)request
{
    if (closed)
        return;
    session = [AVCaptureSession new];
    NSError* error = nil;
    AVCaptureDeviceInput* input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&error];
    output = [AVCaptureVideoDataOutput new];
    if (!input || ![session canAddInput:input]) {
        listener->ended();
        return;
    }
    [session addInput:input];
    if (![session canAddOutput:output]) {
        listener->ended();
        return;
    }
    [session addOutput:output];
    u32 width = request.width ?: CameraServer::DEFAULT_WIDTH;
    u32 height = request.height ?: CameraServer::DEFAULT_HEIGHT;
    auto preset = width > 1280 || height > 720 ? AVCaptureSessionPreset1920x1080
        : width > 640 || height > 480          ? AVCaptureSessionPreset1280x720
                                               : AVCaptureSessionPreset640x480;
    if ([session canSetSessionPreset:preset])
        session.sessionPreset = preset;
    output.videoSettings = @{ (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA) };
    output.alwaysDiscardsLateVideoFrames = YES;
    [output setSampleBufferDelegate:self queue:queue];
    __weak LadybirdCameraCapture* weakSelf = self;
    errorObserver = [[NSNotificationCenter defaultCenter] addObserverForName:AVCaptureSessionRuntimeErrorNotification
                                                                      object:session
                                                                       queue:nil
                                                                  usingBlock:^(NSNotification*) {
                                                                      LadybirdCameraCapture* capture = weakSelf;
                                                                      if (capture)
                                                                          capture->listener->ended();
                                                                  }];
    [session startRunning];
    if (!session.running) {
        listener->ended();
        return;
    }
    auto duration = CMTimeGetSeconds(device.activeVideoMinFrameDuration);
    frameRate = duration > 0 && isfinite(duration) ? max(1u, static_cast<u32>(round(1 / duration))) : CameraServer::DEFAULT_FRAME_RATE;
}

- (void)captureOutput:(AVCaptureOutput*)unused didOutputSampleBuffer:(CMSampleBufferRef)sample fromConnection:(AVCaptureConnection*)connection
{
    if (closed)
        return;
    auto image = CMSampleBufferGetImageBuffer(sample);
    if (!image || CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA || CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        listener->ended();
        return;
    }
    auto width = static_cast<u32>(CVPixelBufferGetWidth(image));
    auto height = static_cast<u32>(CVPixelBufferGetHeight(image));
    if (pictureSize.width != width || pictureSize.height != height) {
        pictureSize = { width, height };
        listener->format_decided(width, height, frameRate);
    }
    // The presentation time is on the session's clock, and its age on the host clock gives when it was captured.
    auto host_clock = CMClockGetHostTimeClock();
    auto presentation_time = CMSampleBufferGetPresentationTimeStamp(sample);
    if (CMClockRef session_clock = session.synchronizationClock; session_clock && session_clock != host_clock)
        presentation_time = CMSyncConvertTime(presentation_time, session_clock, host_clock);
    auto age = CMTimeConvertScale(CMTimeSubtract(CMClockGetTime(host_clock), presentation_time), 1'000'000, kCMTimeRoundingMethod_Default);
    auto captured_at = MonotonicTime::now() - AK::Duration::from_microseconds(max<i64>(age.value, 0));
    listener->frame_arrived({ .format = CameraServer::PixelFormat::BGRA,
        .width = width,
        .height = height,
        .data = { static_cast<u8 const*>(CVPixelBufferGetBaseAddress(image)), CVPixelBufferGetDataSize(image) },
        .bytes_per_row = CVPixelBufferGetBytesPerRow(image),
        .captured_at = captured_at });
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
}
@end

namespace CameraServer {

class AVFoundationStream final : public CameraStream {
public:
    AVFoundationStream(AVCaptureDevice* device, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener)
        : m_capture([LadybirdCameraCapture new])
    {
        auto* capture = m_capture;
        capture->listener = move(listener);
        capture->queue = dispatch_queue_create("org.ladybird.CameraCapture", DISPATCH_QUEUE_SERIAL);
        __weak LadybirdCameraCapture* weak_capture = capture;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo
                                 completionHandler:^(BOOL granted) {
                                     LadybirdCameraCapture* current = weak_capture;
                                     if (!current)
                                         return;
                                     dispatch_async(current->queue, ^{
                                         if (current->closed)
                                             return;
                                         if (granted)
                                             [current startDevice:device request:request];
                                         else
                                             current->listener->ended(Camera::CaptureFailure::Refused);
                                     });
                                 }];
    }

    virtual ~AVFoundationStream() override
    {
        auto* capture = m_capture;
        dispatch_sync(capture->queue, ^{
            capture->closed = true;
            if (capture->errorObserver)
                [[NSNotificationCenter defaultCenter] removeObserver:capture->errorObserver];
            [capture->output setSampleBufferDelegate:nil queue:nullptr];
            [capture->session stopRunning];
        });
    }

private:
    LadybirdCameraCapture* m_capture;
};

static AVCaptureDeviceDiscoverySession* discovery_session()
{
    return [AVCaptureDeviceDiscoverySession discoverySessionWithDeviceTypes:@[ AVCaptureDeviceTypeBuiltInWideAngleCamera, AVCaptureDeviceTypeExternal, AVCaptureDeviceTypeContinuityCamera, AVCaptureDeviceTypeDeskViewCamera ] mediaType:AVMediaTypeVideo position:AVCaptureDevicePositionUnspecified];
}

class AVFoundationCameras final : public CameraBackend {
public:
    virtual ~AVFoundationCameras() override
    {
        for (id observer in m_observers)
            [[NSNotificationCenter defaultCenter] removeObserver:observer];
        if (m_watch)
            m_watch->on_devices = nullptr;
    }

    virtual void watch_devices(Function<void(Vector<Camera::DeviceInfo>)> on_devices) override
    {
        m_watch = adopt_ref(*new DeviceWatch);
        m_watch->on_devices = move(on_devices);
        auto watch = m_watch;
        RefPtr<Core::WeakEventLoopReference> event_loop = Core::EventLoop::current_weak();
        auto changed = ^(NSNotification*) {
            if (auto loop = event_loop->take())
                loop->deferred_invoke([watch] { watch->report(); });
        };
        auto* center = [NSNotificationCenter defaultCenter];
        m_observers = @[
            [center addObserverForName:AVCaptureDeviceWasConnectedNotification
                                object:nil
                                 queue:nil
                            usingBlock:changed],
            [center addObserverForName:AVCaptureDeviceWasDisconnectedNotification
                                object:nil
                                 queue:nil
                            usingBlock:changed]
        ];
        m_watch->report();
    }

    virtual ErrorOr<NonnullOwnPtr<CameraStream>> open(ByteString const& id, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener) override
    {
        auto* device = id.is_empty() ? [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo] : [AVCaptureDevice deviceWithUniqueID:[NSString stringWithUTF8String:id.characters()]];
        if (!device || ![device hasMediaType:AVMediaTypeVideo])
            return Error::from_string_literal("No such camera");
        return make<AVFoundationStream>(device, request, move(listener));
    }

private:
    struct DeviceWatch : public AtomicRefCounted<DeviceWatch> {
        Function<void(Vector<Camera::DeviceInfo>)> on_devices;

        void report()
        {
            if (!on_devices)
                return;
            auto* default_id = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo].uniqueID;
            Vector<Camera::DeviceInfo> devices;
            for (AVCaptureDevice* device in discovery_session().devices) {
                devices.append(Camera::DeviceInfo { .dom_device_id = device.uniqueID.UTF8String, .label = device.localizedName.UTF8String, .group_id = {}, .is_default = [device.uniqueID isEqual:default_id] == YES });
            }
            on_devices(move(devices));
        }
    };
    RefPtr<DeviceWatch> m_watch;
    NSArray* m_observers;
};

NonnullOwnPtr<CameraBackend> create_platform_camera_backend()
{
    return make<AVFoundationCameras>();
}

}
