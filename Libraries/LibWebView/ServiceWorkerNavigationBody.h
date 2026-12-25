/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Weakable.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventChannel.h>
#include <LibIPC/ChannelEnd.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

class ServiceWorkerResponseBodySinkEndpoint;

namespace WebView {

// The body of a response that a service worker gave the fetch event of a navigation, which the service worker's
// process delivers through a channel. Letting go of the body cancels it.
class WEBVIEW_API ServiceWorkerNavigationBody final
    : public RefCounted<ServiceWorkerNavigationBody>
    , public Weakable<ServiceWorkerNavigationBody> {
public:
    static ErrorOr<NonnullRefPtr<ServiceWorkerNavigationBody>> create(IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint> const&);
    ~ServiceWorkerNavigationBody();

    // Runs the steps once byte_count bytes are here or the body has ended, with nothing for a body that failed.
    void read_prefix(size_t byte_count, Function<void(Optional<ReadonlyBytes>)> steps);

    void read_to_end(Function<void(ReadonlyBytes)> on_bytes, Function<void(bool succeeded)> on_end);

    // Returns nothing for a body that failed, or that was taken before.
    Optional<Web::HTML::NavigationDocumentResponseBody> take_for_document();

private:
    class Connection;

    ServiceWorkerNavigationBody() = default;

    void did_read_bytes(ByteBuffer);
    void did_end(bool succeeded);
    void run_waiting_steps();
    void close();

    RefPtr<Connection> m_connection;
    ByteBuffer m_bytes;
    Optional<bool> m_ended;
    u64 m_allowed_byte_count { 0 };

    size_t m_prefix_byte_count { 0 };
    Function<void(Optional<ReadonlyBytes>)> m_prefix_steps;
    Function<void(ReadonlyBytes)> m_on_bytes;
    Function<void(bool succeeded)> m_on_end;
};

// The response that a fetch event of the Hub settled with, if any. It has no body here, and response_body is set to the
// one that the service worker gave it.
RefPtr<Web::Fetch::Infrastructure::Response> response_from_fetch_event_result(Web::ServiceWorker::FetchEventResult&, URL::Origin const& served_origin, BlobURLStore const*, RefPtr<ServiceWorkerNavigationBody>& response_body);

}
