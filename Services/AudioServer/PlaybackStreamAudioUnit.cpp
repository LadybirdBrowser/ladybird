/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AK/Mutex.h>
#include <AK/SourceLocation.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <AudioServer/PlatformAudio.h>
#include <AudioServer/PlaybackStreamAudioUnit.h>
#include <LibAudio/CoreAudioChannelLayout.h>
#include <LibCore/ThreadedPromise.h>

#include <AudioToolbox/AudioFormat.h>
#include <AudioUnit/AudioUnit.h>
#include <CoreAudio/CoreAudio.h>
#include <mach/mach_time.h>

namespace Audio {

static constexpr AudioUnitElement AUDIO_UNIT_OUTPUT_BUS = 0;

static void log_os_error_code(OSStatus error_code, SourceLocation location = SourceLocation::current());

#define AU_TRY(expression)                                                         \
    ({                                                                             \
        /* Ignore -Wshadow to allow nesting the macro. */                          \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", auto&& _temporary_result = (expression)); \
        if (_temporary_result != noErr) [[unlikely]] {                             \
            log_os_error_code(_temporary_result);                                  \
            return Error::from_errno(_temporary_result);                           \
        }                                                                          \
    })

struct AudioTask {
    enum class Type {
        Play,
        Pause,
        PauseAndDiscard,
        Volume,
    };

    void resolve()
    {
        promise->resolve();
    }

    void reject(OSStatus error)
    {
        log_os_error_code(error);
        promise->reject(Error::from_errno(error));
    }

    Type type;
    NonnullRefPtr<Core::ThreadedPromise<void>> promise;
    Optional<double> data {};
};

template<typename T>
class CoreAudioPropertyValue {
    AK_MAKE_NONCOPYABLE(CoreAudioPropertyValue);

public:
    static ErrorOr<CoreAudioPropertyValue<T>> create(u32 size)
    {
        auto ptr = reinterpret_cast<T*>(kmalloc(size));
        if (ptr == nullptr)
            return Error::from_errno(ENOMEM);
        return CoreAudioPropertyValue<T>(ptr, size);
    }

    CoreAudioPropertyValue(T* ptr, u32 size)
        : m_ptr(ptr)
        , m_size(size)
    {
    }
    CoreAudioPropertyValue(CoreAudioPropertyValue&& other)
        : m_ptr(exchange(other.m_ptr, nullptr))
        , m_size(exchange(other.m_size, 0))
    {
    }
    ~CoreAudioPropertyValue()
    {
        kfree(m_ptr);
    }

    u32 size() const { return m_size; }
    T* ptr() const { return m_ptr; }
    T* operator->() const { return m_ptr; }
    T& operator*() const { return *m_ptr; }

private:
    T* m_ptr;
    u32 m_size;
};

template<typename T>
static ErrorOr<CoreAudioPropertyValue<T>> get_audio_unit_property(AudioComponentInstance& instance, u32 property)
{
    u32 size = 0;
    AU_TRY(AudioUnitGetPropertyInfo(
        instance,
        property,
        kAudioUnitScope_Output,
        AUDIO_UNIT_OUTPUT_BUS,
        &size,
        nullptr));
    VERIFY(size >= sizeof(T));

    auto result = TRY(CoreAudioPropertyValue<T>::create(size));
    AU_TRY(AudioUnitGetProperty(
        instance,
        property,
        kAudioUnitScope_Output,
        AUDIO_UNIT_OUTPUT_BUS,
        result.ptr(),
        &size));
    VERIFY(result.size() == size);
    return result;
}

template<typename T>
static ErrorOr<void> set_audio_unit_property(AudioComponentInstance& instance, u32 property, CoreAudioPropertyValue<T> const& value)
{
    AU_TRY(AudioUnitSetProperty(
        instance,
        property,
        kAudioUnitScope_Input,
        AUDIO_UNIT_OUTPUT_BUS,
        value.ptr(),
        value.size()));
    return {};
}

static ErrorOr<AudioDeviceID> output_device_of_audio_unit(AudioComponentInstance& audio_unit)
{
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    AU_TRY(AudioUnitGetProperty(audio_unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, AUDIO_UNIT_OUTPUT_BUS, &device, &size));
    return device;
}

// The time between the host time of a render and the moment the rendered audio is heard.
static AK::Duration hardware_latency_of_output(AudioComponentInstance& audio_unit, AudioDeviceID device, u32 sample_rate)
{
    Float64 audio_unit_latency_in_seconds = 0;
    UInt32 size = sizeof(audio_unit_latency_in_seconds);
    if (AudioUnitGetProperty(audio_unit, kAudioUnitProperty_Latency, kAudioUnitScope_Global, AUDIO_UNIT_OUTPUT_BUS, &audio_unit_latency_in_seconds, &size) != noErr)
        audio_unit_latency_in_seconds = 0;

    AudioObjectPropertyAddress address { kAudioDevicePropertyLatency, kAudioObjectPropertyScopeOutput, kAudioObjectPropertyElementMain };
    UInt32 device_latency_in_frames = 0;
    size = sizeof(device_latency_in_frames);
    if (AudioObjectGetPropertyData(device, &address, 0, nullptr, &size, &device_latency_in_frames) != noErr)
        device_latency_in_frames = 0;

    // A device can have several streams with different latencies. We can only account for one, so we take the first.
    UInt32 stream_latency_in_frames = 0;
    address.mSelector = kAudioDevicePropertyStreams;
    if (AudioObjectGetPropertyDataSize(device, &address, 0, nullptr, &size) == noErr && size >= sizeof(AudioStreamID)) {
        Vector<AudioStreamID> streams;
        streams.resize(size / sizeof(AudioStreamID));
        if (AudioObjectGetPropertyData(device, &address, 0, nullptr, &size, streams.data()) == noErr && size >= sizeof(AudioStreamID)) {
            address.mSelector = kAudioStreamPropertyLatency;
            address.mScope = kAudioObjectPropertyScopeGlobal;
            size = sizeof(stream_latency_in_frames);
            if (AudioObjectGetPropertyData(streams[0], &address, 0, nullptr, &size, &stream_latency_in_frames) != noErr)
                stream_latency_in_frames = 0;
        }
    }

    // The device counts its frames at its own sample rate, which may not be the one we render at.
    Float64 device_sample_rate = 0;
    address = { kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    size = sizeof(device_sample_rate);
    if (AudioObjectGetPropertyData(device, &address, 0, nullptr, &size, &device_sample_rate) == noErr && device_sample_rate >= 1 && device_sample_rate <= NumericLimits<u32>::max())
        sample_rate = static_cast<u32>(device_sample_rate);

    AK::Duration latency;
    if (audio_unit_latency_in_seconds > 0)
        latency += AK::Duration::from_seconds_f64(audio_unit_latency_in_seconds);
    if (sample_rate > 0)
        latency += AK::Duration::from_time_units(static_cast<i64>(device_latency_in_frames) + static_cast<i64>(stream_latency_in_frames), 1, sample_rate);
    return latency;
}

static bool every_channel_has_a_known_position(ChannelMap const& channel_map)
{
    for (u8 i = 0; i < channel_map.channel_count(); i++) {
        if (channel_map.channel_at(i) == Channel::Unknown)
            return false;
    }
    return true;
}

static Optional<ChannelMap> channel_map_of_device_layout_if_every_channel_is_named(AudioComponentInstance& audio_unit, u32 device_channel_count)
{
    auto layout = get_audio_unit_property<AudioChannelLayout>(audio_unit, kAudioUnitProperty_AudioChannelLayout);
    if (layout.is_error())
        return {};
    auto channel_map = core_audio_channel_layout_to_channel_map(*layout.value(), layout.value().size());
    if (channel_map.is_error() || channel_map.value().channel_count() != device_channel_count || !every_channel_has_a_known_position(channel_map.value()))
        return {};
    return channel_map.release_value();
}

class AudioState : public RefCounted<AudioState> {
public:
    static ErrorOr<NonnullRefPtr<AudioState>> create(PlaybackStream::AudioDataRequestCallback data_request_callback, OutputState initial_output_state)
    {
        auto state = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) AudioState(move(data_request_callback), initial_output_state)));

        AudioComponentDescription component_description;
        component_description.componentType = kAudioUnitType_Output;
        component_description.componentSubType = kAudioUnitSubType_DefaultOutput;
        component_description.componentManufacturer = kAudioUnitManufacturer_Apple;
        component_description.componentFlags = 0;
        component_description.componentFlagsMask = 0;

        auto* component = AudioComponentFindNext(NULL, &component_description);
        AU_TRY(AudioComponentInstanceNew(component, &state->m_audio_unit));

        // Without an output device the audio unit still starts but never asks for audio. Failing here lets the caller
        // play into a stream whose clock keeps running instead.
        auto device = TRY(output_device_of_audio_unit(state->m_audio_unit));
        if (device == kAudioObjectUnknown)
            return Error::from_string_literal("No audio output device");

        auto description = TRY(get_audio_unit_property<AudioStreamBasicDescription>(state->m_audio_unit, kAudioUnitProperty_StreamFormat));
        auto device_channel_count = description->mChannelsPerFrame;
        auto device_channel_map = channel_map_of_device_layout_if_every_channel_is_named(state->m_audio_unit, device_channel_count);
        // Audio can't be converted into a layout we can't name every channel of, so we render mono or stereo instead and
        // let the audio unit place it on the device's speakers.
        auto channel_map = device_channel_map.value_or(device_channel_count == 1 ? ChannelMap::mono() : ChannelMap::stereo());

        description->mFormatID = kAudioFormatLinearPCM;
        description->mFormatFlags = kLinearPCMFormatFlagIsFloat | kLinearPCMFormatFlagIsPacked;
        description->mChannelsPerFrame = channel_map.channel_count();
        description->mBitsPerChannel = sizeof(float) * 8;
        description->mFramesPerPacket = 1;
        description->mBytesPerFrame = channel_map.channel_count() * sizeof(float);
        description->mBytesPerPacket = description->mBytesPerFrame;
        TRY(set_audio_unit_property(state->m_audio_unit, kAudioUnitProperty_StreamFormat, description));

        if (!device_channel_map.has_value()) {
            auto layout = TRY(CoreAudioPropertyValue<AudioChannelLayout>::create(sizeof(AudioChannelLayout)));
            *layout = {};
            layout->mChannelLayoutTag = channel_map.channel_count() == 1 ? kAudioChannelLayoutTag_Mono : kAudioChannelLayoutTag_Stereo;
            // An audio unit that doesn't take the layout places the channels on the device's speakers in order.
            (void)set_audio_unit_property(state->m_audio_unit, kAudioUnitProperty_AudioChannelLayout, layout);
        }
        state->m_sample_specification = SampleSpecification(static_cast<u32>(description->mSampleRate), channel_map);

        AURenderCallbackStruct callbackStruct;
        callbackStruct.inputProc = &AudioState::on_audio_unit_buffer_request;
        callbackStruct.inputProcRefCon = state.ptr();

        AU_TRY(AudioUnitSetProperty(
            state->m_audio_unit,
            kAudioUnitProperty_SetRenderCallback,
            kAudioUnitScope_Global,
            AUDIO_UNIT_OUTPUT_BUS,
            &callbackStruct,
            sizeof(callbackStruct)));

        AU_TRY(AudioUnitInitialize(state->m_audio_unit));
        // FIXME: Update the latency when the output device changes.
        state->m_hardware_latency = hardware_latency_of_output(state->m_audio_unit, device, description->mSampleRate);
        AU_TRY(AudioOutputUnitStart(state->m_audio_unit));

        return state;
    }

    ~AudioState()
    {
        if (m_audio_unit == nullptr)
            return;
        AudioOutputUnitStop(m_audio_unit);
        AudioUnitUninitialize(m_audio_unit);
        AudioComponentInstanceDispose(m_audio_unit);
    }

    void queue_task(AudioTask task)
    {
        MutexLocker lock(m_task_queue_mutex);
        m_task_queue.append(move(task));
        m_task_queue_is_empty = false;
    }

    void notify_data_available()
    {
        m_data_notified = true;
    }

    SampleSpecification const& sample_specification() const { return m_sample_specification; }

private:
    AudioState(PlaybackStream::AudioDataRequestCallback data_request_callback, OutputState initial_output_state)
        : m_paused(initial_output_state == OutputState::Playing ? Paused::No : Paused::Explicit)
        , m_data_request_callback(move(data_request_callback))
    {
    }

    Optional<AudioTask> dequeue_task()
    {
        // OPTIMIZATION: We can avoid taking a lock in the audio decoder thread if there are no queued commands, which
        //               will be the case most of the time.
        if (m_task_queue_is_empty.load())
            return {};

        MutexLocker lock(m_task_queue_mutex);

        m_task_queue_is_empty = m_task_queue.size() == 1;
        return m_task_queue.take_first();
    }

    static OSStatus on_audio_unit_buffer_request(void* user_data, AudioUnitRenderActionFlags*, AudioTimeStamp const* time_stamp, UInt32 element, UInt32 frames_to_render, AudioBufferList* output_buffer_list)
    {
        VERIFY(element == AUDIO_UNIT_OUTPUT_BUS);
        VERIFY(output_buffer_list->mNumberBuffers == 1);

        auto& state = *static_cast<AudioState*>(user_data);
        VERIFY(state.m_sample_specification.is_valid());

        if (state.m_paused == Paused::Underrun && state.m_data_notified.exchange(false))
            state.m_paused = Paused::No;

        if (auto task = state.dequeue_task(); task.has_value()) {
            OSStatus error = noErr;

            switch (task->type) {
            case AudioTask::Type::Play:
                state.m_paused = Paused::No;
                break;

            case AudioTask::Type::Pause:
                state.m_paused = Paused::Explicit;
                break;

            case AudioTask::Type::PauseAndDiscard:
                error = AudioUnitReset(state.m_audio_unit, kAudioUnitScope_Global, AUDIO_UNIT_OUTPUT_BUS);
                state.m_paused = Paused::Explicit;
                break;

            case AudioTask::Type::Volume:
                VERIFY(task->data.has_value());
                error = AudioUnitSetParameter(state.m_audio_unit, kHALOutputParam_Volume, kAudioUnitScope_Global, 0, static_cast<float>(*task->data), 0);
                break;
            }

            if (error == noErr)
                task->resolve();
            else
                task->reject(error);
        }

        auto& raw_buffer = output_buffer_list->mBuffers[0];
        auto output_buffer = Bytes(reinterpret_cast<u8*>(raw_buffer.mData), raw_buffer.mDataByteSize).reinterpret<float>();
        output_buffer = output_buffer.trim(static_cast<size_t>(frames_to_render) * state.m_sample_specification.channel_count());

        if (state.m_paused == Paused::No) {
            auto buffer_starts_playing_at = MonotonicTime::now() + state.m_hardware_latency;
            if (time_stamp->mFlags & kAudioTimeStampHostTimeValid) {
                // The buffer rendered here reaches the output device at the host time stamp.
                auto host_now = mach_absolute_time();
                if (time_stamp->mHostTime > host_now)
                    buffer_starts_playing_at += AK::Duration::from_nanoseconds(host_ticks_to_nanoseconds(time_stamp->mHostTime - host_now));
            }
            auto written_buffer = state.m_data_request_callback(output_buffer, buffer_starts_playing_at);
            output_buffer.slice(written_buffer.size()).fill(0);

            if (written_buffer.is_empty())
                state.m_paused = Paused::Underrun;
        }

        if (state.m_paused != Paused::No)
            output_buffer.fill(0);

        return noErr;
    }

    AudioComponentInstance m_audio_unit { nullptr };
    SampleSpecification m_sample_specification;
    AK::Duration m_hardware_latency;

    Mutex m_task_queue_mutex;
    Vector<AudioTask, 4> m_task_queue;
    Atomic<bool> m_task_queue_is_empty { true };

    enum class Paused : u8 {
        No,
        Explicit,
        Underrun,
    };
    Paused m_paused { Paused::Explicit };

    PlaybackStream::AudioDataRequestCallback m_data_request_callback;
    Atomic<bool> m_data_notified { false };

    static i64 host_ticks_to_nanoseconds(u64 ticks)
    {
        static mach_timebase_info_data_t const timebase = [] {
            mach_timebase_info_data_t info;
            VERIFY(mach_timebase_info(&info) == KERN_SUCCESS);
            return info;
        }();
        return static_cast<i64>(ticks * timebase.numer / timebase.denom);
    }
};

NonnullRefPtr<PlaybackStream::CreatePromise> create_platform_playback_stream(OutputState initial_output_state, u32 target_latency_ms, PlaybackStream::AudioDataRequestCallback data_request_callback)
{
    return PlaybackStreamAudioUnit::create(initial_output_state, target_latency_ms, move(data_request_callback));
}

NonnullRefPtr<PlaybackStream::CreatePromise> PlaybackStreamAudioUnit::create(OutputState initial_output_state, u32, AudioDataRequestCallback&& data_request_callback)
{
    auto promise = CreatePromise::construct();
    // FIXME: Create the AudioState off this thread. It sets up the audio output synchronously, which can take up to
    //        50ms under normal circumstances.
    auto state_or_error = AudioState::create(move(data_request_callback), initial_output_state);
    if (state_or_error.is_error()) {
        promise->reject(state_or_error.release_error());
        return promise;
    }
    auto state = state_or_error.release_value();
    auto stream = adopt_ref(*new PlaybackStreamAudioUnit(move(state)));
    promise->resolve(stream);
    return promise;
}

PlaybackStreamAudioUnit::PlaybackStreamAudioUnit(NonnullRefPtr<AudioState> impl)
    : m_state(move(impl))
{
}

PlaybackStreamAudioUnit::~PlaybackStreamAudioUnit() = default;

SampleSpecification PlaybackStreamAudioUnit::sample_specification() const
{
    return m_state->sample_specification();
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamAudioUnit::resume()
{
    auto promise = Core::ThreadedPromise<void>::create();
    m_state->queue_task({ AudioTask::Type::Play, promise });

    return promise;
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamAudioUnit::drain_buffer_and_suspend()
{
    auto promise = Core::ThreadedPromise<void>::create();
    m_state->queue_task({ AudioTask::Type::Pause, promise });

    return promise;
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamAudioUnit::discard_buffer_and_suspend()
{
    auto promise = Core::ThreadedPromise<void>::create();
    m_state->queue_task({ AudioTask::Type::PauseAndDiscard, promise });

    return promise;
}

void PlaybackStreamAudioUnit::notify_data_available()
{
    m_state->notify_data_available();
}

NonnullRefPtr<Core::ThreadedPromise<void>> PlaybackStreamAudioUnit::set_volume(double volume)
{
    auto promise = Core::ThreadedPromise<void>::create();
    m_state->queue_task({ AudioTask::Type::Volume, promise, volume });

    return promise;
}

void log_os_error_code([[maybe_unused]] OSStatus error_code, [[maybe_unused]] SourceLocation location)
{
#if AUDIO_DEBUG
    auto error_string = "Unknown error"sv;

    // Errors listed in AUComponent.h
    switch (error_code) {
    case kAudioUnitErr_InvalidProperty:
        error_string = "InvalidProperty"sv;
        break;
    case kAudioUnitErr_InvalidParameter:
        error_string = "InvalidParameter"sv;
        break;
    case kAudioUnitErr_InvalidElement:
        error_string = "InvalidElement"sv;
        break;
    case kAudioUnitErr_NoConnection:
        error_string = "NoConnection"sv;
        break;
    case kAudioUnitErr_FailedInitialization:
        error_string = "FailedInitialization"sv;
        break;
    case kAudioUnitErr_TooManyFramesToProcess:
        error_string = "TooManyFramesToProcess"sv;
        break;
    case kAudioUnitErr_InvalidFile:
        error_string = "InvalidFile"sv;
        break;
    case kAudioUnitErr_UnknownFileType:
        error_string = "UnknownFileType"sv;
        break;
    case kAudioUnitErr_FileNotSpecified:
        error_string = "FileNotSpecified"sv;
        break;
    case kAudioUnitErr_FormatNotSupported:
        error_string = "FormatNotSupported"sv;
        break;
    case kAudioUnitErr_Uninitialized:
        error_string = "Uninitialized"sv;
        break;
    case kAudioUnitErr_InvalidScope:
        error_string = "InvalidScope"sv;
        break;
    case kAudioUnitErr_PropertyNotWritable:
        error_string = "PropertyNotWritable"sv;
        break;
    case kAudioUnitErr_CannotDoInCurrentContext:
        error_string = "CannotDoInCurrentContext"sv;
        break;
    case kAudioUnitErr_InvalidPropertyValue:
        error_string = "InvalidPropertyValue"sv;
        break;
    case kAudioUnitErr_PropertyNotInUse:
        error_string = "PropertyNotInUse"sv;
        break;
    case kAudioUnitErr_Initialized:
        error_string = "Initialized"sv;
        break;
    case kAudioUnitErr_InvalidOfflineRender:
        error_string = "InvalidOfflineRender"sv;
        break;
    case kAudioUnitErr_Unauthorized:
        error_string = "Unauthorized"sv;
        break;
    case kAudioUnitErr_MIDIOutputBufferFull:
        error_string = "MIDIOutputBufferFull"sv;
        break;
    case kAudioComponentErr_InstanceTimedOut:
        error_string = "InstanceTimedOut"sv;
        break;
    case kAudioComponentErr_InstanceInvalidated:
        error_string = "InstanceInvalidated"sv;
        break;
    case kAudioUnitErr_RenderTimeout:
        error_string = "RenderTimeout"sv;
        break;
    case kAudioUnitErr_ExtensionNotFound:
        error_string = "ExtensionNotFound"sv;
        break;
    case kAudioUnitErr_InvalidParameterValue:
        error_string = "InvalidParameterValue"sv;
        break;
    case kAudioUnitErr_InvalidFilePath:
        error_string = "InvalidFilePath"sv;
        break;
    case kAudioUnitErr_MissingKey:
        error_string = "MissingKey"sv;
        break;
    default:
        break;
    }

    warnln("{}: Audio Unit error {}: {}", location, error_code, error_string);
#endif
}

}
