/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <AudioServer/PlatformAudio.h>
#include <LibAudio/RecordStream.h>
#include <LibThreading/Thread.h>

#include <AK/Windows.h>
#include <audioclient.h>
#include <avrt.h>
#include <ksmedia.h>
#include <mmdeviceapi.h>
#include <wrl/client.h>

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

static bool is_active_capture_endpoint(IMMDevice& device)
{
    DWORD state = 0;
    if (FAILED(device.GetState(&state)) || state != DEVICE_STATE_ACTIVE)
        return false;
    ComPtr<IMMEndpoint> endpoint;
    EDataFlow flow = eRender;
    if (FAILED(device.QueryInterface(IID_PPV_ARGS(&endpoint))) || FAILED(endpoint->GetDataFlow(&flow)))
        return false;
    return flow == eCapture;
}

static ErrorOr<ComPtr<IMMDevice>> find_input_device(IMMDeviceEnumerator& enumerator, StringView device_id)
{
    constexpr auto wasapi_input_prefix = "wasapi:input:"sv;
    if (device_id.starts_with(wasapi_input_prefix)) {
        auto endpoint_id = TRY(to_wide_string(device_id.substring_view(wasapi_input_prefix.length())));
        ComPtr<IMMDevice> device;
        if (SUCCEEDED(enumerator.GetDevice(endpoint_id.data(), &device)) && is_active_capture_endpoint(*device.Get()))
            return device;
    }

    ComPtr<IMMDevice> device;
    TRY_HR(enumerator.GetDefaultAudioEndpoint(eCapture, eConsole, &device));
    return device;
}

static MonotonicTime monotonic_time_at_performance_counter_position(u64 position_in_hundreds_of_nanoseconds)
{
    auto now = MonotonicTime::now();
    LARGE_INTEGER counter {};
    LARGE_INTEGER frequency {};
    QueryPerformanceCounter(&counter);
    QueryPerformanceFrequency(&frequency);
    auto counter_now = AK::Duration::from_time_units(counter.QuadPart, 1, static_cast<u32>(frequency.QuadPart));
    auto position = AK::Duration::from_nanoseconds(static_cast<i64>(position_in_hundreds_of_nanoseconds) * 100);
    return now - (counter_now - position);
}

class RecordStreamWasapi final : public RecordStream {
public:
    static ErrorOr<NonnullRefPtr<RecordStreamWasapi>> create(SampleSpecification const& requested_specification, StringView device_id, RecordCallback callback)
    {
        auto stream = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) RecordStreamWasapi(move(callback))));
        TRY(stream->initialize(requested_specification, device_id));
        return stream;
    }

    virtual ~RecordStreamWasapi() override
    {
        if (m_capture_thread) {
            SetEvent(m_stop_event);
            (void)m_capture_thread->join();
        }
        if (m_audio_client)
            m_audio_client->Stop();
        if (m_buffer_event)
            CloseHandle(m_buffer_event);
        if (m_stop_event)
            CloseHandle(m_stop_event);
    }

    virtual SampleSpecification const& sample_specification() const override { return m_specification; }

private:
    explicit RecordStreamWasapi(RecordCallback callback)
        : m_callback(move(callback))
    {
    }

    ErrorOr<void> initialize(SampleSpecification const& requested_specification, StringView device_id)
    {
        TRY(initialize_com_on_this_thread());

        ComPtr<IMMDeviceEnumerator> enumerator;
        TRY_HR(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&enumerator)));
        auto device = TRY(find_input_device(*enumerator.Get(), device_id));
        TRY_HR(device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, &m_audio_client));

        u32 channel_count = clamp(requested_specification.channel_count(), u8 { 1 }, u8 { 2 });
        m_specification = SampleSpecification(requested_specification.sample_rate(), channel_count == 1 ? ChannelMap::mono() : ChannelMap::stereo());

        WAVEFORMATEXTENSIBLE format {};
        auto block_align = channel_count * sizeof(float);
        format.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
        format.Format.nChannels = static_cast<WORD>(channel_count);
        format.Format.nSamplesPerSec = m_specification.sample_rate();
        format.Format.nAvgBytesPerSec = static_cast<DWORD>(m_specification.sample_rate() * block_align);
        format.Format.nBlockAlign = static_cast<WORD>(block_align);
        format.Format.wBitsPerSample = 32;
        format.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
        format.Samples.wValidBitsPerSample = 32;
        format.dwChannelMask = channel_count == 1 ? KSAUDIO_SPEAKER_MONO : KSAUDIO_SPEAKER_STEREO;
        format.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

        DWORD stream_flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | AUDCLNT_STREAMFLAGS_NOPERSIST;
        TRY_HR(m_audio_client->Initialize(AUDCLNT_SHAREMODE_SHARED, stream_flags, 0, 0, &format.Format, nullptr));
        TRY_HR(m_audio_client->GetService(IID_PPV_ARGS(&m_capture_client)));

        m_buffer_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (m_buffer_event == nullptr)
            return Error::from_windows_error();
        m_stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (m_stop_event == nullptr)
            return Error::from_windows_error();
        TRY_HR(m_audio_client->SetEventHandle(m_buffer_event));

        auto capture_thread = TRY(Threading::Thread::try_create("Audio Capture"sv, [this] {
            capture_until_stopped();
            return 0;
        }));
        TRY_HR(m_audio_client->Start());
        capture_thread->start();
        m_capture_thread = move(capture_thread);
        return {};
    }

    void capture_until_stopped()
    {
        if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED)))
            return;
        ScopeGuard uninitialize_com { [] { CoUninitialize(); } };

        DWORD task_index = 0;
        HANDLE task_handle = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task_index);
        ScopeGuard revert_thread_characteristics { [&] {
            if (task_handle != nullptr)
                AvRevertMmThreadCharacteristics(task_handle);
        } };

        Array handles { m_stop_event, m_buffer_event };
        while (true) {
            auto result = WaitForMultipleObjects(handles.size(), handles.data(), FALSE, INFINITE);
            if (result != WAIT_OBJECT_0 + 1)
                return;
            if (auto delivered = deliver_available_packets(); delivered.is_error()) {
                dbgln("Audio capture stopped: {}", delivered.error());
                return;
            }
        }
    }

    ErrorOr<void> deliver_available_packets()
    {
        auto channel_count = m_specification.channel_count();
        while (true) {
            UINT32 packet_frame_count = 0;
            TRY_HR(m_capture_client->GetNextPacketSize(&packet_frame_count));
            if (packet_frame_count == 0)
                return {};

            BYTE* data = nullptr;
            UINT32 frame_count = 0;
            DWORD flags = 0;
            UINT64 position_in_hundreds_of_nanoseconds = 0;
            TRY_HR(m_capture_client->GetBuffer(&data, &frame_count, &flags, nullptr, &position_in_hundreds_of_nanoseconds));
            ScopeGuard release_buffer { [&] { m_capture_client->ReleaseBuffer(frame_count); } };
            if (frame_count == 0)
                continue;

            auto captured_at = (flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR)
                ? MonotonicTime::now() - AK::Duration::from_time_units(frame_count, 1, m_specification.sample_rate())
                : monotonic_time_at_performance_counter_position(position_in_hundreds_of_nanoseconds);

            auto sample_count = static_cast<size_t>(frame_count) * channel_count;
            ReadonlyBytes samples { data, sample_count * sizeof(float) };
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT) {
                if (m_silence.size() < sample_count)
                    m_silence.resize(sample_count);
                samples = ReadonlyBytes { m_silence.data(), sample_count * sizeof(float) };
            }
            m_callback(samples, m_specification, captured_at);
        }
    }

    RecordCallback m_callback;
    SampleSpecification m_specification;

    ComPtr<IAudioClient> m_audio_client;
    ComPtr<IAudioCaptureClient> m_capture_client;
    HANDLE m_buffer_event { nullptr };
    HANDLE m_stop_event { nullptr };
    RefPtr<Threading::Thread> m_capture_thread;

    Vector<float> m_silence;
};

NonnullRefPtr<RecordStream::CreatePromise> create_platform_record_stream(SampleSpecification const& specification, u32, StringView device_id, RecordStream::RecordCallback callback)
{
    auto stream_or_error = RecordStreamWasapi::create(specification, device_id, move(callback));
    if (stream_or_error.is_error())
        return RecordStream::CreatePromise::rejected(stream_or_error.release_error());
    NonnullRefPtr<RecordStream> stream = stream_or_error.release_value();
    return RecordStream::CreatePromise::resolved(move(stream));
}

}
