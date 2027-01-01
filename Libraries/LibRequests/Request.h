/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/MemoryStream.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/Variant.h>
#include <AK/WeakPtr.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCore/Notifier.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/File.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibURL/URL.h>

namespace Requests {

class RequestClient;

enum class StopReason : u8 {
    Stopped,
    // The client follows the redirect that is the response of the request.
    RedirectIsFollowed,
};

class ResponseData {
public:
    // A slice of a whole body, delivered with that whole body.
    struct FileBackedSlice {
        Core::ImmutableBytes slice;
        Core::ImmutableBytes payload;
    };

    static ResponseData from_bytes(ReadonlyBytes bytes) { return ResponseData { bytes }; }
    static ResponseData from_file_backed_payload(Core::ImmutableBytes const& payload, size_t offset, size_t length)
    {
        return ResponseData { FileBackedSlice { payload.slice(offset, length), payload } };
    }

    [[nodiscard]] ReadonlyBytes bytes() const
    {
        return m_data.visit(
            [](ReadonlyBytes bytes) { return bytes; },
            [](FileBackedSlice const& file_backed) { return file_backed.slice.bytes(); });
    }
    [[nodiscard]] FileBackedSlice const* file_backed_slice() const { return m_data.get_pointer<FileBackedSlice>(); }

private:
    explicit ResponseData(Variant<ReadonlyBytes, FileBackedSlice> data)
        : m_data(move(data))
    {
    }

    Variant<ReadonlyBytes, FileBackedSlice> m_data;
};

class ReadStream {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<ReadStream>> create(IPC::File reader);

    ~ReadStream();

    NonnullRefPtr<Core::Notifier> const& notifier() const { return m_notifier; }

    bool is_eof() const { return m_stream->is_eof(); }

    ErrorOr<Bytes> read_some(Bytes bytes) { return m_stream->read_some(bytes); }

private:
    ReadStream(NonnullOwnPtr<Stream> stream, NonnullRefPtr<Core::Notifier> notifier)
        : m_stream(move(stream))
        , m_notifier(move(notifier))
    {
    }

    NonnullOwnPtr<Stream> m_stream;
    NonnullRefPtr<Core::Notifier> m_notifier;
};

class Request : public RefCounted<Request>
    , public Weakable<Request> {
public:
    // The request waits for a client to start it.
    static NonnullRefPtr<Request> create() { return adopt_ref(*new Request); }
    void start(Badge<RequestClient>, RequestClient&, u64 request_id, Optional<RequestTransferLeaseKey>);
    // Ends a request that waits for a client as one whose RequestServer died.
    void fail_to_start();

    ~Request();

    u64 id() const { return m_request_id; }
    int request_server_client_id() const;
    RefPtr<RequestClient> client() const;
    bool redirected_by_extension() const { return m_redirected_by_extension; }
    ByteString const& http_version() const { return m_http_version; }
    // The URL that RequestServer requested, which is the response's URL, as RequestServer follows no redirects. It is
    // known once the response's headers have been received.
    Optional<URL::URL> const& response_url() const { return m_response_url; }
    bool stop(StopReason = StopReason::Stopped);
    void set_body_delivery_paused(bool);
    void resume_body_delivery();
    void resume_body_delivery_up_to(size_t);
    void release_transfer_lease();
    [[nodiscard]] bool has_transfer_lease() const { return m_transfer_lease.has_value(); }
    [[nodiscard]] Optional<RequestTransferLeaseKey> const& transfer_lease() const { return m_transfer_lease; }
    [[nodiscard]] bool has_file_backed_response_body() const;

    // Whether RequestServer has reported the request finished. Its response body may still be undelivered; e.g. while
    // body delivery is paused.
    [[nodiscard]] bool is_finished() const { return m_finished; }

    using BufferedRequestFinished = Function<void(u64 total_size, RequestTimingInfo const& timing_info, Optional<NetworkError> const& network_error, NonnullRefPtr<HTTP::HeaderList> response_headers, Optional<u32> response_code, Optional<String> reason_phrase, CacheState cache_state, Core::ImmutableBytes payload)>;

    // Configure the request such that the entirety of the response data is buffered. The callback receives that data and
    // the response headers all at once. Using this method is mutually exclusive with `set_unbuffered_data_received_callback`.
    void set_buffered_request_finished_callback(BufferedRequestFinished);

    using HeadersReceived = Function<void(NonnullRefPtr<HTTP::HeaderList> response_headers, Optional<u32> response_code, Optional<String> const& reason_phrase, CacheState cache_state)>;
    using DataReceived = Function<void(ResponseData data)>;
    using CachedBodyAvailable = Function<void(Core::ImmutableBytes data)>;
    using RequestFinished = Function<void(u64 total_size, RequestTimingInfo const& timing_info, Optional<NetworkError> network_error)>;
    using RequestStopped = Function<void()>;

    // Configure the request such that the response data is provided unbuffered as it is received. Using this method is
    // mutually exclusive with `set_buffered_request_finished_callback`.
    void set_unbuffered_request_callbacks(HeadersReceived, DataReceived, CachedBodyAvailable, RequestFinished);
    void set_stop_callback(RequestStopped);

    // Invoked instead of finishing the request if RequestServer dies before any of the response has arrived. The request
    // waits for a client again then. This happens once at most, as a request may be what brings RequestServer down.
    Function<void()> on_request_server_died_before_response;

    Function<void()> on_requires_network;
    Function<void(u64 bytes_sent)> on_upload_progress;

    enum class TeardownReason : u8 {
        Stopped,
        Transferred,
    };

    // Invoked at most once, when the request drops its delivery callbacks without a finish: a stop() or a transfer.
    Function<void(TeardownReason)> on_teardown;

    void did_finish(Badge<RequestClient>, u64 total_size, RequestTimingInfo const& timing_info, Optional<NetworkError> const& network_error);
    void did_receive_headers(Badge<RequestClient>, URL::URL url, NonnullRefPtr<HTTP::HeaderList> response_headers, Optional<u32> response_code, Optional<String> const& reason_phrase, CacheState cache_state, ByteString http_version, bool redirected_by_extension);
    void did_transfer(Badge<RequestClient>);

    void set_response_pipe(Badge<RequestClient>, IPC::File);
    void set_request_body_file(Badge<RequestClient>, Core::Handle, u64 offset, u64 size);
    void set_request_cached_body_file(Badge<RequestClient>, Core::Handle, u64 offset, u64 size);

private:
    Request() = default;

    class CallbackScope;

    void attach_read_stream();
    void set_up_internal_stream_data(DataReceived on_data_available);
    void tear_down();
    void tear_down_and_report(TeardownReason);
    void finish_teardown();
    void enter_callback();
    void leave_callback();
    void account_body_delivery(size_t byte_count);
    [[nodiscard]] bool has_undelivered_file_backed_bytes() const;
    void deliver_file_backed_payload();
    void schedule_file_backed_delivery();

    WeakPtr<RequestClient> m_client;
    u64 m_request_id { 0 };
    Optional<RequestTransferLeaseKey> m_transfer_lease;
    Optional<IPC::File> m_response_pipe;
    bool m_response_pipe_is_owned_by_read_stream { false };

    enum class Mode {
        Buffered,
        Unbuffered,
        Unknown,
    };
    Mode m_mode { Mode::Unknown };

    HeadersReceived on_headers_received;
    RequestFinished on_finish;
    RequestStopped m_on_stop;

    struct InternalBufferedData {
        AK_ALLOC_WITH_KMALLOC;

        InternalBufferedData();

        AllocatingMemoryStream payload_stream;
        NonnullRefPtr<HTTP::HeaderList> response_headers;
        Optional<u32> response_code;
        Optional<String> reason_phrase;
        CacheState cache_state { CacheState::NotCached };
        Optional<Core::ImmutableBytes> payload;
    };

    struct InternalStreamData {
        AK_ALLOC_WITH_KMALLOC;

        InternalStreamData() { }

        OwnPtr<ReadStream> read_stream;
        RefPtr<Core::Notifier> read_notifier;
        u64 total_size { 0 };
        u64 delivered_size { 0 };
        Optional<NetworkError> network_error;
        bool request_done { false };
        RequestTimingInfo timing_info;
        DataReceived on_data_available;
        CachedBodyAvailable on_cached_body_available;
        Function<void()> on_finish {};
        bool user_finish_called { false };
        Optional<Core::ImmutableBytes> file_backed_payload;
        size_t file_backed_delivery_offset { 0 };
        bool file_backed_delivery_scheduled { false };
        Optional<Core::ImmutableBytes> cached_payload;
        Optional<size_t> body_delivery_remaining_byte_count;
    };

    OwnPtr<InternalBufferedData> m_internal_buffered_data;
    OwnPtr<InternalStreamData> m_internal_stream_data;
    Optional<NetworkError> m_body_delivery_error;
    bool m_body_delivery_paused { false };
    bool m_finished { false };
    u32 m_callback_depth { 0 };
    bool m_teardown_pending { false };
    bool m_redirected_by_extension { false };
    ByteString m_http_version;
    Optional<URL::URL> m_response_url;
};

}
