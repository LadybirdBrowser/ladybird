/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashFunctions.h>
#include <AK/HashMap.h>
#include <AK/MutexProtected.h>
#include <AK/NeverDestroyed.h>
#include <AK/Traits.h>
#include <LibCore/EventLoop.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibGC/HeapAccess.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibThreading/Thread.h>
#include <LibWeb/WebRTC/IncomingAudioReceiver.h>
#include <LibWeb/WebRTC/IncomingAudioThread.h>
#include <WebRTCClient/ReceivedAudioReaderEndpoint.h>
#include <WebRTCClient/ReceivedAudioWriterEndpoint.h>

namespace Web::WebRTC {

struct IncomingAudioSource {
    u64 pc_id { 0 };
    u64 source_id { 0 };

    bool operator==(IncomingAudioSource const&) const = default;
};

struct IncomingAudioSourceTraits : public DefaultTraits<IncomingAudioSource> {
    static unsigned hash(IncomingAudioSource const& source) { return pair_int_hash(u64_hash(source.pc_id), u64_hash(source.source_id)); }
};

using IncomingAudioReceivers = HashMap<IncomingAudioSource, NonnullRefPtr<IncomingAudioReceiver>, IncomingAudioSourceTraits>;

static MutexProtected<IncomingAudioReceivers>& incoming_audio_receivers()
{
    static NeverDestroyed<MutexProtected<IncomingAudioReceivers>> receivers;
    return *receivers;
}

void route_incoming_audio(u64 pc_id, u64 source_id, NonnullRefPtr<IncomingAudioReceiver> receiver)
{
    receiver->add_source(source_id);
    incoming_audio_receivers().with_locked([&](auto& receivers) { receivers.set({ pc_id, source_id }, move(receiver)); });
}

void stop_routing_incoming_audio(u64 pc_id, u64 source_id)
{
    auto receiver = incoming_audio_receivers().with_locked([&](auto& receivers) { return receivers.take({ pc_id, source_id }); });
    // The thread may have a packet for the receiver already, which the receiver then turns away.
    if (receiver.has_value())
        receiver.value()->remove_source(source_id);
}

// LibIPC pins a connection to the thread that makes it, so the thread that receives the packets makes and destroys it.
class ReceivedAudioConnection final : public IPC::ConnectionToServer<ReceivedAudioReaderEndpoint, ReceivedAudioWriterEndpoint> {
public:
    explicit ReceivedAudioConnection(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionToServer<ReceivedAudioReaderEndpoint, ReceivedAudioWriterEndpoint>(*this, move(transport))
    {
    }

private:
    // The helper went away. The main thread learns of it on its own connection.
    virtual void die() override { Core::EventLoop::current().quit(0); }

    virtual void packet_received(u64 pc_id, u64 receiver_id, u32 ssrc, Vector<u32> csrcs, Optional<u8> audio_level, Vector<u8> csrc_levels, u32 rtp_timestamp, u16 sequence_number, u8 payload_type, ByteBuffer payload) override
    {
        auto receiver = incoming_audio_receivers().with_locked([&](auto& receivers) -> RefPtr<IncomingAudioReceiver> {
            if (auto receiver = receivers.get({ pc_id, receiver_id }); receiver.has_value())
                return *receiver;
            return nullptr;
        });
        // The main thread may not have heard of the source yet, and then nothing can be playing it either.
        if (!receiver)
            return;
        EncodedFrame frame {
            .payload = move(payload),
            .ssrc = ssrc,
            .payload_type = payload_type,
            .rtp_timestamp = rtp_timestamp,
            .sequence_number = sequence_number,
            .video = {},
        };
        receiver->receive_packet(receiver_id, move(frame), csrcs, audio_level, csrc_levels);
    }
};

static intptr_t run_incoming_audio_thread(NonnullOwnPtr<IPC::Transport> transport)
{
    GC::forbid_heap_access_on_this_thread();

    Core::EventLoop event_loop;
    auto connection = adopt_ref(*new ReceivedAudioConnection(move(transport)));
    auto result = event_loop.exec();

    // What is still queued on this thread holds references to the connection, which has to go before the event loop.
    while (Core::ThreadEventQueue::current().process() > 0) { }
    return result;
}

ErrorOr<IPC::ChannelEnd<ReceivedAudioWriterEndpoint>> start_incoming_audio_thread()
{
    auto channel = TRY((IPC::create_channel<ReceivedAudioReaderEndpoint, ReceivedAudioWriterEndpoint>()));
    auto thread = TRY(Threading::Thread::try_create("Incoming Audio"sv, [transport = TRY(channel.first.handle().create_transport())] mutable -> intptr_t {
        return run_incoming_audio_thread(move(transport));
    }));
    thread->set_qos(Core::Platform::ThreadQoS::UserInteractive);
    TRY(thread->try_start());
    thread->detach();
    return move(channel.second);
}

}
