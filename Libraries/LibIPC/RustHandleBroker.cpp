/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/HandleBroker.h>
#include <LibIPC/RustHandleBroker.h>
#include <LibIPC/StartupTransport.h>

bool ipc_handle_broker_park(u64 channel, IPC::RawAttachment const* raw_attachments, size_t count, u64* token)
{
    auto attachments = IPC::adopt_raw_attachments({ raw_attachments, count });

    auto parked = IPC::HandleBroker::the().park(channel, move(attachments));
    if (parked.is_error()) {
        dbgln("Rust IPC: Could not park attachments: {}", parked.error());
        return false;
    }
    *token = parked.value();
    return true;
}

bool ipc_handle_broker_redeem(u64 token, size_t expected_count, IPC::RawAttachment* raw_attachments)
{
    auto attachments = IPC::HandleBroker::the().redeem(token);
    if (attachments.is_error() || attachments.value().size() != expected_count)
        return false;
    auto raw = IPC::release_raw_attachments(attachments.release_value());
    for (size_t i = 0; i < expected_count; ++i)
        raw_attachments[i] = raw[i];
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

bool ipc_handle_broker_make_duplex_pipe(Core::Handle::NativeType* ends)
{
    auto pipe = IPC::HandleBroker::the().make_pipe(IPC::HandleBroker::Pipe::Duplex);
    if (pipe.is_error()) {
        dbgln("Rust IPC: Could not make a pipe: {}", pipe.error());
        return false;
    }
    ends[0] = pipe.value()[0].release();
    ends[1] = pipe.value()[1].release();
    return true;
}

bool ipc_windows_take_over_startup_descriptor(Core::Handle::NativeType* handle)
{
    auto taken = IPC::take_over_startup_descriptor();
    if (taken.is_error()) {
        warnln("Rust IPC: {}", taken.error());
        return false;
    }
    if (!taken.value().is_overlapped()) {
        warnln("Rust IPC: The startup pipe was not opened for overlapped I/O");
        return false;
    }
    *handle = taken.value().release();
    return true;
}
