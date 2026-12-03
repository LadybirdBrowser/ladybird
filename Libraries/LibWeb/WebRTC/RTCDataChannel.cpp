/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/WebRTC/RTCDataChannel.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <LibWebRTCClient/Client.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_data_channel.rs.
RTCDataChannel* web_rust_rtc_data_channel_create(JSVM*, JS::Realm*, u64 channel_id, FlatPtr label, bool ordered, i32 max_packet_life_time, i32 max_retransmits, FlatPtr protocol, bool negotiated, i32 id, Bindings::RTCDataChannelState);
void web_rust_rtc_data_channel_set_ready_state(RTCDataChannel*, Bindings::RTCDataChannelState);
bool web_rust_rtc_data_channel_binary_type_is_blob(RTCDataChannel const*);
void web_rust_rtc_data_channel_on_transport_event(RTCDataChannel*, RTCDataChannel::TransportEvent);
void web_rust_rtc_data_channel_on_message(JSVM*, RTCDataChannel*, ReadonlyBytes, bool is_text, FileAPI::Blob*);

// Called by Bindings/Rust/src/web_rtc/rtc_data_channel.rs.
bool web_rtc_data_channel_close(u64 channel_id);
void web_rtc_data_channel_send(u64 channel_id, ReadonlyBytes, bool is_text);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

static i32 optional_to_abi(Optional<u16> value)
{
    return value.has_value() ? static_cast<i32>(*value) : -1;
}

GC::Ref<RTCDataChannel> RTCDataChannel::create(JS::Realm& realm, u64 channel_id, Utf16String label, bool ordered, Optional<u16> max_packet_life_time, Optional<u16> max_retransmits, Utf16String protocol, bool negotiated, Optional<u16> id, Bindings::RTCDataChannelState ready_state)
{
    return *web_rust_rtc_data_channel_create(vm_abi(), &realm, channel_id, move(label).into_raw(), ordered, optional_to_abi(max_packet_life_time), optional_to_abi(max_retransmits), move(protocol).into_raw(), negotiated, optional_to_abi(id), ready_state);
}

void RTCDataChannel::set_ready_state(Bindings::RTCDataChannelState ready_state)
{
    web_rust_rtc_data_channel_set_ready_state(this, ready_state);
}

void RTCDataChannel::transport_event(TransportEvent event)
{
    web_rust_rtc_data_channel_on_transport_event(this, event);
}

void RTCDataChannel::message_received(ReadonlyBytes bytes, bool is_text, GC::Ptr<FileAPI::Blob> blob)
{
    web_rust_rtc_data_channel_on_message(vm_abi(), this, bytes, is_text, blob.ptr());
}

bool RTCDataChannel::binary_type_is_blob() const
{
    return web_rust_rtc_data_channel_binary_type_is_blob(this);
}

bool web_rtc_data_channel_close(u64 channel_id)
{
    auto* client = WebRTCAgent::the().existing_client();
    if (!client)
        return false;
    client->async_data_channel_close(channel_id);
    return true;
}

void web_rtc_data_channel_send(u64 channel_id, ReadonlyBytes bytes, bool is_text)
{
    auto* client = WebRTCAgent::the().client();
    if (!client)
        return;
    if (is_text)
        client->async_data_channel_send_text(channel_id, StringView { bytes });
    else
        client->async_data_channel_send_binary(channel_id, bytes);
}

}
