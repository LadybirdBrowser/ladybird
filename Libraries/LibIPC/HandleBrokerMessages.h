/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCore/AccessBroker.h>
#include <LibIPC/Forward.h>
#include <LibIPC/HandleBroker.h>

namespace IPC {

enum class HandleBrokerOperation : u8 {
    Park,
    Redeem,
    ForgetChannel,
    Discard,
    // Makes a pipe in the Browser and gives the requester both of its ends.
    MakePipe,
    // Opens a file or a directory in the Browser, if the sandbox of the requester lets the requester have it.
    OpenFile,
    // Opens the device that sockets are polled through.
    OpenSocketPoller,
};

// A path is as long as the system lets one be, in bytes of UTF-8.
static constexpr size_t MAX_HANDLE_BROKER_PATH_SIZE = 32767 * 3;

// A handle is named by its value in the requester's process; the Browser copies it out of or into that process.
struct HandleBrokerHandle {
    u64 value { 0 };
    Attachment::Kind kind { Attachment::Kind::Handle };
};

struct HandleBrokerRequest {
    HandleBrokerOperation operation { HandleBrokerOperation::Park };
    HandleBrokerToken token { 0 };
    HandleBrokerChannel channel { 0 };
    Vector<HandleBrokerHandle> handles;
    // The pipe that MakePipe makes.
    HandleBroker::Pipe pipe { HandleBroker::Pipe::Duplex };
    // What OpenFile opens, and what for.
    ByteString path;
    Core::AccessBroker::File file { Core::AccessBroker::File::Contents };
};

struct HandleBrokerResponse {
    HandleBrokerOperation operation { HandleBrokerOperation::Park };
    // An errno value, or zero.
    i32 error { 0 };
    HandleBrokerToken token { 0 };
    Vector<HandleBrokerHandle> handles;
};

template<>
ErrorOr<void> encode(Encoder&, HandleBrokerRequest const&);

template<>
ErrorOr<HandleBrokerRequest> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, HandleBrokerResponse const&);

template<>
ErrorOr<HandleBrokerResponse> decode(Decoder&);

}
