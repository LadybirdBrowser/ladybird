/*
 * Copyright (c) 2025, Ryszard Goc <ryszardgoc@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Error.h>
#include <AK/FixedArray.h>
#include <AK/Format.h>
#include <AK/Math.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Platform.h>
#include <AK/Queue.h>
#include <AK/RefPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AudioServer/PlatformAudio.h>
#include <AudioServer/PlaybackStreamWasapi.h>
#include <LibAudio/ChannelMap.h>
#include <LibAudio/SampleSpecification.h>
#include <LibAudio/WindowsChannelMask.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibCore/ThreadedPromise.h>
#include <LibThreading/Thread.h>

#include <AK/Windows.h>
#include <audioclient.h>
#include <avrt.h>
#include <timeapi.h>

#include <initguid.h>
#include <mmdeviceapi.h>

// NOTE: Not using the newer winrt that supersedes wrl as that uses exceptions for error handling
#include <wrl/client.h>
#include <wrl/implements.h>

namespace Audio {

using namespace Microsoft::WRL;

#define MUST_HR(expression)                                                                \
    ({                                                                                     \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", HRESULT&& _temporary_hr = (expression));          \
        if (FAILED(_temporary_hr)) [[unlikely]] {                                          \
            dbgln("Expression failed with: {}", Error::from_windows_error(_temporary_hr)); \
            VERIFY_NOT_REACHED();                                                          \
        }                                                                                  \
    })

// GUID for the playback session. That way all render streams have a single volume slider in the OS interface
constexpr GUID PlaybackSessionGUID = { // 22f2ca89-210a-492c-a0aa-f25b1d2f33a1
    0x22f2ca89,
    0x210a,
    0x492c,
    { 0xa0, 0xaa, 0xf2, 0x5b, 0x1d, 0x2f, 0x33, 0xa1 }
};

struct TaskPlay {
    NonnullRefPtr<Core::ThreadedPromise<void>> promise;
};

struct TaskDrainAndSuspend {
    NonnullRefPtr<Core::ThreadedPromise<void>> promise;
};

struct TaskDiscardAndSuspend {
    NonnullRefPtr<Core::ThreadedPromise<void>> promise;
};

struct TaskResumeFromUnderrun { };

class ComUninitializer {
public:
    ~ComUninitializer()
    {
        if (initialized)
            CoUninitialize();
    }
    bool initialized = false;
};

static thread_local ComUninitializer s_com_uninitializer {};

struct PlaybackStreamWASAPI::AudioState : public AtomicRefCounted<PlaybackStreamWASAPI::AudioState> {
    AudioState();
    ~AudioState();

    ComPtr<IAudioClient> audio_client;
    ComPtr<IAudioRenderClient> render_client;
    ComPtr<IAudioStreamVolume> audio_stream_volume;

    WAVEFORMATEXTENSIBLE wave_format;
    UINT32 buffer_frame_count;
    REFERENCE_TIME stream_latency = 0;
    HANDLE buffer_event = 0;

    PlaybackStreamWASAPI::AudioDataRequestCallback data_request_callback;

    Mutex task_queue_mutex;
    Queue<Variant<TaskPlay, TaskDrainAndSuspend, TaskDiscardAndSuspend, TaskResumeFromUnderrun>> task_queue;
    // FIXME: Create a owning handle type to be shared in the codebase
    HANDLE task_event = 0;

    enum class Paused : u8 {
        No,
        Explicit,
        Underrun,
    };
    Atomic<Paused> paused = Paused::Explicit;
    bool drain_and_suspend = false;
    Atomic<bool> exit_requested = false;

    static int render_thread_loop(AudioState& state);
    static ErrorOr<void> render_until_exit_requested(AudioState& state);
    static ErrorOr<void> drain_buffer_and_stop(AudioState& state);
    void output_lost();
    RefPtr<Core::ThreadedPromise<void>> resume_promise;
    RefPtr<Core::ThreadedPromise<void>> suspend_promise;

    Vector<float, ChannelMap::capacity()> channel_volumes;

    Core::EventLoop& control_loop { Core::EventLoop::current() };
    // Only touched on the control loop's thread.
    Function<void()> on_output_lost;
};

PlaybackStreamWASAPI::AudioState::AudioState()
{
    task_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    VERIFY(task_event);
}

PlaybackStreamWASAPI::AudioState::~AudioState()
{
    if (buffer_event)
        CloseHandle(buffer_event);
    if (task_event)
        CloseHandle(task_event);
}

void PlaybackStreamWASAPI::AudioState::output_lost()
{
    {
        // The callbacks of a task's promise may hold the stream, which holds this state.
        MutexLocker locker(task_queue_mutex);
        task_queue.clear();
    }
    if (auto callback = move(on_output_lost))
        callback();
}

PlaybackStreamWASAPI::PlaybackStreamWASAPI(NonnullRefPtr<AudioState> state)
    : m_state(move(state))
{
}

PlaybackStreamWASAPI::~PlaybackStreamWASAPI()
{
    m_state->exit_requested.store(true, MemoryOrder::memory_order_release);
    // Poke the event to wake the thread up from wait
    VERIFY(m_state->buffer_event != NULL);
    SetEvent(m_state->buffer_event);
}

NonnullRefPtr<PlaybackStream::CreatePromise> create_platform_playback_stream(OutputState initial_output_state, u32 target_latency_ms, PlaybackStream::AudioDataRequestCallback data_callback)
{
    return PlaybackStreamWASAPI::create(initial_output_state, target_latency_ms, move(data_callback));
}

static void print_audio_format(WAVEFORMATEXTENSIBLE& format)
{
    VERIFY(format.Format.wFormatTag == WAVE_FORMAT_EXTENSIBLE);
    dbgln("wFormatTag: {:x}\n"
          "nChannels: {}\n"
          "nSamplesPerSec: {}\n"
          "nAvgBytesPerSec: {}\n"
          "nBlockAlign: {}\n"
          "wBitsPerSample: {}\n"
          "cbSize: {}\n"
          "Samples.wValidBitsPerSample: {}\n"
          "dwChannelMask: {:b}\n"
          "SubFormat: {}",
        format.Format.wFormatTag,
        format.Format.nChannels,
        format.Format.nSamplesPerSec,
        format.Format.nAvgBytesPerSec,
        format.Format.nBlockAlign,
        format.Format.wBitsPerSample,
        format.Format.cbSize,
        format.Samples.wValidBitsPerSample,
        format.dwChannelMask,
        Span<u8> { reinterpret_cast<char*>(&format.SubFormat), 16 });
}

class ActivationCompletionHandler final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, FtmBase, IActivateAudioInterfaceCompletionHandler> {
public:
    ActivationCompletionHandler() { VERIFY(m_completed_event); }
    virtual ~ActivationCompletionHandler() override { CloseHandle(m_completed_event); }

    void wait_for_completion() { VERIFY(WaitForSingleObject(m_completed_event, INFINITE) == WAIT_OBJECT_0); }

    virtual HRESULT STDMETHODCALLTYPE ActivateCompleted(IActivateAudioInterfaceAsyncOperation*) override
    {
        SetEvent(m_completed_event);
        return S_OK;
    }

private:
    HANDLE m_completed_event { CreateEvent(nullptr, TRUE, FALSE, nullptr) };
};

// https://learn.microsoft.com/en-us/windows/win32/coreaudio/automatic-stream-routing
static HRESULT activate_audio_client_following_default_device(ComPtr<IAudioClient>& audio_client)
{
    wchar_t device_interface[39];
    VERIFY(StringFromGUID2(DEVINTERFACE_AUDIO_RENDER, device_interface, array_size(device_interface)) != 0);

    auto completion_handler = Make<ActivationCompletionHandler>();
    ComPtr<IActivateAudioInterfaceAsyncOperation> operation;
    if (auto result = ActivateAudioInterfaceAsync(device_interface, __uuidof(IAudioClient), nullptr, completion_handler.Get(), &operation); FAILED(result))
        return result;
    completion_handler->wait_for_completion();

    HRESULT activation_result = E_FAIL;
    ComPtr<IUnknown> activated_interface;
    if (auto result = operation->GetActivateResult(&activation_result, &activated_interface); FAILED(result))
        return result;
    if (FAILED(activation_result))
        return activation_result;
    return activated_interface.As(&audio_client);
}

NonnullRefPtr<PlaybackStream::CreatePromise> PlaybackStreamWASAPI::create(OutputState initial_output_state, u32, AudioDataRequestCallback&& data_request_callback)
{
    auto promise = CreatePromise::construct();

#define TRY_HR(expression)                                                        \
    ({                                                                            \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", HRESULT&& _temporary_hr = (expression)); \
        if (FAILED(_temporary_hr)) [[unlikely]] {                                 \
            promise->reject(Error::from_windows_error(_temporary_hr));            \
            return promise;                                                       \
        }                                                                         \
    })

    HRESULT hr;
    if (!s_com_uninitializer.initialized) {
        TRY_HR(CoInitializeEx(NULL, COINIT_MULTITHREADED));
        s_com_uninitializer.initialized = true;
    }

    auto state = make_ref_counted<PlaybackStreamWASAPI::AudioState>();

    TRY_HR(activate_audio_client_following_default_device(state->audio_client));

    state->data_request_callback = move(data_request_callback);

    WAVEFORMATEXTENSIBLE* device_format = nullptr;
    TRY_HR(state->audio_client->GetMixFormat(reinterpret_cast<WAVEFORMATEX**>(&device_format)));
    ScopeGuard free_mix_format = [&device_format] { CoTaskMemFree(device_format); };

    dbgln_if(AUDIO_DEBUG, "PlaybackStreamWASAPI: Mixing engine audio format:\n");
    if (AUDIO_DEBUG)
        print_audio_format(*device_format);

    VERIFY(device_format->Format.wFormatTag == WAVE_FORMAT_EXTENSIBLE);
    VERIFY(device_format->Format.nChannels <= ChannelMap::capacity());
    VERIFY(popcount(device_format->dwChannelMask) == device_format->Format.nChannels);
    auto channels = device_format->Format.nChannels;

    // Set up a 32bit float pcm stream with whatever sample rate and channels we were given.

    auto block_align = channels * sizeof(float);
    state->wave_format.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
    state->wave_format.Format.nChannels = channels;
    state->wave_format.Format.nSamplesPerSec = device_format->Format.nSamplesPerSec;
    state->wave_format.Format.nAvgBytesPerSec = device_format->Format.nSamplesPerSec * block_align;
    state->wave_format.Format.nBlockAlign = block_align;
    state->wave_format.Format.wBitsPerSample = 32;
    state->wave_format.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
    state->wave_format.Samples.wValidBitsPerSample = 32;
    state->wave_format.dwChannelMask = device_format->dwChannelMask;
    state->wave_format.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

    state->channel_volumes.resize(channels);

    WAVEFORMATEXTENSIBLE* closest_match;
    hr = state->audio_client->IsFormatSupported(AUDCLNT_SHAREMODE_SHARED, &state->wave_format.Format, reinterpret_cast<WAVEFORMATEX**>(&closest_match));
    if (FAILED(hr)) {
        promise->reject(Error::from_windows_error(hr));
        return promise;
    }
    if (hr == S_FALSE) {
        dbgln("Audio format not supported. Current format:\n");
        print_audio_format(state->wave_format);
        dbgln("Closest supported audio format:\n");
        print_audio_format(*closest_match);
        CoTaskMemFree(closest_match);
        VERIFY_NOT_REACHED();
    }
    // TODO: check the actual format of the engine and use it if possible to reduce overhead
    DWORD stream_flags
        = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | AUDCLNT_STREAMFLAGS_NOPERSIST;
    // For event driven buffering we can't specify the buffer duration.
    TRY_HR(state->audio_client->Initialize(AUDCLNT_SHAREMODE_SHARED, stream_flags, 0, 0, &state->wave_format.Format, &PlaybackSessionGUID));
    TRY_HR(state->audio_client->GetBufferSize(&state->buffer_frame_count));
    TRY_HR(state->audio_client->GetStreamLatency(&state->stream_latency));
    TRY_HR(state->audio_client->GetService(IID_PPV_ARGS(&state->render_client)));
    TRY_HR(state->audio_client->GetService(IID_PPV_ARGS(&state->audio_stream_volume)));

    state->buffer_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    if (!state->buffer_event) {
        promise->reject(Error::from_windows_error(hr));
        return promise;
    }

    TRY_HR(state->audio_client->SetEventHandle(state->buffer_event));

    if (initial_output_state == OutputState::Playing)
        state->paused = AudioState::Paused::No;

    auto audio_thread = Threading::Thread::construct("Audio Render"sv, [state] {
        return AudioState::render_thread_loop(*state);
    });

    if (initial_output_state == OutputState::Playing)
        TRY_HR(state->audio_client->Start());

    audio_thread->start();
    audio_thread->detach();

    auto stream = adopt_ref(*new PlaybackStreamWASAPI(move(state)));
    promise->resolve(stream);
    return promise;

#undef TRY_HR
}

SampleSpecification PlaybackStreamWASAPI::sample_specification() const
{
    auto channel_map = MUST(windows_channel_mask_to_channel_map(m_state->wave_format.dwChannelMask));
    return SampleSpecification { m_state->wave_format.Format.nSamplesPerSec, channel_map };
}

#define TRY_HR(expression)                                                        \
    ({                                                                            \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", HRESULT&& _temporary_hr = (expression)); \
        if (FAILED(_temporary_hr)) [[unlikely]]                                   \
            return Error::from_windows_error(_temporary_hr);                      \
    })

ErrorOr<void> PlaybackStreamWASAPI::AudioState::drain_buffer_and_stop(PlaybackStreamWASAPI::AudioState& state)
{
    u32 padding;
    TRY_HR(state.audio_client->GetCurrentPadding(&padding));
    if (padding > 0) {
        u32 ms_to_sleep = padding * 1'000ull / state.wave_format.Format.nSamplesPerSec;
        if (ms_to_sleep > 0) {
            Sleep(ms_to_sleep - 1);
            TRY_HR(state.audio_client->GetCurrentPadding(&padding));
        }
        if (padding == 0)
            dbgln_if(AUDIO_DEBUG, "------- PlaybackStreamWASAPI: overslept draining buffer --------");
        while (padding > 0) {
            AK::atomic_pause();
            TRY_HR(state.audio_client->GetCurrentPadding(&padding));
        }
    }

    TRY_HR(state.audio_client->Stop());
    return {};
}

int PlaybackStreamWASAPI::AudioState::render_thread_loop(PlaybackStreamWASAPI::AudioState& state)
{
    MUST_HR(CoInitializeEx(nullptr, COINIT_MULTITHREADED));

    ScopeGuard uninitialize_com = [] { CoUninitialize(); };

    VERIFY(timeBeginPeriod(1) == TIMERR_NOERROR);
    DWORD task_index = 0;
    HANDLE task_handle = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task_index);
    ScopeGuard revert_thread_priority = [&task_handle] { AvRevertMmThreadCharacteristics(task_handle); };

    if (auto result = render_until_exit_requested(state); result.is_error()) {
        dbgln("PlaybackStreamWASAPI: Rendering stopped: {}", result.error());
        state.control_loop.deferred_invoke([state = NonnullRefPtr(state)] { state->output_lost(); });
    }

    VERIFY(timeEndPeriod(1) == TIMERR_NOERROR);

    return 0;
}

ErrorOr<void> PlaybackStreamWASAPI::AudioState::render_until_exit_requested(PlaybackStreamWASAPI::AudioState& state)
{
    WORD block_align = state.wave_format.Format.nBlockAlign;

    while (!state.exit_requested.load(MemoryOrder::memory_order_acquire)) {
        Array handles = { state.task_event, state.buffer_event };
        DWORD result = WaitForMultipleObjects(handles.size(), handles.data(), FALSE, INFINITE);
        switch (result) {
        case WAIT_OBJECT_0: {
            {
                MutexLocker locker(state.task_queue_mutex);
                while (!state.task_queue.is_empty()) {
                    auto task = state.task_queue.dequeue();
                    TRY(task.visit(
                        [&state](TaskPlay const& task) -> ErrorOr<void> {
                            HRESULT hr = state.audio_client->Start();
                            if (hr == AUDCLNT_E_NOT_STOPPED)
                                dbgln_if(AUDIO_DEBUG, "PlaybackStreamWASAPI: Trying to start an already running stream.");
                            else
                                TRY_HR(move(hr));
                            task.promise->resolve();
                            state.paused = Paused::No;
                            return {};
                        },
                        [&state](TaskDrainAndSuspend const& task) -> ErrorOr<void> {
                            state.paused = Paused::Explicit;
                            TRY(drain_buffer_and_stop(state));
                            task.promise->resolve();
                            return {};
                        },
                        [&state](TaskDiscardAndSuspend const& task) -> ErrorOr<void> {
                            state.paused = Paused::Explicit;
                            TRY_HR(state.audio_client->Stop());
                            TRY_HR(state.audio_client->Reset());
                            task.promise->resolve();
                            return {};
                        },
                        [&state](TaskResumeFromUnderrun const&) -> ErrorOr<void> {
                            if (state.paused != Paused::Underrun)
                                return {};
                            TRY_HR(state.audio_client->Start());
                            state.paused.store(Paused::No);
                            return {};
                        }));
                }
            }
            DWORD res = WaitForSingleObject(handles[1], 0);
            // Both the task event and buffer event were signaled
            if (res == WAIT_OBJECT_0)
                break;
            // The buffer event wasn't signaled, so we skip the iteration
            if (res == WAIT_TIMEOUT)
                continue;
            // Unless the wait errors we should never hit this
            VERIFY_NOT_REACHED();
        }
        case WAIT_OBJECT_0 + 1:
            break;
        default:
            VERIFY_NOT_REACHED();
        }

        // We check that after the wait we weren't asked to exit.
        if (state.exit_requested.load(MemoryOrder::memory_order_acquire)) [[unlikely]]
            break;

        if (state.paused != Paused::No)
            continue;

        u32 padding = 0;
        TRY_HR(state.audio_client->GetCurrentPadding(&padding));

        u32 frames_available = state.buffer_frame_count - padding;
        if (frames_available == 0) [[unlikely]]
            continue;
        auto buffer_starts_playing_at = MonotonicTime::now() + AK::Duration::from_time_units(padding, 1, state.wave_format.Format.nSamplesPerSec) + AK::Duration::from_nanoseconds(static_cast<i64>(state.stream_latency) * 100);

        BYTE* buffer;
        TRY_HR(state.render_client->GetBuffer(frames_available, &buffer));

        u32 buffer_size = frames_available * block_align;
        auto output_buffer = Bytes(buffer, buffer_size).reinterpret<float>();
        auto floats_written = state.data_request_callback(output_buffer, buffer_starts_playing_at);
        if (floats_written.is_empty()) [[unlikely]] {
            TRY_HR(state.render_client->ReleaseBuffer(0, AUDCLNT_BUFFERFLAGS_SILENT));
            state.paused = Paused::Underrun;
            TRY(drain_buffer_and_stop(state));
        } else {
            frames_available = floats_written.size() / state.wave_format.Format.nChannels;
            TRY_HR(state.render_client->ReleaseBuffer(frames_available, 0));
        }
    }

    return {};
}

#undef TRY_HR

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamWASAPI::resume()
{
    auto promise = Core::ThreadedPromise<void>::create();
    TaskPlay task = { .promise = promise };

    m_state->task_queue_mutex.lock();
    m_state->task_queue.enqueue(move(task));
    SetEvent(m_state->task_event);
    m_state->task_queue_mutex.unlock();

    return promise;
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamWASAPI::drain_buffer_and_suspend()
{
    auto promise = Core::ThreadedPromise<void>::create();
    TaskDrainAndSuspend task = { .promise = promise };

    m_state->task_queue_mutex.lock();
    m_state->task_queue.enqueue(move(task));
    SetEvent(m_state->task_event);
    m_state->task_queue_mutex.unlock();

    return promise;
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamWASAPI::discard_buffer_and_suspend()
{
    auto promise = Core::ThreadedPromise<void>::create();
    TaskDiscardAndSuspend task = { .promise = promise };

    m_state->task_queue_mutex.lock();
    m_state->task_queue.enqueue(move(task));
    SetEvent(m_state->task_event);
    m_state->task_queue_mutex.unlock();

    return promise;
}

void PlaybackStreamWASAPI::set_on_output_lost(Function<void()> on_output_lost)
{
    m_state->on_output_lost = move(on_output_lost);
}

void PlaybackStreamWASAPI::notify_data_available()
{
    if (m_state->paused != AudioState::Paused::Underrun)
        return;

    m_state->task_queue_mutex.lock();
    m_state->task_queue.enqueue(TaskResumeFromUnderrun {});
    SetEvent(m_state->task_event);
    m_state->task_queue_mutex.unlock();
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamWASAPI::set_volume(double volume)
{
    HRESULT hr;
    auto promise = Core::ThreadedPromise<void>::create();
    if (!s_com_uninitializer.initialized) [[unlikely]] {
        hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (FAILED(hr)) [[unlikely]] {
            promise->reject(Error::from_windows_error(hr));
            return promise;
        }
        s_com_uninitializer.initialized = true;
    }

    float clamped_volume = static_cast<float>(clamp(volume, 0.0, 1.0));

    m_state->channel_volumes.fill(clamped_volume);

    hr = m_state->audio_stream_volume->SetAllVolumes(m_state->channel_volumes.size(), m_state->channel_volumes.data());
    if (FAILED(hr)) [[unlikely]] {
        promise->reject(Error::from_windows_error(hr));
    } else [[likely]] {
        promise->resolve();
    }
    return promise;
}

}
