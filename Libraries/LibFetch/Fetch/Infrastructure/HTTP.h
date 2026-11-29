/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibFetch/Export.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Fetch/Infrastructure/RedirectTaint.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironment.h>

namespace Web::Fetch::Infrastructure {

class Request;

// The default value takes the site-compatibility rules of a top-level site and of the site of the document or worker.
[[nodiscard]] FETCH_API String default_user_agent_value(LoaderConfig const&, URL::Origin const& top_level_origin, URL::Origin const& origin);
[[nodiscard]] FETCH_API String default_user_agent_value(LoaderConfig const&, HTML::SerializedEnvironment const&, URL::Origin const& origin);
[[nodiscard]] FETCH_API String default_user_agent_value(LoaderConfig const&, Request const&);

}
