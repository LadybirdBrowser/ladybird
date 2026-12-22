/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/StructuredSerialize.h>

namespace Web::HTML {

extern "C" {
void* web_rust_message_port_create(EnvironmentSettingsObject&);
void web_rust_message_port_entangle(void* port, void* remote_port);
void web_rust_message_port_set_message_event_target(void* port, DOM::EventTarget*);
void web_rust_message_port_enable(void* port);
size_t web_rust_message_port_pending_outgoing_message_count(void* port);
void web_rust_message_port_disentangle_ports_of_environment(EnvironmentSettingsObject&);
bool web_rust_message_port_transfer_steps(EnvironmentSettingsObject&, void* port, bool may_leave_process, TransferDataEncoder** out_data_holder, u64* out_parked_end_token);
void web_rust_message_port_give_up_on_parked_end(u64 token);
void* web_rust_message_port_transfer_receiving_steps(EnvironmentSettingsObject&, TransferDataEncoder*);
}

GC::Ref<MessagePort> MessagePort::create(EnvironmentSettingsObject& settings_object)
{
    return GC::Ref { *static_cast<MessagePort*>(web_rust_message_port_create(settings_object)) };
}

GC::Ref<MessagePort> MessagePort::create_from_transfer(EnvironmentSettingsObject& settings_object, TransferDataEncoder&& data_holder)
{
    return *static_cast<MessagePort*>(web_rust_message_port_transfer_receiving_steps(settings_object, new TransferDataEncoder(move(data_holder))));
}

void MessagePort::disentangle_ports_of_environment(EnvironmentSettingsObject& environment)
{
    web_rust_message_port_disentangle_ports_of_environment(environment);
}

void MessagePort::entangle_with(MessagePort& remote_port)
{
    web_rust_message_port_entangle(this, &remote_port);
}

void MessagePort::set_message_event_target(DOM::EventTarget& target)
{
    web_rust_message_port_set_message_event_target(this, &target);
}

void MessagePort::enable()
{
    web_rust_message_port_enable(this);
}

WebIDL::ExceptionOr<MessagePort::TransferredToWorker> MessagePort::transfer_to_worker(EnvironmentSettingsObject& settings_object, WorkerMayBeInOtherProcess worker_may_be_in_other_process)
{
    TransferDataEncoder* data_holder = nullptr;
    u64 parked_end_token = 0;
    if (!web_rust_message_port_transfer_steps(settings_object, this, worker_may_be_in_other_process == WorkerMayBeInOtherProcess::Yes, &data_holder, &parked_end_token))
        return WebIDL::PendingJavaScriptException {};
    TransferredToWorker result { move(*data_holder), parked_end_token };
    delete data_holder;
    return result;
}

void MessagePort::give_up_on_parked_end(u64 parked_end_token)
{
    web_rust_message_port_give_up_on_parked_end(parked_end_token);
}

size_t MessagePort::pending_outgoing_message_count() const
{
    return web_rust_message_port_pending_outgoing_message_count(const_cast<MessagePort*>(this));
}

}
