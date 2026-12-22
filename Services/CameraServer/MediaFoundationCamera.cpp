/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <AK/RefPtr.h>
#include <AK/ScopeGuard.h>
#include <CameraServer/WindowsCameras.h>

#include <AK/Windows.h>
#include <initguid.h>

#include <cfgmgr32.h>
#include <devpkey.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <wrl/client.h>
#include <wrl/implements.h>

namespace CameraServer {

using Microsoft::WRL::ComPtr;

static constexpr DWORD VIDEO_STREAM = static_cast<DWORD>(MF_SOURCE_READER_FIRST_VIDEO_STREAM);

static bool s_media_foundation_is_available = false;

void prepare_media_foundation()
{
    for (auto const* library : { L"mfplat.dll", L"mf.dll", L"mfreadwrite.dll" }) {
        if (!LoadLibraryExW(library, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32))
            return;
    }
    s_media_foundation_is_available = SUCCEEDED(MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET));
}

static ByteString string_attribute(IMFAttributes& attributes, GUID const& key)
{
    LPWSTR value = nullptr;
    UINT32 length = 0;
    if (FAILED(attributes.GetAllocatedString(key, &value, &length)))
        return {};
    ScopeGuard free_value { [&] { CoTaskMemFree(value); } };
    return byte_string_from_wide_string(value);
}

namespace {

struct Device {
    ByteString symbolic_link;
    ComPtr<IMFActivate> activate;
};

}

static ErrorOr<Vector<Device>> enumerate_devices()
{
    if (!s_media_foundation_is_available)
        return Vector<Device> {};

    ComPtr<IMFAttributes> attributes;
    TRY_HR(MFCreateAttributes(&attributes, 1));
    TRY_HR(attributes->SetGUID(MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID));

    IMFActivate** activates = nullptr;
    UINT32 count = 0;
    TRY_HR(MFEnumDeviceSources(attributes.Get(), &activates, &count));
    ScopeGuard free_list { [&] { CoTaskMemFree(activates); } };

    Vector<Device> devices;
    for (UINT32 i = 0; i < count; ++i) {
        ComPtr<IMFActivate> activate;
        activate.Attach(activates[i]);
        auto symbolic_link = string_attribute(*activate.Get(), MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
        if (!symbolic_link.is_empty())
            devices.append({ .symbolic_link = move(symbolic_link), .activate = move(activate) });
    }
    return devices;
}

static ByteString container_id_of_device_interface(StringView symbolic_link)
{
    auto wide_symbolic_link = to_wide_string(symbolic_link);
    if (wide_symbolic_link.is_error())
        return {};

    DEVPROPTYPE type = DEVPROP_TYPE_EMPTY;
    wchar_t instance_id[MAX_DEVICE_ID_LEN] {};
    ULONG size = sizeof(instance_id);
    if (CM_Get_Device_Interface_PropertyW(wide_symbolic_link.value().data(), &DEVPKEY_Device_InstanceId, &type, reinterpret_cast<PBYTE>(instance_id), &size, 0) != CR_SUCCESS || type != DEVPROP_TYPE_STRING)
        return {};

    DEVINST device_node = 0;
    if (CM_Locate_DevNodeW(&device_node, instance_id, CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS)
        return {};

    GUID container_id {};
    size = sizeof(container_id);
    if (CM_Get_DevNode_PropertyW(device_node, &DEVPKEY_Device_ContainerId, &type, reinterpret_cast<PBYTE>(&container_id), &size, 0) != CR_SUCCESS || type != DEVPROP_TYPE_GUID)
        return {};

    wchar_t text[39];
    if (StringFromGUID2(container_id, text, static_cast<int>(array_size(text))) == 0)
        return {};
    return byte_string_from_wide_string(text);
}

ErrorOr<Vector<Camera::DeviceInfo>> media_foundation_cameras()
{
    Vector<Camera::DeviceInfo> cameras;
    for (auto const& device : TRY(enumerate_devices())) {
        cameras.append(Camera::DeviceInfo {
            .dom_device_id = device.symbolic_link,
            .label = string_attribute(*device.activate.Get(), MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
            .group_id = container_id_of_device_interface(device.symbolic_link),
        });
    }
    return cameras;
}

static ErrorOr<ComPtr<IMFActivate>> find_device(StringView symbolic_link)
{
    for (auto const& device : TRY(enumerate_devices())) {
        if (device.symbolic_link == symbolic_link)
            return device.activate;
    }
    return Error::from_string_literal("No such camera");
}

static Optional<PixelFormat> pixel_format_from(GUID const& subtype)
{
    if (subtype == MFVideoFormat_NV12)
        return PixelFormat::NV12;
    if (subtype == MFVideoFormat_I420 || subtype == MFVideoFormat_IYUV)
        return PixelFormat::I420;
    if (subtype == MFVideoFormat_YUY2)
        return PixelFormat::YUY2;
    return {};
}

static ConversionCost conversion_cost_of(Optional<PixelFormat> format)
{
    if (!format.has_value())
        return ConversionCost::High;
    return format == PixelFormat::YUY2 ? ConversionCost::Low : ConversionCost::None;
}

static ErrorOr<CameraMode> select_native_mode(IMFSourceReader& reader, Camera::StreamRequest const& request)
{
    Vector<CameraMode> modes;
    for (DWORD index = 0;; ++index) {
        ComPtr<IMFMediaType> type;
        auto result = reader.GetNativeMediaType(VIDEO_STREAM, index, &type);
        if (result == MF_E_NO_MORE_TYPES)
            break;
        TRY_HR(result);

        GUID subtype {};
        UINT32 width = 0;
        UINT32 height = 0;
        if (FAILED(type->GetGUID(MF_MT_SUBTYPE, &subtype)) || FAILED(MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, &width, &height)))
            continue;
        UINT32 numerator = 0;
        UINT32 denominator = 0;
        if (FAILED(MFGetAttributeRatio(type.Get(), MF_MT_FRAME_RATE, &numerator, &denominator)) || numerator == 0 || denominator == 0) {
            numerator = DEFAULT_FRAME_RATE;
            denominator = 1;
        }
        modes.append({
            .width = width,
            .height = height,
            .frame_rate = max(1u, static_cast<u32>((static_cast<u64>(numerator) + denominator / 2) / denominator)),
            .conversion_cost = conversion_cost_of(pixel_format_from(subtype)),
            .index = index,
        });
    }

    auto mode = select_camera_mode(modes, request);
    if (!mode.has_value())
        return Error::from_string_literal("The camera gives no pictures of a size that can be used");
    return *mode;
}

static ErrorOr<void> give_pictures_in_usable_format(IMFSourceReader& reader, CameraMode const& mode)
{
    ComPtr<IMFSourceReaderEx> reader_ex;
    TRY_HR(reader.QueryInterface(IID_PPV_ARGS(&reader_ex)));
    ComPtr<IMFMediaType> native_type;
    TRY_HR(reader.GetNativeMediaType(VIDEO_STREAM, mode.index, &native_type));
    DWORD changes = 0;
    TRY_HR(reader_ex->SetNativeMediaType(VIDEO_STREAM, native_type.Get(), &changes));
    GUID subtype {};
    TRY_HR(native_type->GetGUID(MF_MT_SUBTYPE, &subtype));
    if (pixel_format_from(subtype).has_value()) {
        TRY_HR(reader.SetCurrentMediaType(VIDEO_STREAM, nullptr, native_type.Get()));
        return {};
    }

    ComPtr<IMFMediaType> decoded_type;
    TRY_HR(MFCreateMediaType(&decoded_type));
    TRY_HR(decoded_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
    TRY_HR(decoded_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12));
    TRY_HR(MFSetAttributeSize(decoded_type.Get(), MF_MT_FRAME_SIZE, mode.width, mode.height));
    TRY_HR(reader.SetCurrentMediaType(VIDEO_STREAM, nullptr, decoded_type.Get()));
    return {};
}

static MonotonicTime capture_time_of(IMFSample& sample)
{
    auto now = MonotonicTime::now();
    UINT64 device_time = 0;
    if (FAILED(sample.GetUINT64(MFSampleExtension_DeviceTimestamp, &device_time)))
        return now;
    auto age = AK::Duration::from_nanoseconds((MFGetSystemTime() - static_cast<i64>(device_time)) * 100);
    if (age < AK::Duration::zero() || age > AK::Duration::from_seconds(1))
        return now;
    return now - age;
}

namespace {

class FrameReceiver final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, IMFSourceReaderCallback> {
public:
    explicit FrameReceiver(NonnullRefPtr<CameraStreamListener> listener)
        : m_listener(move(listener))
    {
    }

    ErrorOr<void> start(ComPtr<IMFSourceReader> reader, u32 frame_rate)
    {
        MutexLocker locker(m_mutex);
        m_reader = move(reader);
        m_frame_rate = frame_rate;
        TRY(update_format());
        return request_next_frame();
    }

    void stop()
    {
        MutexLocker locker(m_mutex);
        m_reader = nullptr;
        m_listener = nullptr;
    }

    virtual HRESULT STDMETHODCALLTYPE OnReadSample(HRESULT status, DWORD, DWORD stream_flags, LONGLONG, IMFSample* sample) override
    {
        MutexLocker locker(m_mutex);
        if (!m_reader)
            return S_OK;
        if (auto result = take_frame(status, stream_flags, sample); result.is_error()) {
            warnln("CameraServer: A camera stopped: {}", result.error());
            m_listener->ended();
            m_reader = nullptr;
        }
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE OnFlush(DWORD) override { return S_OK; }
    virtual HRESULT STDMETHODCALLTYPE OnEvent(DWORD, IMFMediaEvent*) override { return S_OK; }

private:
    ErrorOr<void> update_format()
    {
        ComPtr<IMFMediaType> type;
        TRY_HR(m_reader->GetCurrentMediaType(VIDEO_STREAM, &type));
        GUID subtype {};
        TRY_HR(type->GetGUID(MF_MT_SUBTYPE, &subtype));
        auto format = pixel_format_from(subtype);
        if (!format.has_value())
            return Error::from_string_literal("The camera gives pictures in a format that cannot be used");
        TRY_HR(MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, &m_width, &m_height));

        LONG bytes_per_row = 0;
        if (UINT32 stride = 0; SUCCEEDED(type->GetUINT32(MF_MT_DEFAULT_STRIDE, &stride)))
            bytes_per_row = static_cast<LONG>(stride);
        else
            TRY_HR(MFGetStrideForBitmapInfoHeader(subtype.Data1, m_width, &bytes_per_row));
        if (bytes_per_row <= 0)
            return Error::from_string_literal("The camera gives pictures whose rows cannot be used");

        m_format = *format;
        m_bytes_per_row = static_cast<size_t>(bytes_per_row);
        m_listener->format_decided(m_width, m_height, m_frame_rate);
        return {};
    }

    ErrorOr<void> request_next_frame()
    {
        TRY_HR(m_reader->ReadSample(VIDEO_STREAM, 0, nullptr, nullptr, nullptr, nullptr));
        return {};
    }

    ErrorOr<void> take_frame(HRESULT status, DWORD stream_flags, IMFSample* sample)
    {
        TRY_HR(status);
        if (stream_flags & (MF_SOURCE_READERF_ERROR | MF_SOURCE_READERF_ENDOFSTREAM))
            return Error::from_string_literal("There are no more pictures");
        if (stream_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED)
            TRY(update_format());
        if (sample)
            TRY(deliver(*sample));
        return request_next_frame();
    }

    ErrorOr<void> deliver(IMFSample& sample)
    {
        ComPtr<IMFMediaBuffer> buffer;
        TRY_HR(sample.ConvertToContiguousBuffer(&buffer));
        BYTE* data = nullptr;
        DWORD length = 0;
        TRY_HR(buffer->Lock(&data, nullptr, &length));
        ScopeGuard unlock { [&] { buffer->Unlock(); } };
        m_listener->frame_arrived({
            .format = m_format,
            .width = m_width,
            .height = m_height,
            .data = { data, length },
            .bytes_per_row = m_bytes_per_row,
            .captured_at = capture_time_of(sample),
        });
        return {};
    }

    Mutex m_mutex;
    RefPtr<CameraStreamListener> m_listener;
    ComPtr<IMFSourceReader> m_reader;
    PixelFormat m_format { PixelFormat::NV12 };
    UINT32 m_width { 0 };
    UINT32 m_height { 0 };
    u32 m_frame_rate { 0 };
    size_t m_bytes_per_row { 0 };
};

class MediaFoundationStream final : public CameraStream {
public:
    explicit MediaFoundationStream(ComPtr<IMFMediaSource> source)
        : m_source(move(source))
    {
    }

    virtual ~MediaFoundationStream() override
    {
        if (m_receiver)
            m_receiver->stop();
        m_reader = nullptr;
        m_source->Shutdown();
    }

    ErrorOr<void> start(Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> listener)
    {
        m_receiver = Microsoft::WRL::Make<FrameReceiver>(move(listener));
        ComPtr<IMFAttributes> attributes;
        TRY_HR(MFCreateAttributes(&attributes, 2));
        TRY_HR(attributes->SetUnknown(MF_SOURCE_READER_ASYNC_CALLBACK, static_cast<IMFSourceReaderCallback*>(m_receiver.Get())));
        TRY_HR(attributes->SetUINT32(MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, TRUE));
        TRY_HR(MFCreateSourceReaderFromMediaSource(m_source.Get(), attributes.Get(), &m_reader));

        TRY_HR(m_reader->SetStreamSelection(static_cast<DWORD>(MF_SOURCE_READER_ALL_STREAMS), FALSE));
        TRY_HR(m_reader->SetStreamSelection(VIDEO_STREAM, TRUE));
        auto mode = TRY(select_native_mode(*m_reader.Get(), request));
        TRY(give_pictures_in_usable_format(*m_reader.Get(), mode));
        return m_receiver->start(m_reader, mode.frame_rate);
    }

private:
    ComPtr<IMFMediaSource> m_source;
    ComPtr<IMFSourceReader> m_reader;
    ComPtr<FrameReceiver> m_receiver;
};

}

ErrorOr<NonnullOwnPtr<CameraStream>> open_media_foundation_camera(StringView symbolic_link, Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> listener)
{
    auto device = TRY(find_device(symbolic_link));
    ComPtr<IMFMediaSource> source;
    TRY_HR(device->ActivateObject(IID_PPV_ARGS(&source)));
    auto stream = make<MediaFoundationStream>(move(source));
    TRY(stream->start(request, move(listener)));
    return stream;
}

}
