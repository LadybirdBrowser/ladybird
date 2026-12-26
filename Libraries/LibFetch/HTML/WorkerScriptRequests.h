/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibURL/URL.h>

namespace Web::HTML {

[[nodiscard]] FETCH_API NonnullRefPtr<Fetch::Infrastructure::Request> create_a_classic_worker_script_request(URL::URL, NonnullRefPtr<RemoteEnvironmentSettings const> fetch_client, Fetch::Infrastructure::Request::Destination);
[[nodiscard]] FETCH_API NonnullRefPtr<Fetch::Infrastructure::Request> create_a_module_worker_script_request(URL::URL, NonnullRefPtr<RemoteEnvironmentSettings const> fetch_client, Fetch::Infrastructure::Request::Destination, Fetch::Infrastructure::Request::CredentialsMode);

}
