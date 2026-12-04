/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/NeverDestroyed.h>
#include <AK/Random.h>
#include <AK/Utf16View.h>
#include <LibCore/System.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/HandleBroker.h>
#include <LibIPC/HandleBrokerMessages.h>
#include <LibIPC/Limits.h>
#include <LibIPC/Message.h>
#include <LibIPC/RustFFI.h>
#include <fcntl.h>

#include <AK/Windows.h>

namespace IPC {

static NeverDestroyed<Mutex> s_installed_broker_mutex;
static NeverDestroyed<OwnPtr<HandleBroker>> s_installed_broker;

static constexpr size_t MAX_HANDLE_BROKER_MESSAGE_SIZE = sizeof(HandleBrokerOperation) + sizeof(HandleBrokerToken) + sizeof(HandleBrokerChannel) + sizeof(u32) + MAX_MESSAGE_FD_COUNT_WITH_SHARED_MEMORY * (sizeof(u64) + sizeof(u32)) + sizeof(HandleBroker::Pipe) + sizeof(u32) + MAX_HANDLE_BROKER_PATH_SIZE + sizeof(Core::AccessBroker::File);
static_assert(MAX_HANDLE_BROKER_MESSAGE_SIZE <= MAX_INLINE_PAYLOAD_SIZE_ON_WINDOWS);

HandleBroker& HandleBroker::the()
{
    MutexLocker locker(*s_installed_broker_mutex);
    if (!*s_installed_broker)
        *s_installed_broker = make<LocalHandleBroker>();
    return **s_installed_broker;
}

void HandleBroker::install(NonnullOwnPtr<HandleBroker> broker)
{
    MutexLocker locker(*s_installed_broker_mutex);
    VERIFY(!*s_installed_broker);
    *s_installed_broker = move(broker);
}

static ErrorOr<void> encode_handles(Encoder& encoder, Vector<HandleBrokerHandle> const& handles)
{
    TRY(encoder.encode(static_cast<u32>(handles.size())));
    for (auto const& handle : handles) {
        TRY(encoder.encode(handle.value));
        TRY(encoder.encode(to_underlying(handle.kind)));
    }
    return {};
}

static ErrorOr<Vector<HandleBrokerHandle>> decode_handles(Decoder& decoder)
{
    auto count = TRY(decoder.decode<u32>());
    if (count > MAX_MESSAGE_FD_COUNT_WITH_SHARED_MEMORY)
        return Error::from_string_literal("Handle broker message names too many handles");

    Vector<HandleBrokerHandle> handles;
    TRY(handles.try_ensure_capacity(count));
    for (u32 i = 0; i < count; ++i) {
        auto value = TRY(decoder.decode<u64>());
        auto kind = TRY(decoder.decode<u32>());
        if (kind > to_underlying(Attachment::Kind::OverlappedHandle))
            return Error::from_string_literal("Handle broker message names a handle of an unknown kind");
        handles.unchecked_append({ value, static_cast<Attachment::Kind>(kind) });
    }
    return handles;
}

static ErrorOr<HandleBrokerOperation> decode_operation(Decoder& decoder)
{
    auto operation = TRY(decoder.decode<u8>());
    if (operation > to_underlying(HandleBrokerOperation::OpenSocketPoller))
        return Error::from_string_literal("Unknown handle broker operation");
    return static_cast<HandleBrokerOperation>(operation);
}

static ErrorOr<Core::AccessBroker::File> decode_file(Decoder& decoder)
{
    auto file = TRY(decoder.decode<u8>());
    if (file > to_underlying(Core::AccessBroker::File::Attributes))
        return Error::from_string_literal("Unknown way to open a file through the handle broker");
    return static_cast<Core::AccessBroker::File>(file);
}

static ErrorOr<HandleBroker::Pipe> decode_pipe(Decoder& decoder)
{
    auto pipe = TRY(decoder.decode<u8>());
    if (pipe > to_underlying(HandleBroker::Pipe::ReadNotification))
        return Error::from_string_literal("Unknown handle broker pipe");
    return static_cast<HandleBroker::Pipe>(pipe);
}

template<>
ErrorOr<void> encode(Encoder& encoder, HandleBrokerRequest const& request)
{
    TRY(encoder.encode(to_underlying(request.operation)));
    TRY(encoder.encode(request.token));
    TRY(encoder.encode(request.channel));
    TRY(encode_handles(encoder, request.handles));
    TRY(encoder.encode(to_underlying(request.pipe)));
    TRY(encoder.encode(request.path));
    return encoder.encode(to_underlying(request.file));
}

template<>
ErrorOr<HandleBrokerRequest> decode(Decoder& decoder)
{
    HandleBrokerRequest request;
    request.operation = TRY(decode_operation(decoder));
    request.token = TRY(decoder.decode<HandleBrokerToken>());
    request.channel = TRY(decoder.decode<HandleBrokerChannel>());
    request.handles = TRY(decode_handles(decoder));
    request.pipe = TRY(decode_pipe(decoder));
    request.path = TRY(decoder.decode<ByteString>());
    if (request.path.length() > MAX_HANDLE_BROKER_PATH_SIZE)
        return Error::from_string_literal("Handle broker message names a path that is too long");
    request.file = TRY(decode_file(decoder));
    return request;
}

template<>
ErrorOr<void> encode(Encoder& encoder, HandleBrokerResponse const& response)
{
    TRY(encoder.encode(to_underlying(response.operation)));
    TRY(encoder.encode(response.error));
    TRY(encoder.encode(response.token));
    return encode_handles(encoder, response.handles);
}

template<>
ErrorOr<HandleBrokerResponse> decode(Decoder& decoder)
{
    HandleBrokerResponse response;
    response.operation = TRY(decode_operation(decoder));
    response.error = TRY(decoder.decode<i32>());
    response.token = TRY(decoder.decode<HandleBrokerToken>());
    response.handles = TRY(decode_handles(decoder));
    return response;
}

ErrorOr<HandleBrokerToken> LocalHandleBroker::park(HandleBrokerChannel channel, Vector<Attachment> attachments)
{
    return park_on_behalf_of(Core::System::getpid(), channel, move(attachments));
}

ErrorOr<HandleBrokerToken> LocalHandleBroker::park_on_behalf_of(pid_t owner, HandleBrokerChannel channel, Vector<Attachment> attachments)
{
    MutexLocker locker(m_mutex);

    // Whoever holds a token may redeem it, so it must not be guessable. Zero stands for no token.
    HandleBrokerToken token = 0;
    while (token == 0 || m_parked_attachments.contains(token))
        token = get_random<HandleBrokerToken>();

    TRY(m_parked_attachments.try_set(token, ParkedAttachments { owner, channel, move(attachments) }));
    return token;
}

ErrorOr<Vector<Attachment>> LocalHandleBroker::redeem(HandleBrokerToken token)
{
    MutexLocker locker(m_mutex);
    auto parked_attachments = m_parked_attachments.take(token);
    if (!parked_attachments.has_value())
        return Error::from_errno(ENOENT);
    return move(parked_attachments->attachments);
}

void LocalHandleBroker::forget_channel(HandleBrokerChannel channel)
{
    forget_channel_of(Core::System::getpid(), channel);
}

void LocalHandleBroker::forget_channel_of(pid_t owner, HandleBrokerChannel channel)
{
    MutexLocker locker(m_mutex);
    m_parked_attachments.remove_all_matching([&](auto const&, auto const& parked_attachments) {
        return parked_attachments.owner == owner && parked_attachments.channel == channel;
    });
}

void LocalHandleBroker::discard(HandleBrokerToken token)
{
    discard_of(Core::System::getpid(), token);
}

void LocalHandleBroker::discard_of(pid_t owner, HandleBrokerToken token)
{
    MutexLocker locker(m_mutex);
    auto parked_attachments = m_parked_attachments.find(token);
    if (parked_attachments != m_parked_attachments.end() && parked_attachments->value.owner == owner)
        m_parked_attachments.remove(parked_attachments);
}

ErrorOr<Array<Core::Handle, 2>> LocalHandleBroker::make_pipe(Pipe pipe)
{
    switch (pipe) {
    case Pipe::Duplex:
        return Core::System::duplex_pipe();
    case Pipe::ReadNotification:
        return Core::System::pipe2(O_CLOEXEC);
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<NonnullOwnPtr<HandleBrokerClient>> HandleBrokerClient::create(Core::Handle channel_handle)
{
    auto* channel = FFI::ipc_blocking_channel_create(channel_handle.release());
    if (!channel)
        return Error::from_string_literal("Unable to open the channel to the handle broker");
    return adopt_own(*new HandleBrokerClient(channel));
}

HandleBrokerClient::HandleBrokerClient(FFI::RustBlockingChannel* channel)
    : m_channel(channel)
{
}

HandleBrokerClient::~HandleBrokerClient()
{
    FFI::ipc_blocking_channel_destroy(m_channel);
}

ErrorOr<HandleBrokerToken> HandleBrokerClient::park(HandleBrokerChannel channel, Vector<Attachment> attachments)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::Park;
    request.channel = channel;
    TRY(request.handles.try_ensure_capacity(attachments.size()));
    for (auto const& attachment : attachments)
        request.handles.unchecked_append({ attachment.native(), attachment.kind() });

    // The attachments stay open until the response confirms that the Browser holds copies of them.
    auto response = TRY(exchange(request));
    return response.token;
}

ErrorOr<Vector<Attachment>> HandleBrokerClient::redeem(HandleBrokerToken token)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::Redeem;
    request.token = token;
    auto response = TRY(exchange(request));

    Vector<Attachment> attachments;
    TRY(attachments.try_ensure_capacity(response.handles.size()));
    for (auto const& handle : response.handles)
        attachments.unchecked_append(TRY(Attachment::adopt_native(handle.value, to_underlying(handle.kind))));
    return attachments;
}

void HandleBrokerClient::forget_channel(HandleBrokerChannel channel)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::ForgetChannel;
    request.channel = channel;
    if (auto result = exchange(request); result.is_error())
        dbgln("HandleBrokerClient: Could not forget channel {}: {}", channel, result.error());
}

void HandleBrokerClient::discard(HandleBrokerToken token)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::Discard;
    request.token = token;
    if (auto result = exchange(request); result.is_error())
        dbgln("HandleBrokerClient: Could not discard token: {}", result.error());
}

static Core::Handle adopt_handle_value(u64 value, Core::Handle::IO io = Core::Handle::IO::Synchronous)
{
    return Core::Handle::adopt(reinterpret_cast<HANDLE>(static_cast<uintptr_t>(value)), io);
}

ErrorOr<Array<Core::Handle, 2>> HandleBrokerClient::make_pipe(Pipe pipe)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::MakePipe;
    request.pipe = pipe;
    auto response = TRY(exchange(request));

    if (response.handles.size() != 2) {
        for (auto const& handle : response.handles)
            (void)adopt_handle_value(handle.value);
        return Error::from_string_literal("The handle broker did not answer with the two ends of a pipe");
    }
    auto write_end_io = pipe == Pipe::Duplex ? Core::Handle::IO::Overlapped : Core::Handle::IO::Synchronous;
    return Array<Core::Handle, 2> { adopt_handle_value(response.handles[0].value, Core::Handle::IO::Overlapped), adopt_handle_value(response.handles[1].value, write_end_io) };
}

ErrorOr<Core::Handle> HandleBrokerClient::take_the_one_handle(HandleBrokerResponse const& response, Core::Handle::IO io)
{
    if (response.handles.size() != 1) {
        for (auto const& handle : response.handles)
            (void)adopt_handle_value(handle.value);
        return Error::from_string_literal("The handle broker did not answer with one handle");
    }
    return adopt_handle_value(response.handles[0].value, io);
}

// The path as it reads from the root of a drive or a share. The Browser cannot tell where any other path starts, as that
// depends on the directory that this process is in.
static ErrorOr<ByteString> absolute_path(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));
    Vector<wchar_t> absolute_path;
    TRY(absolute_path.try_resize(MAX_PATH));
    for (;;) {
        auto length = GetFullPathNameW(wide_path.data(), static_cast<DWORD>(absolute_path.size()), absolute_path.data(), nullptr);
        if (length == 0)
            return Error::from_windows_error();
        if (length < absolute_path.size())
            return Utf16View { reinterpret_cast<char16_t const*>(absolute_path.data()), length }.to_byte_string();
        TRY(absolute_path.try_resize(length));
    }
}

ErrorOr<Core::Handle> HandleBrokerClient::open_file(StringView path, Core::AccessBroker::File file)
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::OpenFile;
    request.path = TRY(absolute_path(path));
    if (request.path.length() > MAX_HANDLE_BROKER_PATH_SIZE)
        return Error::from_errno(ENAMETOOLONG);
    request.file = file;
    return take_the_one_handle(TRY(exchange(request)), Core::Handle::IO::Synchronous);
}

ErrorOr<Core::Handle> HandleBrokerClient::open_socket_poller()
{
    HandleBrokerRequest request;
    request.operation = HandleBrokerOperation::OpenSocketPoller;
    return take_the_one_handle(TRY(exchange(request)), Core::Handle::IO::Overlapped);
}

ErrorOr<HandleBrokerResponse> HandleBrokerClient::exchange(HandleBrokerRequest const& request)
{
    MessageBuffer buffer;
    Encoder encoder(buffer);
    TRY(encoder.encode(request));

    Optional<ErrorOr<HandleBrokerResponse>> response;
    auto take_response = [](void* response, ReadonlyBytes bytes) {
        FixedMemoryStream stream { bytes };
        Queue<Attachment> attachments;
        Decoder decoder { stream, attachments };
        *static_cast<Optional<ErrorOr<HandleBrokerResponse>>*>(response) = decoder.decode<HandleBrokerResponse>();
    };
    if (!FFI::ipc_blocking_channel_exchange(m_channel, buffer.data().span(), &response, take_response))
        return Error::from_string_literal("The handle broker is gone");

    auto decoded_response = TRY(response.release_value());
    if (decoded_response.error != 0)
        return Error::from_errno(decoded_response.error);
    if (decoded_response.operation != request.operation)
        return Error::from_string_literal("The handle broker answered a different request");
    return decoded_response;
}

}
