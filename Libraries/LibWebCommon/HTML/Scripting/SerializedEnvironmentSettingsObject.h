/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibIPC/Forward.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/CrossOriginIsolationMode.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironment.h>
#include <LibWebCommon/HTML/SerializedPolicyContainer.h>
#include <LibWebCommon/MixedContent/ProhibitsMixedSecurityContexts.h>

namespace Web::HTML {

enum class CanUseCrossOriginIsolatedAPIs : u8 {
    No,
    Yes,
};

struct SerializedDocument {
    URL::URL url;
    URL::URL fallback_base_url;
    URL::Origin site_for_cookies { URL::Origin::create_opaque() };
    bool relevant_settings_object_is_secure_context { false };
    SerializedPolicyContainer relevant_settings_object_policy_container;
};

struct SerializedWindow {
    SerializedDocument associated_document;

    // Whether the window's navigable is non-null and has no parent.
    bool navigable_is_top_level { false };
};

struct SerializedWorkerGlobalScope {
    URL::Origin site_for_cookies { URL::Origin::create_opaque() };
    bool relevant_settings_object_is_secure_context { false };
    SerializedPolicyContainer relevant_settings_object_policy_container;

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    // Whether the serialized global is a DedicatedWorkerGlobalScope that is a supported
    // AnimationFrameProvider. Recorded at serialization time so that a nested dedicated
    // worker can compute its own supported-ness without reaching across processes.
    bool is_supported_animation_frame_provider { false };
};

using SerializedGlobal = Variant<SerializedWindow, SerializedWorkerGlobalScope>;

struct SerializedEnvironmentSettingsObject {
    EnvironmentId id;
    SerializedEnvironment environment;

    URL::URL api_base_url;
    URL::Origin origin;
    bool has_cross_site_ancestor;
    bool is_part_of_the_browser;
    SerializedPolicyContainer policy_container;
    CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability;

    // https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
    MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts;
    Optional<u64> agent_cluster_id;
    CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode;
    double time_origin;
    SerializedGlobal global;
};

// What the process hosting an environment tells the Hub of it, which is only what the Hub keeps no record of.
struct HostedEnvironmentSettings {
    EnvironmentId id;
    URL::URL api_base_url;
    SerializedPolicyContainer policy_container;
    CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability { CanUseCrossOriginIsolatedAPIs::No };
    Optional<u64> agent_cluster_id;
    double time_origin { 0 };

    struct Window {
        URL::URL document_url;
    };
    struct Worker {
        CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode { CrossOriginIsolationMode::None };
        bool is_supported_animation_frame_provider { false };
    };
    Variant<Window, Worker> global;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::SerializedWindow const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::SerializedWindow> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::SerializedWorkerGlobalScope const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::SerializedWorkerGlobalScope> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::SerializedEnvironmentSettingsObject const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::SerializedEnvironmentSettingsObject> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::HostedEnvironmentSettings::Window const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::HostedEnvironmentSettings::Window> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::HostedEnvironmentSettings::Worker const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::HostedEnvironmentSettings::Worker> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::HostedEnvironmentSettings const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::HostedEnvironmentSettings> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Web::HTML::SerializedEnvironmentSettingsObject);
