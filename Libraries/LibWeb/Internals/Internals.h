/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibWeb/Export.h>

namespace Web::Internals {

WEB_API void set_echo_server_port(u16 port);
WEB_API void set_https_echo_server_port(u16 port);

}
