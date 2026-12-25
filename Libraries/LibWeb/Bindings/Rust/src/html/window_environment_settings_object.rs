/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The algorithms of the environment settings object of a Window, https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects

use liburl_rust::Url;
use liburl_rust::origin::Origin;
use libweb_rust::html::environments::CrossOriginIsolationMode;

use crate::bindings::global_object::CppWindow;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:api-base-url
pub(crate) fn api_base_url(window: &CppWindow) -> Url {
    // Return the current base URL of window's associated Document.
    window.associated_document().base_url()
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-origin
pub(crate) fn origin(window: &CppWindow) -> Origin {
    // Return the origin of window's associated Document.
    window.associated_document().origin()
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-has-cross-site-ancestor
pub(crate) fn has_cross_site_ancestor(window: &CppWindow) -> bool {
    let document = window.associated_document();

    // AD-HOC: A document created for a navigation is not its navigable's active document yet when it processes the
    //         preloads of its Link headers, so its window has no navigable. Answer for the navigable it is created in,
    //         as its own fetches are answered once it is active.
    // NB: A fetch can outlive its document's navigable, for example when following a redirect after an iframe is
    //     removed. Without its ancestors, conservatively treat the environment as a third-party context.
    let Some(navigable) = document
        .navigable()
        .or_else(|| document.navigable_awaiting_activation())
    else {
        return true;
    };

    // 1. If window's navigable's parent is null, then return false.
    let Some(parent) = navigable.parent() else {
        return false;
    };

    // 2. Let parentDocument be window's navigable's parent's active document.
    // 3. If parentDocument's relevant settings object's has cross-site ancestor is true, then return true.
    if parent.active_document_has_cross_site_ancestor() {
        return true;
    }

    // 4. If parentDocument's origin is not same site with window's associated Document's origin, then return true.
    let parent_document_origin = parent
        .active_document_origin()
        .expect("the parent of a navigable has an active document");
    if !parent_document_origin.is_same_site(&document.origin()) {
        return true;
    }

    // 5. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-cross-origin-isolated-capability
pub(crate) fn cross_origin_isolated_capability(
    window: &CppWindow,
    agent_cluster_cross_origin_isolation_mode: CrossOriginIsolationMode,
) -> bool {
    // 1. If realm's agent cluster's cross-origin-isolation mode is not "concrete", then return false.
    if agent_cluster_cross_origin_isolation_mode != CrossOriginIsolationMode::Concrete {
        return false;
    }

    // 2. Let document be window's associated Document.
    // NB: This can be called before the window's document is associated (e.g., via time coarsening during setup) — so,
    //     we guard against a null document here.
    let Some(document) = window.associated_document_if_any() else {
        return false;
    };

    // 3. If the result of running is feature enabled in document for origin on "cross-origin-isolated", document,
    //    document's origin, and false is "Enabled", then return true.
    // FIXME: This also requires document to be fully active.
    if document.is_allowed_to_use_feature(PolicyControlledFeature::CrossOriginIsolated) {
        return true;
    }

    // 4. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-time-origin
pub(crate) fn time_origin(window: &CppWindow) -> f64 {
    // Return window's associated Document's load timing info's navigation start time.
    window.associated_document().load_timing_info().navigation_start_time
}
