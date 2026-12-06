/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibIPC/Forward.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::DOM {

// The origin and internal ancestor origin objects list of a document's container document.
struct ContainerDocumentOrigins {
    URL::Origin origin;
    Vector<URL::Origin> internal_ancestor_origin_objects_list;
};

WEBCOMMON_API Vector<URL::Origin> internal_ancestor_origin_objects_list_creation_steps(URL::Origin const& document_origin, Optional<ContainerDocumentOrigins> const& container_document, ReferrerPolicy::ReferrerPolicy);

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::DOM::ContainerDocumentOrigins const&);

template<>
WEBCOMMON_API ErrorOr<Web::DOM::ContainerDocumentOrigins> decode(Decoder&);

}
