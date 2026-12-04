/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibCore/Handle.h>
#include <LibIPC/RawAttachment.h>

extern "C" {
bool ipc_handle_broker_park(u64 channel, IPC::RawAttachment const* attachments, size_t count, u64* token);
bool ipc_handle_broker_redeem(u64 token, size_t expected_count, IPC::RawAttachment* attachments);
void ipc_handle_broker_forget_channel(u64 channel);
void ipc_handle_broker_discard(u64 token);
// Writes the two ends of one connection to the two handles that are pointed at.
bool ipc_handle_broker_make_duplex_pipe(Core::Handle::NativeType* ends);
bool ipc_windows_take_over_startup_descriptor(Core::Handle::NativeType* handle);
}
