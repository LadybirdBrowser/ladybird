/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Noncopyable.h>
#include <AK/NumericLimits.h>
#include <AK/RefPtr.h>
#include <AK/ScopeGuard.h>
#include <CameraServer/WindowsCameras.h>

#include <AK/Windows.h>
#include <initguid.h>

#include <dshow.h>
#include <dvdmedia.h>
#include <wrl/client.h>
#include <wrl/implements.h>

namespace CameraServer {

using Microsoft::WRL::ComPtr;

static constexpr i64 HUNDREDS_OF_NANOSECONDS_PER_SECOND = 10'000'000;

static NeverDestroyed<ComPtr<ICreateDevEnum>> s_device_enumerator;

void prepare_direct_show()
{
    if (auto result = CoCreateInstance(CLSID_SystemDeviceEnum, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(s_device_enumerator->ReleaseAndGetAddressOf())); FAILED(result))
        warnln("CameraServer: Unable to look for DirectShow cameras: {}", Error::from_windows_error(result));
}

namespace {

class MediaType {
    AK_MAKE_NONCOPYABLE(MediaType);

public:
    MediaType() = default;

    static MediaType adopt(AM_MEDIA_TYPE* type)
    {
        MediaType adopted;
        if (type) {
            adopted.m_type = *type;
            CoTaskMemFree(type);
        }
        return adopted;
    }

    static ErrorOr<MediaType> copy(AM_MEDIA_TYPE const& type)
    {
        MediaType copied;
        TRY(copied.copy_into(copied.m_type, type));
        return copied;
    }

    MediaType(MediaType&& other)
        : m_type(exchange(other.m_type, {}))
    {
    }

    MediaType& operator=(MediaType&& other)
    {
        if (this != &other) {
            clear();
            m_type = exchange(other.m_type, {});
        }
        return *this;
    }

    ~MediaType() { clear(); }

    AM_MEDIA_TYPE& operator*() { return m_type; }
    AM_MEDIA_TYPE const& operator*() const { return m_type; }
    AM_MEDIA_TYPE const* operator->() const { return &m_type; }

    static ErrorOr<void> copy_into(AM_MEDIA_TYPE& target, AM_MEDIA_TYPE const& source)
    {
        BYTE* format = nullptr;
        if (source.cbFormat != 0 && source.pbFormat != nullptr) {
            format = static_cast<BYTE*>(CoTaskMemAlloc(source.cbFormat));
            if (!format)
                return Error::from_windows_error(static_cast<u32>(E_OUTOFMEMORY));
            memcpy(format, source.pbFormat, source.cbFormat);
        }
        target = source;
        target.pbFormat = format;
        target.cbFormat = format ? source.cbFormat : 0;
        if (target.pUnk)
            target.pUnk->AddRef();
        return {};
    }

private:
    void clear()
    {
        CoTaskMemFree(m_type.pbFormat);
        if (m_type.pUnk)
            m_type.pUnk->Release();
        m_type = {};
    }

    AM_MEDIA_TYPE m_type {};
};

struct PictureFormat {
    PixelFormat pixel_format { PixelFormat::I420 };
    u32 width { 0 };
    u32 height { 0 };
    u32 frame_rate { 0 };
    size_t bytes_per_row { 0 };
};

}

static Optional<PixelFormat> pixel_format_from(GUID const& subtype)
{
    auto is_fourcc = [&](char const(&fourcc)[5]) {
        auto subtype_of_fourcc = MEDIASUBTYPE_NV12;
        subtype_of_fourcc.Data1 = MAKEFOURCC(fourcc[0], fourcc[1], fourcc[2], fourcc[3]);
        return subtype == subtype_of_fourcc;
    };
    if (is_fourcc("NV12"))
        return PixelFormat::NV12;
    if (is_fourcc("I420") || is_fourcc("IYUV"))
        return PixelFormat::I420;
    if (is_fourcc("YUY2"))
        return PixelFormat::YUY2;
    return {};
}

static REFERENCE_TIME* frame_duration_in(AM_MEDIA_TYPE const& type)
{
    if (type.formattype == FORMAT_VideoInfo && type.pbFormat && type.cbFormat >= sizeof(VIDEOINFOHEADER))
        return &reinterpret_cast<VIDEOINFOHEADER*>(type.pbFormat)->AvgTimePerFrame;
    if (type.formattype == FORMAT_VideoInfo2 && type.pbFormat && type.cbFormat >= sizeof(VIDEOINFOHEADER2))
        return &reinterpret_cast<VIDEOINFOHEADER2*>(type.pbFormat)->AvgTimePerFrame;
    return nullptr;
}

static BITMAPINFOHEADER const* bitmap_header_in(AM_MEDIA_TYPE const& type)
{
    if (type.formattype == FORMAT_VideoInfo && type.pbFormat && type.cbFormat >= sizeof(VIDEOINFOHEADER))
        return &reinterpret_cast<VIDEOINFOHEADER const*>(type.pbFormat)->bmiHeader;
    if (type.formattype == FORMAT_VideoInfo2 && type.pbFormat && type.cbFormat >= sizeof(VIDEOINFOHEADER2))
        return &reinterpret_cast<VIDEOINFOHEADER2 const*>(type.pbFormat)->bmiHeader;
    return nullptr;
}

static u32 frame_rate_from_duration(REFERENCE_TIME duration)
{
    if (duration <= 0)
        return DEFAULT_FRAME_RATE;
    return static_cast<u32>(clamp<i64>((HUNDREDS_OF_NANOSECONDS_PER_SECOND + duration / 2) / duration, 1, 1000));
}

static Optional<PictureFormat> picture_format_from(AM_MEDIA_TYPE const& type)
{
    if (type.majortype != MEDIATYPE_Video)
        return {};
    auto pixel_format = pixel_format_from(type.subtype);
    auto const* header = bitmap_header_in(type);
    if (!pixel_format.has_value() || !header || header->biWidth <= 0 || header->biHeight == 0 || header->biHeight == NumericLimits<LONG>::min())
        return {};
    auto width = static_cast<u32>(header->biWidth);
    return PictureFormat {
        .pixel_format = *pixel_format,
        .width = width,
        .height = static_cast<u32>(abs(header->biHeight)),
        .frame_rate = frame_rate_from_duration(*frame_duration_in(type)),
        .bytes_per_row = pixel_format == PixelFormat::YUY2 ? align_up_to(static_cast<size_t>(width), 2) * 2 : width,
    };
}

namespace {

class SinglePinEnumerator final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, IEnumPins> {
public:
    explicit SinglePinEnumerator(ComPtr<IPin> pin, bool is_past_pin = false)
        : m_pin(move(pin))
        , m_is_past_pin(is_past_pin)
    {
    }

    virtual HRESULT STDMETHODCALLTYPE Next(ULONG count, IPin** pins, ULONG* fetched) override
    {
        if (!pins || (count != 1 && !fetched))
            return E_POINTER;
        ULONG given = 0;
        if (count > 0 && !m_is_past_pin) {
            m_pin.CopyTo(pins);
            m_is_past_pin = true;
            given = 1;
        }
        if (fetched)
            *fetched = given;
        return given == count ? S_OK : S_FALSE;
    }

    virtual HRESULT STDMETHODCALLTYPE Skip(ULONG count) override
    {
        if (count == 0)
            return S_OK;
        auto was_past_pin = exchange(m_is_past_pin, true);
        return count == 1 && !was_past_pin ? S_OK : S_FALSE;
    }

    virtual HRESULT STDMETHODCALLTYPE Reset() override
    {
        m_is_past_pin = false;
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE Clone(IEnumPins** clone) override
    {
        if (!clone)
            return E_POINTER;
        *clone = Microsoft::WRL::Make<SinglePinEnumerator>(m_pin, m_is_past_pin).Detach();
        return *clone ? S_OK : E_OUTOFMEMORY;
    }

private:
    ComPtr<IPin> m_pin;
    bool m_is_past_pin { false };
};

class FrameSink final : public IBaseFilter {
    AK_MAKE_NONCOPYABLE(FrameSink);
    AK_MAKE_NONMOVABLE(FrameSink);

public:
    static ComPtr<FrameSink> create(NonnullRefPtr<CameraStreamListener> listener)
    {
        ComPtr<FrameSink> sink;
        sink.Attach(new FrameSink(move(listener)));
        return sink;
    }

    IPin& input_pin() { return m_input_pin; }

    void stop_listening()
    {
        MutexLocker locker(m_mutex);
        m_listener = nullptr;
    }

    virtual ULONG STDMETHODCALLTYPE AddRef() override { return m_reference_count.fetch_add(1) + 1; }

    virtual ULONG STDMETHODCALLTYPE Release() override
    {
        auto remaining = m_reference_count.fetch_sub(1) - 1;
        if (remaining == 0)
            delete this;
        return remaining;
    }

    virtual HRESULT STDMETHODCALLTYPE QueryInterface(REFIID interface_id, void** object) override
    {
        if (!object)
            return E_POINTER;
        *object = nullptr;
        if (interface_id != __uuidof(IUnknown) && interface_id != __uuidof(IPersist) && interface_id != __uuidof(IMediaFilter) && interface_id != __uuidof(IBaseFilter))
            return E_NOINTERFACE;
        *object = static_cast<IBaseFilter*>(this);
        AddRef();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE GetClassID(CLSID* class_id) override
    {
        if (!class_id)
            return E_POINTER;
        *class_id = GUID_NULL;
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE Stop() override { return change_state(State_Stopped); }
    virtual HRESULT STDMETHODCALLTYPE Pause() override { return change_state(State_Paused); }
    virtual HRESULT STDMETHODCALLTYPE Run(REFERENCE_TIME) override { return change_state(State_Running); }

    virtual HRESULT STDMETHODCALLTYPE GetState(DWORD, FILTER_STATE* state) override
    {
        if (!state)
            return E_POINTER;
        MutexLocker locker(m_mutex);
        *state = m_state;
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE SetSyncSource(IReferenceClock* clock) override
    {
        MutexLocker locker(m_mutex);
        m_clock = clock;
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE GetSyncSource(IReferenceClock** clock) override
    {
        if (!clock)
            return E_POINTER;
        MutexLocker locker(m_mutex);
        return m_clock.CopyTo(clock);
    }

    virtual HRESULT STDMETHODCALLTYPE EnumPins(IEnumPins** pins) override
    {
        if (!pins)
            return E_POINTER;
        *pins = Microsoft::WRL::Make<SinglePinEnumerator>(ComPtr<IPin> { &m_input_pin }).Detach();
        return *pins ? S_OK : E_OUTOFMEMORY;
    }

    virtual HRESULT STDMETHODCALLTYPE FindPin(LPCWSTR id, IPin** pin) override
    {
        if (!id || !pin)
            return E_POINTER;
        *pin = nullptr;
        if (wcscmp(id, PIN_NAME) != 0)
            return VFW_E_NOT_FOUND;
        *pin = &m_input_pin;
        AddRef();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE QueryFilterInfo(FILTER_INFO* info) override
    {
        if (!info)
            return E_POINTER;
        MutexLocker locker(m_mutex);
        wcscpy_s(info->achName, m_name);
        info->pGraph = m_graph;
        if (m_graph)
            m_graph->AddRef();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE JoinFilterGraph(IFilterGraph* graph, LPCWSTR name) override
    {
        MutexLocker locker(m_mutex);
        m_graph = graph;
        wcsncpy_s(m_name, name ? name : L"", _TRUNCATE);
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE QueryVendorInfo(LPWSTR*) override { return E_NOTIMPL; }

private:
    static constexpr wchar_t PIN_NAME[] = L"Input";

    class InputPin final
        : public IPin
        , public IMemInputPin {
    public:
        explicit InputPin(FrameSink& sink)
            : m_sink(sink)
        {
        }

        virtual ULONG STDMETHODCALLTYPE AddRef() override { return m_sink.AddRef(); }
        virtual ULONG STDMETHODCALLTYPE Release() override { return m_sink.Release(); }

        virtual HRESULT STDMETHODCALLTYPE QueryInterface(REFIID interface_id, void** object) override
        {
            if (!object)
                return E_POINTER;
            *object = nullptr;
            if (interface_id == __uuidof(IUnknown) || interface_id == __uuidof(IPin))
                *object = static_cast<IPin*>(this);
            else if (interface_id == __uuidof(IMemInputPin))
                *object = static_cast<IMemInputPin*>(this);
            else
                return E_NOINTERFACE;
            AddRef();
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE Connect(IPin*, AM_MEDIA_TYPE const*) override { return E_UNEXPECTED; }

        virtual HRESULT STDMETHODCALLTYPE ReceiveConnection(IPin* connector, AM_MEDIA_TYPE const* type) override
        {
            if (!connector || !type)
                return E_POINTER;
            MutexLocker locker(m_sink.m_mutex);
            if (m_sink.m_state != State_Stopped)
                return VFW_E_NOT_STOPPED;
            if (m_connected_pin)
                return VFW_E_ALREADY_CONNECTED;
            if (!picture_format_from(*type).has_value())
                return VFW_E_TYPE_NOT_ACCEPTED;
            auto connected_type = MediaType::copy(*type);
            if (connected_type.is_error())
                return E_OUTOFMEMORY;
            m_connected_type = connected_type.release_value();
            m_connected_pin = connector;
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE Disconnect() override
        {
            MutexLocker locker(m_sink.m_mutex);
            if (m_sink.m_state != State_Stopped)
                return VFW_E_NOT_STOPPED;
            if (!m_connected_pin)
                return S_FALSE;
            m_connected_pin = nullptr;
            m_connected_type = {};
            m_allocator = nullptr;
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE ConnectedTo(IPin** pin) override
        {
            if (!pin)
                return E_POINTER;
            MutexLocker locker(m_sink.m_mutex);
            m_connected_pin.CopyTo(pin);
            return *pin ? S_OK : VFW_E_NOT_CONNECTED;
        }

        virtual HRESULT STDMETHODCALLTYPE ConnectionMediaType(AM_MEDIA_TYPE* type) override
        {
            if (!type)
                return E_POINTER;
            *type = {};
            MutexLocker locker(m_sink.m_mutex);
            if (!m_connected_pin)
                return VFW_E_NOT_CONNECTED;
            return MediaType::copy_into(*type, *m_connected_type).is_error() ? E_OUTOFMEMORY : S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE QueryPinInfo(PIN_INFO* info) override
        {
            if (!info)
                return E_POINTER;
            info->pFilter = &m_sink;
            m_sink.AddRef();
            info->dir = PINDIR_INPUT;
            wcscpy_s(info->achName, PIN_NAME);
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE QueryDirection(PIN_DIRECTION* direction) override
        {
            if (!direction)
                return E_POINTER;
            *direction = PINDIR_INPUT;
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE QueryId(LPWSTR* id) override
        {
            if (!id)
                return E_POINTER;
            *id = static_cast<LPWSTR>(CoTaskMemAlloc(sizeof(PIN_NAME)));
            if (!*id)
                return E_OUTOFMEMORY;
            memcpy(*id, PIN_NAME, sizeof(PIN_NAME));
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE QueryAccept(AM_MEDIA_TYPE const* type) override
        {
            return type && picture_format_from(*type).has_value() ? S_OK : S_FALSE;
        }

        virtual HRESULT STDMETHODCALLTYPE EnumMediaTypes(IEnumMediaTypes**) override { return E_NOTIMPL; }
        virtual HRESULT STDMETHODCALLTYPE QueryInternalConnections(IPin**, ULONG*) override { return E_NOTIMPL; }

        virtual HRESULT STDMETHODCALLTYPE EndOfStream() override
        {
            MutexLocker locker(m_sink.m_mutex);
            if (m_sink.m_listener)
                m_sink.m_listener->ended();
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE BeginFlush() override { return S_OK; }
        virtual HRESULT STDMETHODCALLTYPE EndFlush() override { return S_OK; }
        virtual HRESULT STDMETHODCALLTYPE NewSegment(REFERENCE_TIME, REFERENCE_TIME, double) override { return S_OK; }

        virtual HRESULT STDMETHODCALLTYPE GetAllocator(IMemAllocator** allocator) override
        {
            if (!allocator)
                return E_POINTER;
            return CoCreateInstance(CLSID_MemoryAllocator, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(allocator));
        }

        virtual HRESULT STDMETHODCALLTYPE NotifyAllocator(IMemAllocator* allocator, BOOL) override
        {
            MutexLocker locker(m_sink.m_mutex);
            m_allocator = allocator;
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE GetAllocatorRequirements(ALLOCATOR_PROPERTIES*) override { return E_NOTIMPL; }

        virtual HRESULT STDMETHODCALLTYPE Receive(IMediaSample* sample) override
        {
            if (!sample)
                return E_POINTER;
            return m_sink.receive(*sample);
        }

        virtual HRESULT STDMETHODCALLTYPE ReceiveMultiple(IMediaSample** samples, long count, long* processed) override
        {
            if (!samples || !processed)
                return E_POINTER;
            for (*processed = 0; *processed < count; ++*processed) {
                if (auto result = Receive(samples[*processed]); result != S_OK)
                    return result;
            }
            return S_OK;
        }

        virtual HRESULT STDMETHODCALLTYPE ReceiveCanBlock() override { return S_FALSE; }

        AM_MEDIA_TYPE const& connected_type() const { return *m_connected_type; }

    private:
        FrameSink& m_sink;
        ComPtr<IPin> m_connected_pin;
        ComPtr<IMemAllocator> m_allocator;
        MediaType m_connected_type;
    };

    explicit FrameSink(NonnullRefPtr<CameraStreamListener> listener)
        : m_listener(move(listener))
        , m_input_pin(*this)
    {
    }

    ~FrameSink() = default;

    HRESULT change_state(FILTER_STATE state)
    {
        MutexLocker locker(m_mutex);
        if (m_state == State_Stopped && state != State_Stopped && m_listener && !take_format(m_input_pin.connected_type()))
            return VFW_E_NOT_CONNECTED;
        m_state = state;
        return S_OK;
    }

    bool take_format(AM_MEDIA_TYPE const& type)
    {
        m_format = picture_format_from(type);
        if (!m_format.has_value())
            return false;
        m_listener->format_decided(m_format->width, m_format->height, m_format->frame_rate);
        return true;
    }

    HRESULT receive(IMediaSample& sample)
    {
        MutexLocker locker(m_mutex);
        if (m_state == State_Stopped)
            return VFW_E_WRONG_STATE;
        if (!m_listener)
            return S_FALSE;

        AM_MEDIA_TYPE* changed_type = nullptr;
        if (sample.GetMediaType(&changed_type) == S_OK) {
            auto type = MediaType::adopt(changed_type);
            if (!take_format(*type)) {
                warnln("CameraServer: A camera changed to a format that cannot be used");
                m_listener->ended();
                return VFW_E_INVALIDMEDIATYPE;
            }
        }

        BYTE* data = nullptr;
        if (auto result = sample.GetPointer(&data); FAILED(result))
            return result;
        m_listener->frame_arrived({
            .format = m_format->pixel_format,
            .width = m_format->width,
            .height = m_format->height,
            .data = { data, static_cast<size_t>(max(sample.GetActualDataLength(), 0l)) },
            .bytes_per_row = m_format->bytes_per_row,
            .captured_at = MonotonicTime::now(),
        });
        return S_OK;
    }

    Atomic<ULONG> m_reference_count { 1 };
    Mutex m_mutex;
    RefPtr<CameraStreamListener> m_listener;
    FILTER_STATE m_state { State_Stopped };
    ComPtr<IReferenceClock> m_clock;
    IFilterGraph* m_graph { nullptr };
    wchar_t m_name[MAX_FILTER_NAME] {};
    Optional<PictureFormat> m_format;
    InputPin m_input_pin;
};

}

static ByteString name_of_moniker(IMoniker& moniker)
{
    LPOLESTR name = nullptr;
    if (FAILED(moniker.GetDisplayName(nullptr, nullptr, &name)))
        return {};
    ScopeGuard free_name { [&] { CoTaskMemFree(name); } };
    return byte_string_from_wide_string(name);
}

namespace {

struct SoftwareCamera {
    ByteString moniker_name;
    ComPtr<IMoniker> moniker;
};

}

static ErrorOr<Vector<SoftwareCamera>> enumerate_software_cameras()
{
    Vector<SoftwareCamera> cameras;
    if (!*s_device_enumerator)
        return cameras;

    ComPtr<IEnumMoniker> monikers;
    auto result = (*s_device_enumerator)->CreateClassEnumerator(CLSID_VideoInputDeviceCategory, &monikers, CDEF_DEVMON_FILTER);
    TRY_HR(result);
    if (result != S_OK)
        return cameras;
    ComPtr<IMoniker> moniker;
    while (monikers->Next(1, moniker.ReleaseAndGetAddressOf(), nullptr) == S_OK) {
        auto moniker_name = name_of_moniker(*moniker.Get());
        if (!moniker_name.is_empty())
            cameras.append({ .moniker_name = move(moniker_name), .moniker = moniker });
    }
    return cameras;
}

static ByteString label_of_moniker(IMoniker& moniker)
{
    ComPtr<IPropertyBag> properties;
    if (FAILED(moniker.BindToStorage(nullptr, nullptr, IID_PPV_ARGS(&properties))))
        return {};
    VARIANT label;
    VariantInit(&label);
    ScopeGuard clear_label { [&] { VariantClear(&label); } };
    if (FAILED(properties->Read(L"FriendlyName", &label, nullptr)) || label.vt != VT_BSTR)
        return {};
    return byte_string_from_wide_string(label.bstrVal);
}

ErrorOr<Vector<Camera::DeviceInfo>> direct_show_software_cameras()
{
    Vector<Camera::DeviceInfo> cameras;
    for (auto const& camera : TRY(enumerate_software_cameras())) {
        cameras.append(Camera::DeviceInfo {
            .dom_device_id = camera.moniker_name,
            .label = label_of_moniker(*camera.moniker.Get()),
            .group_id = {},
        });
    }
    return cameras;
}

static ErrorOr<ComPtr<IBaseFilter>> create_camera_filter(StringView moniker_name)
{
    for (auto const& camera : TRY(enumerate_software_cameras())) {
        if (camera.moniker_name != moniker_name)
            continue;
        ComPtr<IBaseFilter> filter;
        TRY_HR(camera.moniker->BindToObject(nullptr, nullptr, IID_PPV_ARGS(&filter)));
        return filter;
    }
    return Error::from_string_literal("No such camera");
}

static ErrorOr<ComPtr<IPin>> find_capture_pin(IBaseFilter& filter)
{
    ComPtr<IEnumPins> pins;
    TRY_HR(filter.EnumPins(&pins));
    ComPtr<IPin> pin;
    while (pins->Next(1, pin.ReleaseAndGetAddressOf(), nullptr) == S_OK) {
        PIN_DIRECTION direction = PINDIR_INPUT;
        if (SUCCEEDED(pin->QueryDirection(&direction)) && direction == PINDIR_OUTPUT)
            return pin;
    }
    return Error::from_string_literal("The camera has nothing that gives pictures");
}

static ErrorOr<Vector<MediaType>> configurable_media_types(IAMStreamConfig& configuration, Camera::StreamRequest const& request)
{
    int count = 0;
    int size = 0;
    TRY_HR(configuration.GetNumberOfCapabilities(&count, &size));
    if (size != sizeof(VIDEO_STREAM_CONFIG_CAPS))
        return Error::from_string_literal("The camera describes its pictures in a way that cannot be used");

    Vector<MediaType> types;
    for (int i = 0; i < count; ++i) {
        AM_MEDIA_TYPE* capability_type = nullptr;
        VIDEO_STREAM_CONFIG_CAPS capabilities {};
        if (configuration.GetStreamCaps(i, &capability_type, reinterpret_cast<BYTE*>(&capabilities)) != S_OK)
            continue;
        auto type = MediaType::adopt(capability_type);
        auto* frame_duration = frame_duration_in(*type);
        if (frame_duration && capabilities.MinFrameInterval > 0 && capabilities.MinFrameInterval <= capabilities.MaxFrameInterval) {
            auto wanted_duration = HUNDREDS_OF_NANOSECONDS_PER_SECOND / (request.frame_rate ? request.frame_rate : DEFAULT_FRAME_RATE);
            *frame_duration = clamp(wanted_duration, capabilities.MinFrameInterval, capabilities.MaxFrameInterval);
        }
        types.append(move(type));
    }
    return types;
}

static ErrorOr<Vector<MediaType>> fixed_media_types(IPin& pin)
{
    ComPtr<IEnumMediaTypes> enumerator;
    TRY_HR(pin.EnumMediaTypes(&enumerator));
    Vector<MediaType> types;
    AM_MEDIA_TYPE* type = nullptr;
    while (enumerator->Next(1, &type, nullptr) == S_OK)
        types.append(MediaType::adopt(type));
    return types;
}

static ErrorOr<MediaType> select_media_type(Vector<MediaType> types, Camera::StreamRequest const& request)
{
    Vector<CameraMode> modes;
    for (size_t i = 0; i < types.size(); ++i) {
        auto format = picture_format_from(*types[i]);
        if (!format.has_value())
            continue;
        modes.append({
            .width = format->width,
            .height = format->height,
            .frame_rate = format->frame_rate,
            .conversion_cost = format->pixel_format == PixelFormat::YUY2 ? ConversionCost::Low : ConversionCost::None,
            .index = static_cast<u32>(i),
        });
    }
    auto mode = select_camera_mode(modes, request);
    if (!mode.has_value())
        return Error::from_string_literal("The camera gives no pictures in a format that can be used");
    return move(types[mode->index]);
}

namespace {

class DirectShowStream final : public CameraStream {
public:
    virtual ~DirectShowStream() override
    {
        if (m_sink)
            m_sink->stop_listening();
        if (m_control)
            m_control->Stop();
        if (m_graph && m_camera_pin && m_sink) {
            m_graph->Disconnect(m_camera_pin.Get());
            m_graph->Disconnect(&m_sink->input_pin());
        }
        if (m_graph && m_sink)
            m_graph->RemoveFilter(m_sink.Get());
        if (m_graph && m_camera)
            m_graph->RemoveFilter(m_camera.Get());
    }

    ErrorOr<void> start(StringView moniker_name, Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> listener)
    {
        TRY_HR(CoCreateInstance(CLSID_FilterGraph, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&m_graph)));
        m_camera = TRY(create_camera_filter(moniker_name));
        TRY_HR(m_graph->AddFilter(m_camera.Get(), L"Camera"));
        m_camera_pin = TRY(find_capture_pin(*m_camera.Get()));
        m_sink = FrameSink::create(move(listener));
        TRY_HR(m_graph->AddFilter(m_sink.Get(), L"Frames"));

        ComPtr<IAMStreamConfig> configuration;
        (void)m_camera_pin.As(&configuration);
        auto types = configuration ? TRY(configurable_media_types(*configuration.Get(), request)) : TRY(fixed_media_types(*m_camera_pin.Get()));
        auto type = TRY(select_media_type(move(types), request));
        if (configuration)
            TRY_HR(configuration->SetFormat(&*type));
        TRY_HR(m_graph->ConnectDirect(m_camera_pin.Get(), &m_sink->input_pin(), &*type));

        TRY_HR(m_graph.As(&m_control));
        TRY_HR(m_control->Run());
        return {};
    }

private:
    ComPtr<IGraphBuilder> m_graph;
    ComPtr<IMediaControl> m_control;
    ComPtr<IBaseFilter> m_camera;
    ComPtr<IPin> m_camera_pin;
    ComPtr<FrameSink> m_sink;
};

}

ErrorOr<NonnullOwnPtr<CameraStream>> open_direct_show_camera(StringView moniker_name, Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> listener)
{
    auto stream = make<DirectShowStream>();
    TRY(stream->start(moniker_name, request, move(listener)));
    return stream;
}

}
