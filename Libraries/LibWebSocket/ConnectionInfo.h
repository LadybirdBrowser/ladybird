/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibHTTP/HeaderList.h>
#include <LibURL/URL.h>

namespace WebSocket {

class ConnectionInfo final {
public:
    ConnectionInfo(URL::URL);
    ConnectionInfo(ConnectionInfo const&);
    ConnectionInfo(ConnectionInfo&&);
    ConnectionInfo& operator=(ConnectionInfo const&);
    ConnectionInfo& operator=(ConnectionInfo&&);
    ~ConnectionInfo();

    URL::URL const& url() const { return m_url; }

    ByteString const& origin() const { return m_origin; }
    void set_origin(ByteString origin) { m_origin = move(origin); }

    HTTP::HeaderList const& headers() const { return m_headers; }
    void set_headers(NonnullRefPtr<HTTP::HeaderList> headers) { m_headers = move(headers); }

private:
    URL::URL m_url;
    ByteString m_origin;
    NonnullRefPtr<HTTP::HeaderList> m_headers;
};

}
