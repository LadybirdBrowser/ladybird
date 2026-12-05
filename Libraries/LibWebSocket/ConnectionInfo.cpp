/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebSocket/ConnectionInfo.h>

namespace WebSocket {

ConnectionInfo::ConnectionInfo(URL::URL url)
    : m_url(move(url))
    , m_headers(HTTP::HeaderList::create())
{
}

ConnectionInfo::ConnectionInfo(ConnectionInfo const&) = default;
ConnectionInfo::ConnectionInfo(ConnectionInfo&&) = default;
ConnectionInfo& ConnectionInfo::operator=(ConnectionInfo const&) = default;
ConnectionInfo& ConnectionInfo::operator=(ConnectionInfo&&) = default;
ConnectionInfo::~ConnectionInfo() = default;

}
