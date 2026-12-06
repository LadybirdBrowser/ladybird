/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/DOM/AncestorOrigins.h>

namespace Web::DOM {

// https://html.spec.whatwg.org/multipage/dom.html#internal-ancestor-origin-objects-list-creation-steps
// NB: These take origins instead of documents, as the container document can be hosted by another process.
Vector<URL::Origin> internal_ancestor_origin_objects_list_creation_steps(URL::Origin const& document_origin, Optional<ContainerDocumentOrigins> const& container_document, ReferrerPolicy::ReferrerPolicy referrer_policy)
{
    // 1. Let output be « ».
    Vector<URL::Origin> output;

    // 2. Let parentDoc be document's container document.
    // AD-HOC: A document that is being created is not the active document of a navigable yet, so it has no container
    //         document. The caller passes that of the navigable the document is created for.
    //         See https://github.com/whatwg/html/issues/13066
    auto const& parent_doc = container_document;

    // 3. If parentDoc is null, then return output.
    if (!parent_doc.has_value())
        return output;

    // 4. Assert: parentDoc is fully active.
    // NB: Only the process hosting parentDoc knows this.

    // 5. Let ancestorOrigins be parentDoc's internal ancestor origin objects list.
    auto const& ancestor_origins = parent_doc->internal_ancestor_origin_objects_list;

    // 6. Assert: ancestorOrigins is not null.
    // NB: ContainerDocumentOrigins always has a list.

    // 7. Let masked be false.
    auto masked = false;

    // 8. If referrerPolicy is "no-referrer", then set masked to true.
    if (referrer_policy == ReferrerPolicy::ReferrerPolicy::NoReferrer)
        masked = true;

    // 9. Otherwise, if referrerPolicy is "same-origin" and parentDoc's origin is not same origin with document's origin, then set masked to true.
    else if (referrer_policy == ReferrerPolicy::ReferrerPolicy::SameOrigin && !parent_doc->origin.is_same_origin(document_origin))
        masked = true;

    // 10. If masked is true, then append a new opaque origin to output.
    if (masked)
        output.append(URL::Origin::create_opaque());

    // 11. Otherwise, append parentDoc's origin to output.
    else
        output.append(parent_doc->origin);

    // 12. For each ancestorOrigin of ancestorOrigins:
    for (auto const& ancestor_origin : ancestor_origins) {
        // 1. If masked is true and ancestorOrigin is same origin with parentDoc's origin, then append a new opaque origin to output and continue.
        if (masked && ancestor_origin.is_same_origin(parent_doc->origin)) {
            output.append(URL::Origin::create_opaque());
            continue;
        }

        // 2. Append ancestorOrigin to output and set masked to false.
        output.append(ancestor_origin);
        masked = false;
    }

    // 13. Return output.
    return output;
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::DOM::ContainerDocumentOrigins const& origins)
{
    TRY(encoder.encode(origins.origin));
    return encoder.encode(origins.internal_ancestor_origin_objects_list);
}

template<>
ErrorOr<Web::DOM::ContainerDocumentOrigins> decode(Decoder& decoder)
{
    return Web::DOM::ContainerDocumentOrigins {
        .origin = TRY(decoder.decode<URL::Origin>()),
        .internal_ancestor_origin_objects_list = TRY(decoder.decode<Vector<URL::Origin>>()),
    };
}

}
