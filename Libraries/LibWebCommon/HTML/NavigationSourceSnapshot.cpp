/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/NavigationSourceSnapshot.h>

namespace Web::HTML {

NavigationSourceSnapshot create_navigation_source_snapshot_without_a_source_document()
{
    // 1. If sourceDocument is null, then return a new source snapshot params with
    return {
        // has transient activation
        //     true
        .has_transient_activation = true,
        // sandboxing flags
        //     an empty sandboxing flag set
        .sandboxing_flags = {},
        // allows downloading
        //     true
        .allows_downloading = true,
        // fetch client
        //     null
        .fetch_client = {},
        // source policy container
        //     a new policy container
        .source_policy_container = {
            .csp_list = {},
            .embedder_policy = {},
            .referrer_policy = ReferrerPolicy::DEFAULT_REFERRER_POLICY,
        },
        .browsing_context_group_has_multiple_contexts = false,
        .browsing_context_group_has_remote_contexts = false,
    };
}

}
