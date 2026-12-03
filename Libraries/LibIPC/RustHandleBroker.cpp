/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/HandleBroker.h>
#include <LibIPC/RustHandleBroker.h>
#include <LibIPC/StartupTransport.h>

bool ipc_handle_broker_park(u64 channel, int const* descriptors, size_t count, u64* token)
{
    Vector<IPC::Attachment> attachments;
    attachments.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        attachments.unchecked_append(IPC::Attachment::from_fd(descriptors[i]));

    auto parked = IPC::HandleBroker::the().park(channel, move(attachments));
    if (parked.is_error()) {
        dbgln("Rust IPC: Could not park attachments: {}", parked.error());
        return false;
    }
    *token = parked.value();
    return true;
}

bool ipc_handle_broker_redeem(u64 token, size_t expected_count, int* descriptors)
{
    auto attachments = IPC::HandleBroker::the().redeem(token);
    if (attachments.is_error() || attachments.value().size() != expected_count)
        return false;
    for (size_t i = 0; i < expected_count; ++i)
        descriptors[i] = attachments.value()[i].to_fd();
    return true;
}

void ipc_handle_broker_forget_channel(u64 channel)
{
    IPC::HandleBroker::the().forget_channel(channel);
}

void ipc_handle_broker_discard(u64 token)
{
    IPC::HandleBroker::the().discard(token);
}

bool ipc_handle_broker_make_duplex_pipe(int* ends)
{
    auto pipe = IPC::HandleBroker::the().make_pipe(IPC::HandleBroker::Pipe::Duplex);
    if (pipe.is_error()) {
        dbgln("Rust IPC: Could not make a pipe: {}", pipe.error());
        return false;
    }
    ends[0] = to_fd(pipe.value()[0].release());
    ends[1] = to_fd(pipe.value()[1].release());
    return true;
}

bool ipc_windows_take_over_startup_descriptor(int* descriptor)
{
    auto taken = IPC::take_over_startup_descriptor();
    if (taken.is_error()) {
        warnln("Rust IPC: {}", taken.error());
        return false;
    }
    *descriptor = taken.value();
    return true;
}
