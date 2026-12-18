/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <AK/Utf16View.h>
#include <AudioServer/PlatformAudio.h>
#include <LibAudio/AudioDevices.h>
#include <LibCore/EventLoop.h>

#include <AK/Windows.h>
#include <initguid.h>
#include <mmdeviceapi.h>
#include <wrl/client.h>

#include <audioclient.h>
#include <functiondiscoverykeys_devpkey.h>

namespace Audio {

using Microsoft::WRL::ComPtr;

#define TRY_HR(expression)                                                        \
    ({                                                                            \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", HRESULT&& _temporary_hr = (expression)); \
        if (FAILED(_temporary_hr)) [[unlikely]]                                   \
            return Error::from_windows_error(_temporary_hr);                      \
    })

static ErrorOr<void> initialize_com_on_this_thread()
{
    static thread_local bool s_initialized = false;
    if (s_initialized)
        return {};
    auto result = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (FAILED(result) && result != RPC_E_CHANGED_MODE)
        return Error::from_windows_error(result);
    s_initialized = true;
    return {};
}

static ByteString byte_string_from_wide_string(wchar_t const* text)
{
    if (text == nullptr)
        return {};
    auto utf8 = Utf16View { reinterpret_cast<char16_t const*>(text), wcslen(text) }.to_utf8();
    if (utf8.is_error())
        return {};
    return utf8.value().to_byte_string();
}

static ByteString endpoint_id_of(IMMDevice& device)
{
    LPWSTR endpoint_id = nullptr;
    if (FAILED(device.GetId(&endpoint_id)))
        return {};
    ScopeGuard free_endpoint_id { [&] { CoTaskMemFree(endpoint_id); } };
    return byte_string_from_wide_string(endpoint_id);
}

static ByteString default_endpoint_id(IMMDeviceEnumerator& enumerator, EDataFlow flow)
{
    ComPtr<IMMDevice> device;
    if (FAILED(enumerator.GetDefaultAudioEndpoint(flow, eConsole, &device)))
        return {};
    return endpoint_id_of(*device.Get());
}

class PropertyValue {
    AK_MAKE_NONCOPYABLE(PropertyValue);
    AK_MAKE_NONMOVABLE(PropertyValue);

public:
    PropertyValue(IPropertyStore& store, PROPERTYKEY const& key)
    {
        PropVariantInit(&m_value);
        if (FAILED(store.GetValue(key, &m_value)))
            PropVariantInit(&m_value);
    }

    ~PropertyValue() { PropVariantClear(&m_value); }

    PROPVARIANT const& operator*() const { return m_value; }
    PROPVARIANT const* operator->() const { return &m_value; }

private:
    PROPVARIANT m_value;
};

static ByteString string_property(IPropertyStore& store, PROPERTYKEY const& key)
{
    PropertyValue value { store, key };
    if (value->vt != VT_LPWSTR)
        return {};
    return byte_string_from_wide_string(value->pwszVal);
}

static ByteString guid_property(IPropertyStore& store, PROPERTYKEY const& key)
{
    PropertyValue value { store, key };
    if (value->vt != VT_CLSID || value->puuid == nullptr)
        return {};
    wchar_t text[39];
    if (StringFromGUID2(*value->puuid, text, static_cast<int>(array_size(text))) == 0)
        return {};
    return byte_string_from_wide_string(text);
}

struct EndpointFormat {
    u32 sample_rate_hz { 0 };
    u32 channel_count { 0 };
};

static EndpointFormat endpoint_format(IPropertyStore& store)
{
    PropertyValue value { store, PKEY_AudioEngine_DeviceFormat };
    if (value->vt != VT_BLOB || value->blob.pBlobData == nullptr || value->blob.cbSize < sizeof(WAVEFORMATEX))
        return {};
    auto const& format = *reinterpret_cast<WAVEFORMATEX const*>(value->blob.pBlobData);
    return { .sample_rate_hz = format.nSamplesPerSec, .channel_count = format.nChannels };
}

static ErrorOr<Vector<AudioDeviceInfo>> enumerate_endpoints(IMMDeviceEnumerator& enumerator, EDataFlow flow)
{
    auto dom_device_id_prefix = flow == eCapture ? "wasapi:input:"sv : "wasapi:output:"sv;
    auto default_id = default_endpoint_id(enumerator, flow);

    ComPtr<IMMDeviceCollection> collection;
    TRY_HR(enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE, &collection));
    UINT count = 0;
    TRY_HR(collection->GetCount(&count));

    Vector<AudioDeviceInfo> devices;
    for (UINT index = 0; index < count; ++index) {
        ComPtr<IMMDevice> device;
        if (FAILED(collection->Item(index, &device)))
            continue;
        auto endpoint_id = endpoint_id_of(*device.Get());
        if (endpoint_id.is_empty())
            continue;
        ComPtr<IPropertyStore> properties;
        if (FAILED(device->OpenPropertyStore(STGM_READ, &properties)))
            continue;

        auto label = string_property(*properties.Get(), PKEY_Device_FriendlyName);
        if (label.is_empty())
            label = endpoint_id;
        auto format = endpoint_format(*properties.Get());
        devices.append({
            .dom_device_id = ByteString::formatted("{}{}", dom_device_id_prefix, endpoint_id),
            .label = move(label),
            .group_id = guid_property(*properties.Get(), PKEY_Device_ContainerId),
            .sample_rate_hz = format.sample_rate_hz,
            .channel_count = format.channel_count,
            .is_default = endpoint_id == default_id,
        });
    }
    return devices;
}

static ErrorOr<AudioDeviceEnumeration> enumerate_wasapi_devices(IMMDeviceEnumerator& enumerator)
{
    AudioDeviceEnumeration enumeration;
    enumeration.inputs = TRY(enumerate_endpoints(enumerator, eCapture));
    enumeration.outputs = TRY(enumerate_endpoints(enumerator, eRender));
    return enumeration;
}

static ErrorOr<ComPtr<IMMDeviceEnumerator>> create_device_enumerator()
{
    TRY(initialize_com_on_this_thread());
    ComPtr<IMMDeviceEnumerator> enumerator;
    TRY_HR(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&enumerator)));
    return enumerator;
}

static void schedule_device_report();

class EndpointNotificationClient final : public IMMNotificationClient {
public:
    virtual ULONG STDMETHODCALLTYPE AddRef() override { return 1; }
    virtual ULONG STDMETHODCALLTYPE Release() override { return 1; }

    virtual HRESULT STDMETHODCALLTYPE QueryInterface(REFIID interface_id, void** object) override
    {
        if (interface_id == __uuidof(IUnknown) || interface_id == __uuidof(IMMNotificationClient)) {
            *object = static_cast<IMMNotificationClient*>(this);
            return S_OK;
        }
        *object = nullptr;
        return E_NOINTERFACE;
    }

    virtual HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override
    {
        schedule_device_report();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override
    {
        schedule_device_report();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override
    {
        schedule_device_report();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE OnDefaultDeviceChanged(EDataFlow, ERole role, LPCWSTR) override
    {
        if (role == eConsole)
            schedule_device_report();
        return S_OK;
    }

    virtual HRESULT STDMETHODCALLTYPE OnPropertyValueChanged(LPCWSTR, PROPERTYKEY const key) override
    {
        if (IsEqualPropertyKey(key, PKEY_Device_FriendlyName) || IsEqualPropertyKey(key, PKEY_AudioEngine_DeviceFormat))
            schedule_device_report();
        return S_OK;
    }
};

struct AudioDeviceWatch {
    Atomic<Core::EventLoop*> event_loop { nullptr };
    AudioDeviceListCallback on_device_list;
    ComPtr<IMMDeviceEnumerator> enumerator;
    EndpointNotificationClient notification_client;
    bool is_subscribed_to_changes { false };
    Atomic<bool> report_is_scheduled { false };
};

static NeverDestroyed<AudioDeviceWatch> s_audio_device_watch;

static void report_devices()
{
    s_audio_device_watch->on_device_list(enumerate_wasapi_devices(*s_audio_device_watch->enumerator.Get()));
}

static void schedule_device_report()
{
    auto* event_loop = s_audio_device_watch->event_loop.load();
    if (event_loop == nullptr)
        return;
    if (s_audio_device_watch->report_is_scheduled.exchange(true))
        return;
    event_loop->deferred_invoke([] {
        s_audio_device_watch->report_is_scheduled.store(false);
        report_devices();
    });
}

static ErrorOr<void> ensure_device_enumerator()
{
    if (!s_audio_device_watch->enumerator)
        s_audio_device_watch->enumerator = TRY(create_device_enumerator());
    return {};
}

ErrorOr<void> subscribe_to_platform_audio_device_changes()
{
    if (s_audio_device_watch->is_subscribed_to_changes)
        return {};
    TRY(ensure_device_enumerator());
    TRY_HR(s_audio_device_watch->enumerator->RegisterEndpointNotificationCallback(&s_audio_device_watch->notification_client));
    s_audio_device_watch->is_subscribed_to_changes = true;
    return {};
}

void watch_platform_audio_devices(AudioDeviceListCallback on_device_list)
{
    if (auto result = ensure_device_enumerator(); result.is_error()) {
        on_device_list(result.release_error());
        return;
    }

    if (!Core::EventLoop::is_running()) {
        on_device_list(enumerate_wasapi_devices(*s_audio_device_watch->enumerator.Get()));
        return;
    }

    VERIFY(s_audio_device_watch->event_loop.load() == nullptr);
    s_audio_device_watch->on_device_list = move(on_device_list);
    s_audio_device_watch->event_loop.store(&Core::EventLoop::current());

    if (auto result = subscribe_to_platform_audio_device_changes(); result.is_error())
        warnln("Unable to watch audio devices for changes: {}", result.error());
    report_devices();
}

}
