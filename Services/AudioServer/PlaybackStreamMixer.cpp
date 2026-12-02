/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AudioServer/PlaybackStreamMixer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>

namespace Audio {

NonnullRefPtr<PlaybackStreamMixer> PlaybackStreamMixer::create(Core::EventLoop& control_loop, u32 target_latency_ms, DeviceStreamFactory factory, AK::Duration audibility_smoothing, SilentStreamFactory silent_stream_factory, AK::Duration silence_before_releasing_device)
{
    auto state = make_ref_counted<MixState>(control_loop, silence_before_releasing_device);
    auto mixer = adopt_ref(*new PlaybackStreamMixer(state, target_latency_ms, move(factory), audibility_smoothing, move(silent_stream_factory)));
    state->m_mixer = mixer.ptr();
    mixer->open_device_stream();
    return mixer;
}

PlaybackStreamMixer::PlaybackStreamMixer(NonnullRefPtr<MixState> state, u32 device_target_latency_ms, DeviceStreamFactory factory, AK::Duration audibility_smoothing, SilentStreamFactory silent_stream_factory)
    : m_state(move(state))
    , m_device_target_latency_ms(device_target_latency_ms)
    , m_device_stream_factory(move(factory))
    , m_silent_stream_factory(move(silent_stream_factory))
    , m_audibility_smoothing(audibility_smoothing)
    , m_audibility_timer(Core::Timer::create_single_shot(AK::Duration::zero(), [this] { expire_audibility(); }))
{
}

PlaybackStreamMixer::~PlaybackStreamMixer()
{
    m_state->m_mixer = nullptr;
    if (m_device_stream)
        m_device_stream->set_on_output_lost(nullptr);
}

void PlaybackStreamMixer::open_device_stream()
{
    auto promise = m_device_stream_factory(OutputState::Suspended, m_device_target_latency_ms, [state = m_state](Span<float> buffer, MonotonicTime buffer_starts_playing_at) {
        return state->mix_into(buffer, buffer_starts_playing_at, Output::Device);
    });
    promise->when_resolved([state = m_state](NonnullRefPtr<PlaybackStream>& stream) {
        if (state->m_mixer)
            state->m_mixer->set_device_stream(stream);
    });
    promise->when_rejected([state = m_state](Error& error) {
        if (state->m_mixer)
            state->m_mixer->set_device_error(move(error));
    });
}

void PlaybackStreamMixer::set_device_stream(NonnullRefPtr<PlaybackStream> stream)
{
    m_device_sample_specification = stream->sample_specification();
    stream->set_on_output_lost([state = m_state] {
        if (state->m_mixer)
            state->m_mixer->device_stream_lost();
    });
    m_device_stream = move(stream);
    if (m_silent_stream_factory) {
        m_silent_stream = m_silent_stream_factory(*m_device_sample_specification, [state = m_state](Span<float> buffer, MonotonicTime buffer_starts_playing_at) {
            return state->mix_into(buffer, buffer_starts_playing_at, Output::Silent);
        });
    }
    {
        MutexLocker locker(m_state->m_mutex);
        m_state->m_has_silent_stream = m_silent_stream;
        m_state->m_device_is_unusable = false;
        // The device only becomes the output once a mix has been found to be audible.
        m_state->m_output = m_silent_stream ? Output::Silent : Output::Device;
        m_state->m_sample_rate = m_device_sample_specification->sample_rate();
        m_state->m_channel_count = m_device_sample_specification->channel_count();
        m_state->m_mix_for_device.clear();
    }
    run_device_ready_callbacks();
}

void PlaybackStreamMixer::device_stream_lost()
{
    m_device_stream = nullptr;
    m_silent_stream = nullptr;
    m_device_sample_specification.clear();
    m_device_is_playing = false;
    m_silent_stream_is_playing = false;
    m_active_client_count = 0;
    m_drain_timers.clear();

    Vector<Function<void()>> settled_drains;
    {
        MutexLocker locker(m_state->m_mutex);
        for (auto& [id, client] : m_state->m_clients) {
            if (client.on_drained)
                settled_drains.append(move(client.on_drained));
        }
        m_state->m_clients.clear();
        m_state->m_group_mixes.clear();
    }
    report_every_group_inaudible();

    open_device_stream();
    for (auto& on_drained : settled_drains)
        on_drained();
    if (on_device_lost)
        on_device_lost();
}

void PlaybackStreamMixer::set_device_error(Error error)
{
    m_device_error = move(error);
    run_device_ready_callbacks();
}

void PlaybackStreamMixer::when_device_ready(DeviceReadyCallback callback)
{
    m_device_ready_callbacks.append(move(callback));
    run_device_ready_callbacks();
}

void PlaybackStreamMixer::run_device_ready_callbacks()
{
    if (!m_device_sample_specification.has_value() && !m_device_error.has_value())
        return;
    auto callbacks = move(m_device_ready_callbacks);
    for (auto& callback : callbacks) {
        if (m_device_error.has_value())
            callback(ErrorOr<SampleSpecification>(Error::copy(m_device_error.value())));
        else
            callback(ErrorOr<SampleSpecification>(m_device_sample_specification.value()));
    }
}

void PlaybackStreamMixer::add_client(MixerClientId id, SharedAudioFrameRing ring, float gain, Optional<PlaybackGroupId> group)
{
    VERIFY(m_device_sample_specification.has_value());
    VERIFY(ring.sample_rate() == m_device_sample_specification->sample_rate());
    VERIFY(ring.channel_count() == m_device_sample_specification->channel_count());

    MutexLocker locker(m_state->m_mutex);
    auto result = m_state->m_clients.set(id, Client { .ring = move(ring), .gain = gain, .group = group, .state = ClientState::Suspended, .on_drained = nullptr });
    VERIFY(result == HashSetResult::InsertedNewEntry);
}

void PlaybackStreamMixer::set_client_group(MixerClientId id, Optional<PlaybackGroupId> group)
{
    MutexLocker locker(m_state->m_mutex);
    if (auto client = m_state->m_clients.get(id); client.has_value())
        client->group = group;
}

void PlaybackStreamMixer::set_group_authorization(PlaybackGroupId group, PlaybackGroupAuthorization authorization)
{
    {
        MutexLocker locker(m_state->m_mutex);
        switch (authorization) {
        case PlaybackGroupAuthorization::Authorized:
            m_state->m_authorized_groups.set(group);
            return;
        case PlaybackGroupAuthorization::Unauthorized:
            m_state->m_authorized_groups.remove(group);
            m_state->m_group_mixes.remove(group);
            m_state->m_audible_until_ns.remove(group);
            break;
        }
    }
    report_group_inaudible(group);
}

void PlaybackStreamMixer::set_group_mute_state(PlaybackGroupId group, PlaybackGroupMuteState mute_state)
{
    MutexLocker locker(m_state->m_mutex);
    switch (mute_state) {
    case PlaybackGroupMuteState::Muted:
        m_state->m_muted_groups.set(group);
        break;
    case PlaybackGroupMuteState::Unmuted:
        m_state->m_muted_groups.remove(group);
        break;
    }
}

void PlaybackStreamMixer::group_became_audible(PlaybackGroupId group)
{
    {
        // The group may have been revoked since it was heard.
        MutexLocker locker(m_state->m_mutex);
        if (!m_state->m_audible_until_ns.contains(group))
            return;
    }
    if (m_audible_groups.set(group) != HashSetResult::InsertedNewEntry)
        return;
    if (on_group_audibility_changed)
        on_group_audibility_changed(group, Audibility::Audible);
    expire_audibility();
}

void PlaybackStreamMixer::expire_audibility()
{
    auto now_ns = MonotonicTime::now().nanoseconds();
    auto smoothing_ns = m_audibility_smoothing.to_nanoseconds();
    Vector<PlaybackGroupId> expired_groups;
    Optional<i64> next_expiry_ns;
    {
        MutexLocker locker(m_state->m_mutex);
        m_state->m_audible_until_ns.remove_all_matching([&](PlaybackGroupId group, i64 audible_until_ns) {
            auto expiry_ns = audible_until_ns + smoothing_ns;
            if (expiry_ns <= now_ns) {
                expired_groups.append(group);
                return true;
            }
            next_expiry_ns = min(next_expiry_ns.value_or(expiry_ns), expiry_ns);
            return false;
        });
    }
    for (auto group : expired_groups)
        report_group_inaudible(group);
    if (next_expiry_ns.has_value())
        m_audibility_timer->restart(AK::Duration::from_nanoseconds(*next_expiry_ns - now_ns));
}

void PlaybackStreamMixer::report_group_inaudible(PlaybackGroupId group)
{
    if (m_audible_groups.remove(group) && on_group_audibility_changed)
        on_group_audibility_changed(group, Audibility::Inaudible);
}

void PlaybackStreamMixer::report_every_group_inaudible()
{
    {
        MutexLocker locker(m_state->m_mutex);
        m_state->m_audible_until_ns.clear();
    }
    m_audibility_timer->stop();
    for (auto group : exchange(m_audible_groups, {})) {
        if (on_group_audibility_changed)
            on_group_audibility_changed(group, Audibility::Inaudible);
    }
}

void PlaybackStreamMixer::remove_client(MixerClientId id)
{
    bool was_active = false;
    Function<void()> cancelled_drain;
    {
        MutexLocker locker(m_state->m_mutex);
        auto client = m_state->m_clients.take(id);
        if (!client.has_value())
            return;
        was_active = client->state != ClientState::Suspended;
        cancelled_drain = move(client->on_drained);
    }
    if (was_active)
        client_became_inactive();
    if (cancelled_drain)
        cancelled_drain();
}

void PlaybackStreamMixer::resume_client(MixerClientId id)
{
    bool became_active = false;
    Function<void()> cancelled_drain;
    {
        MutexLocker locker(m_state->m_mutex);
        auto client = m_state->m_clients.get(id);
        if (!client.has_value())
            return;
        became_active = client->state == ClientState::Suspended;
        client->state = ClientState::Playing;
        cancelled_drain = move(client->on_drained);
    }
    if (became_active)
        client_became_active();
    if (cancelled_drain)
        cancelled_drain();
}

void PlaybackStreamMixer::drain_client(MixerClientId id, Function<void()> on_drained)
{
    {
        MutexLocker locker(m_state->m_mutex);
        auto client = m_state->m_clients.get(id);
        if (!client.has_value())
            return;
        if (client->state != ClientState::Suspended) {
            if (client->state == ClientState::Playing)
                client->state = ClientState::Draining;
            if (client->on_drained) {
                client->on_drained = [previous = move(client->on_drained), on_drained = move(on_drained)]() mutable {
                    previous();
                    on_drained();
                };
            } else {
                client->on_drained = move(on_drained);
            }
            return;
        }
    }
    on_drained();
}

void PlaybackStreamMixer::discard_client(MixerClientId id)
{
    bool was_active = false;
    Function<void()> cancelled_drain;
    {
        MutexLocker locker(m_state->m_mutex);
        auto client = m_state->m_clients.get(id);
        if (!client.has_value())
            return;
        was_active = client->state != ClientState::Suspended;
        client->ring.discard_all();
        client->ring.publish_consumption(MonotonicTime::now().nanoseconds(), false);
        client->state = ClientState::Suspended;
        cancelled_drain = move(client->on_drained);
    }
    if (was_active)
        client_became_inactive();
    if (cancelled_drain)
        cancelled_drain();
}

void PlaybackStreamMixer::set_client_gain(MixerClientId id, float gain)
{
    MutexLocker locker(m_state->m_mutex);
    if (auto client = m_state->m_clients.get(id); client.has_value())
        client->gain = gain;
}

bool PlaybackStreamMixer::has_clients() const
{
    MutexLocker locker(m_state->m_mutex);
    return !m_state->m_clients.is_empty();
}

void PlaybackStreamMixer::client_became_active()
{
    m_active_client_count++;
    if (m_active_client_count != 1)
        return;
    {
        // The silent stream takes the mix until it is found to be audible, so that the device is never played for
        // clients that are not heard.
        MutexLocker locker(m_state->m_mutex);
        if (m_state->m_has_silent_stream) {
            // A device that failed to play gets another chance each time playback starts.
            m_state->m_device_is_unusable = false;
            m_state->m_output = Output::Silent;
            m_state->m_mix_for_device.clear();
        }
    }
    update_playing_output();
}

void PlaybackStreamMixer::client_became_inactive()
{
    VERIFY(m_active_client_count > 0);
    m_active_client_count--;
    if (m_active_client_count == 0)
        update_playing_output();
}

void PlaybackStreamMixer::update_playing_output()
{
    if (!m_device_stream)
        return;
    Output output;
    {
        MutexLocker locker(m_state->m_mutex);
        output = m_state->m_output;
    }
    auto device_should_play = m_active_client_count > 0 && output == Output::Device;
    auto silent_stream_should_play = m_active_client_count > 0 && output == Output::Silent;

    // A ThreadedPromise resolved on the device thread spins until it has a rejection handler.
    if (m_silent_stream && m_silent_stream_is_playing != silent_stream_should_play) {
        m_silent_stream_is_playing = silent_stream_should_play;
        auto promise = silent_stream_should_play ? m_silent_stream->resume() : m_silent_stream->drain_buffer_and_suspend();
        promise->when_rejected([](Error&& error) {
            warnln("Unexpected error while changing the state of the mixer's silent stream: {}", error);
        });
        // A callback that was given nothing while the device had the mix must not leave the stream waiting for data.
        if (silent_stream_should_play)
            m_silent_stream->notify_data_available();
    }
    if (m_device_is_playing == device_should_play)
        return;
    m_device_is_playing = device_should_play;
    // A resume that fails after the device has been suspended or resumed again says nothing about the device now.
    auto generation = ++m_device_state_generation;
    if (!device_should_play) {
        m_device_stream->drain_buffer_and_suspend()->when_rejected([](Error&& error) {
            warnln("Unexpected error while suspending the mixer's device stream: {}", error);
        });
        return;
    }
    m_device_stream->resume()->when_rejected([state = m_state, stream = m_device_stream, generation](Error&& error) {
        warnln("Unexpected error while resuming the mixer's device stream: {}", error);
        state->m_control_loop.deferred_invoke([state, stream, generation] {
            if (state->m_mixer && state->m_mixer->m_device_stream == stream && state->m_mixer->m_device_state_generation == generation)
                state->m_mixer->device_failed_to_resume();
        });
    });
}

void PlaybackStreamMixer::device_failed_to_resume()
{
    // A device that cannot play would leave the clients' clocks stopped, so the silent stream takes over for good.
    {
        MutexLocker locker(m_state->m_mutex);
        if (!m_state->m_has_silent_stream)
            return;
        m_state->m_device_is_unusable = true;
        m_state->m_output = Output::Silent;
        m_state->m_mix_for_device.clear();
    }
    update_playing_output();
}

void PlaybackStreamMixer::finish_drain_once_played(MixerClientId id, i64 played_at_ns)
{
    auto remaining = AK::Duration::from_nanoseconds(played_at_ns - MonotonicTime::now().nanoseconds());
    if (remaining <= AK::Duration::zero()) {
        finish_drain(id);
        return;
    }
    auto timer = Core::Timer::create_single_shot(remaining, [this, id] {
        m_drain_timers.remove(id);
        finish_drain(id);
    });
    timer->start();
    m_drain_timers.set(id, move(timer));
}

void PlaybackStreamMixer::finish_drain(MixerClientId id)
{
    Function<void()> on_drained;
    {
        MutexLocker locker(m_state->m_mutex);
        auto client = m_state->m_clients.get(id);
        if (!client.has_value() || client->state != ClientState::Drained)
            return;
        client->state = ClientState::Suspended;
        on_drained = move(client->on_drained);
    }
    client_became_inactive();
    if (on_drained)
        on_drained();
}

ReadonlySpan<float> PlaybackStreamMixer::MixState::mix_into(Span<float> output_buffer, MonotonicTime buffer_starts_playing_at, Output output)
{
    output_buffer.fill(0);
    auto buffer = output_buffer;
    bool output_changed = false;
    struct DrainedClient {
        MixerClientId id;
        i64 played_at_ns;
    };
    Vector<DrainedClient, 4> drained_clients;
    Vector<PlaybackGroupId, 4> newly_audible_groups;
    {
        MutexLocker locker(m_mutex);
        if (output != m_output)
            return output == Output::Device ? output_buffer : output_buffer.trim(0);

        auto output_starts_playing_at_ns = buffer_starts_playing_at.nanoseconds();
        bool played_mix_for_device = false;
        if (output == Output::Device && !m_mix_for_device.is_empty()) {
            auto sample_count = min(m_mix_for_device.size(), buffer.size());
            m_mix_for_device.span().trim(sample_count).copy_to(buffer);
            m_mix_for_device.remove(0, sample_count);
            buffer = buffer.slice(sample_count);
            buffer_starts_playing_at += AK::Duration::from_time_units(static_cast<i64>(sample_count / m_channel_count), 1, m_sample_rate);
            played_mix_for_device = true;
            // The clients are next taken from once what the silent stream took from them has been played.
            if (buffer.is_empty()) {
                m_output_audible_until_ns = output_starts_playing_at_ns;
                return output_buffer;
            }
        }

        // The clients' consumption is published once the output is known, as it is not played if the device takes over.
        struct MixedClient {
            MixerClientId id;
            Client* client;
            bool consumed_frames;
            bool is_playing;
        };
        Vector<MixedClient, 8> mixed_clients;

        for (auto& [group, group_mix] : m_group_mixes)
            group_mix.has_samples = false;

        for (auto& [id, client] : m_clients) {
            if (client.state == ClientState::Suspended || client.state == ClientState::Drained)
                continue;
            size_t consumed_frames = 0;
            if (client.group.has_value() && m_authorized_groups.contains(*client.group)) {
                auto& group_mix = m_group_mixes.ensure(*client.group);
                if (!group_mix.has_samples) {
                    group_mix.samples.resize(buffer.size());
                    group_mix.samples.span().fill(0);
                    group_mix.has_samples = true;
                }
                consumed_frames = client.ring.pop_mixing_into(group_mix.samples, client.gain);
            } else {
                consumed_frames = client.ring.discard(buffer.size() / client.ring.channel_count());
            }
            if (consumed_frames > 0)
                client.played_at_ns = (buffer_starts_playing_at + AK::Duration::from_time_units(static_cast<i64>(consumed_frames), 1, client.ring.sample_rate())).nanoseconds();
            if (client.awaits_device) {
                // What the silent stream took from this client has been played by now, and no earlier.
                client.awaits_device = false;
                client.played_at_ns = max(client.played_at_ns, buffer_starts_playing_at.nanoseconds());
            }
            if (client.state == ClientState::Draining && client.ring.frames_available() == 0) {
                client.state = ClientState::Drained;
                drained_clients.append({ .id = id, .played_at_ns = client.played_at_ns });
            }
            mixed_clients.append({ id, &client, consumed_frames > 0, client.state == ClientState::Playing && consumed_frames > 0 });
        }

        // A group is heard unless it is muted, and measured either way.
        bool an_unmuted_group_is_audible = false;
        for (auto& [group, group_mix] : m_group_mixes) {
            if (!group_mix.has_samples)
                continue;
            auto samples = group_mix.samples.span();
            group_mix.peak = 0;
            for (auto sample : samples)
                group_mix.peak = max(group_mix.peak, fabsf(sample));
            if (m_muted_groups.contains(group))
                continue;
            for (size_t i = 0; i < buffer.size(); ++i)
                buffer[i] += samples[i];
            if (group_mix.peak >= AUDIBLE_PEAK)
                an_unmuted_group_is_audible = true;
        }

        // Unmuted groups too quiet to be audible on their own are all audible while what they play together is, so
        // that sound split between groups is still noticed.
        float output_peak = 0;
        for (auto sample : buffer)
            output_peak = max(output_peak, fabsf(sample));
        auto quiet_groups_are_audible_together = !an_unmuted_group_is_audible && output_peak >= AUDIBLE_PEAK;

        for (auto& [group, group_mix] : m_group_mixes) {
            if (!group_mix.has_samples)
                continue;
            auto is_audible = group_mix.peak >= AUDIBLE_PEAK
                || (quiet_groups_are_audible_together && group_mix.peak > 0 && !m_muted_groups.contains(group));
            if (is_audible && m_audible_until_ns.set(group, buffer_starts_playing_at.nanoseconds()) == HashSetResult::InsertedNewEntry)
                newly_audible_groups.append(group);
        }

        // The mix is clipped to the [-1, 1] that devices play, rather than leaving sound beyond it to each platform.
        for (auto& sample : buffer)
            sample = clamp(sample, -1.0f, 1.0f);

        if (m_has_silent_stream) {
            // Groups that are audible on their own may still cancel each other out.
            auto mix_is_audible = output_peak >= AUDIBLE_PEAK || played_mix_for_device;
            if (mix_is_audible)
                m_output_audible_until_ns = output_starts_playing_at_ns;
            if (output == Output::Silent && mix_is_audible && !m_device_is_unusable) {
                // The device plays what was taken here first, so that the start of the sound is not lost.
                m_mix_for_device.append(buffer.data(), buffer.size());
                m_output = Output::Device;
                output_changed = true;
                // The clients taken from here are not played, or drained, before the device has played this mix.
                // Their clocks hold until then, rather than run ahead of what is heard while the device starts.
                for (auto& mixed : mixed_clients) {
                    if (!mixed.consumed_frames)
                        continue;
                    mixed.client->awaits_device = true;
                    mixed.is_playing = false;
                    if (mixed.client->state != ClientState::Drained)
                        continue;
                    mixed.client->state = ClientState::Draining;
                    drained_clients.remove_all_matching([&](auto& drained) { return drained.id == mixed.id; });
                }
            } else if (output == Output::Device && !mix_is_audible && output_starts_playing_at_ns - m_output_audible_until_ns >= m_silence_before_releasing_device_ns) {
                m_output = Output::Silent;
                output_changed = true;
            }
        }

        for (auto& mixed : mixed_clients)
            mixed.client->ring.publish_consumption(mixed.client->played_at_ns, mixed.is_playing);
    }
    if (output_changed) {
        m_control_loop.deferred_invoke([self = NonnullRefPtr(*this)] {
            if (self->m_mixer)
                self->m_mixer->update_playing_output();
        });
    }
    for (auto drained : drained_clients) {
        m_control_loop.deferred_invoke([self = NonnullRefPtr(*this), drained] {
            if (self->m_mixer)
                self->m_mixer->finish_drain_once_played(drained.id, drained.played_at_ns);
        });
    }
    for (auto group : newly_audible_groups) {
        m_control_loop.deferred_invoke([self = NonnullRefPtr(*this), group] {
            if (self->m_mixer)
                self->m_mixer->group_became_audible(group);
        });
    }
    return output_buffer;
}

}
