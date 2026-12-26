/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/DocumentStateClient.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/SerializedPolicyContainer.h>
#include <LibWebCommon/HTML/UserAgentInitiated.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

struct BoxedDocumentResource {
    AK_ALLOC_WITH_KMALLOC;

    DocumentResource resource;
};

// NB: Rust allocates and counts references to a document state, see Rust/src/html/document_state.rs.
class WEB_API DocumentState final {
    AK_MAKE_NONCOPYABLE(DocumentState);
    AK_MAKE_NONMOVABLE(DocumentState);

public:
    static NonnullRefPtr<DocumentState> create(CrossProcessId);

    DocumentState() = delete;
    ~DocumentState() = delete;

    void ref() const;
    void unref() const;

    using Client = DocumentStateClient;

    [[nodiscard]] Optional<UniqueNodeID> document_id() const { return m_state.document_id; }
    void set_document_id(Optional<UniqueNodeID> document_id) { m_state.document_id = document_id; }

    [[nodiscard]] CrossProcessId cross_process_id() const { return m_state.cross_process_id; }

    [[nodiscard]] Variant<SerializedPolicyContainer, Client> history_policy_container() const;
    void set_history_policy_container(Variant<SerializedPolicyContainer, Client>);

    [[nodiscard]] Fetch::Infrastructure::Request::ReferrerType request_referrer() const;
    void set_request_referrer(Fetch::Infrastructure::Request::ReferrerType const&);

    [[nodiscard]] ReferrerPolicy::ReferrerPolicy request_referrer_policy() const { return m_state.request_referrer_policy; }
    void set_request_referrer_policy(ReferrerPolicy::ReferrerPolicy request_referrer_policy) { m_state.request_referrer_policy = request_referrer_policy; }

    [[nodiscard]] Optional<URL::Origin> initiator_origin() const;
    void set_initiator_origin(Optional<URL::Origin> const&);

    [[nodiscard]] Optional<URL::Origin> origin() const;
    void set_origin(Optional<URL::Origin> const&);

    [[nodiscard]] Optional<URL::URL> about_base_url() const;
    void set_about_base_url(Optional<URL::URL> const&);

    [[nodiscard]] DocumentResource resource() const;
    void set_resource(DocumentResource);

    [[nodiscard]] HTTP::Cookie::SameSiteStatus navigation_same_site_status() const { return m_state.navigation_same_site_status; }
    void set_navigation_same_site_status(HTTP::Cookie::SameSiteStatus status) { m_state.navigation_same_site_status = status; }

    [[nodiscard]] bool reload_pending() const { return m_state.reload_pending; }
    void set_reload_pending(bool reload_pending) { m_state.reload_pending = reload_pending; }

    [[nodiscard]] bool reload_bypasses_cache() const { return m_state.reload_bypasses_cache; }
    void set_reload_bypasses_cache(bool reload_bypasses_cache) { m_state.reload_bypasses_cache = reload_bypasses_cache; }

    [[nodiscard]] bool ever_populated() const { return m_state.ever_populated; }
    void set_ever_populated(bool ever_populated) { m_state.ever_populated = ever_populated; }

    [[nodiscard]] UserAgentInitiated user_agent_initiated() const { return m_state.user_agent_initiated; }
    void set_user_agent_initiated(UserAgentInitiated user_agent_initiated) { m_state.user_agent_initiated = user_agent_initiated; }

    [[nodiscard]] Utf16String const& navigable_target_name() const { return m_state.navigable_target_name; }
    void set_navigable_target_name(Utf16String navigable_target_name) { m_state.navigable_target_name = move(navigable_target_name); }

private:
    DOM::RustFFI::DocumentState m_state;
};

}
