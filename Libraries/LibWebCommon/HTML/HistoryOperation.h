/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/NavigationSourceSnapshot.h>
#include <LibWebCommon/HTML/SameDocumentNavigationEntry.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/SessionHistoryEntryIdentity.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web {

struct FinalizeCrossDocumentNavigationHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
    // A javascript: URL prepares its history entry in the active document's agent, which knows its user involvement.
    Optional<HTML::PendingSessionHistoryEntryDescriptor> history_entry;
    Utf16String navigation_id;
    Optional<HTML::UserNavigationInvolvement> user_involvement;
    Optional<Web::HTML::EnvironmentId> environment_id;
    Optional<HTML::CrossProcessId> document_id;
    // The iframe element referrer policy of the navigation params that the document is created from.
    ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };
};

struct ReloadHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
    HTML::SessionHistoryEntryIdentity entry;
    Optional<HTML::StorageSerializationRecord> navigation_api_state;
    HTML::UserNavigationInvolvement user_involvement;
};

struct InitiatorSourceSnapshot {
    HTML::SandboxingFlagSet sandboxing_flags {};
    bool has_transient_activation { false };
};

struct TraverseByDeltaHistoryOperationParameters {
    i32 delta;
    Optional<HTML::CrossProcessId> initiator_to_check;
    Optional<HTML::NavigationSourceSnapshot> source_snapshot_params;
    HTML::UserNavigationInvolvement user_involvement;
};

struct NavigationAPITraverseHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
    Utf16String key;
    HTML::NavigationSourceSnapshot source_snapshot_params;
    HTML::UserNavigationInvolvement user_involvement;
};

struct ResumeTraverseHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
    i32 target_step;
    HTML::UserNavigationInvolvement user_involvement;
};

struct NavigableCreationHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
};

struct NavigableDestructionHistoryOperationParameters {
    HTML::CrossProcessId parent_navigable_id;
    HTML::CrossProcessId parent_document_state_id;
    HTML::CrossProcessId navigable_id;
};

// NB: What made a same-document navigation, which extensions are told of.
enum class SameDocumentNavigationKind : u8 {
    Fragment,
    URLAndHistoryUpdate,
    // The URL and history update steps that a new initial about:blank document runs as it is created, which is part of
    // its creation rather than a navigation of its own.
    URLAndHistoryUpdateOfCreation,
};

struct FinalizeSameDocumentNavigationHistoryOperationParameters {
    HTML::CrossProcessId navigable_id;
    HTML::CrossProcessId document_id;
    HTML::SameDocumentNavigationEntry target_entry;
    Optional<HTML::SessionHistoryEntryIdentity> entry_to_replace;
    Optional<HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state;
    HTML::HistoryHandlingBehavior history_handling;
    HTML::UserNavigationInvolvement user_involvement;
    SameDocumentNavigationKind kind;
};

struct CloseTopLevelTraversableHistoryOperationParameters {
};

struct FlushSessionHistoryTraversalQueueOperationParameters {
};

using HistoryOperationParameters = Variant<
    FinalizeCrossDocumentNavigationHistoryOperationParameters,
    ReloadHistoryOperationParameters,
    TraverseByDeltaHistoryOperationParameters,
    NavigationAPITraverseHistoryOperationParameters,
    ResumeTraverseHistoryOperationParameters,
    NavigableCreationHistoryOperationParameters,
    NavigableDestructionHistoryOperationParameters,
    FinalizeSameDocumentNavigationHistoryOperationParameters,
    CloseTopLevelTraversableHistoryOperationParameters,
    FlushSessionHistoryTraversalQueueOperationParameters>;

struct NavigationAPITraversalRejected {
};

// What the requesting page learns as its history operation completes.
using HistoryOperationOutcome = Variant<Empty, HTML::HistoryStepResult, NavigationAPITraversalRejected>;

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::NavigationAPITraversalRejected const&);
template<>
WEBCOMMON_API ErrorOr<Web::NavigationAPITraversalRejected> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::ReloadHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::ReloadHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::TraverseByDeltaHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::TraverseByDeltaHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::NavigationAPITraverseHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::NavigationAPITraverseHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::ResumeTraverseHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::ResumeTraverseHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::NavigableCreationHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::NavigableCreationHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::NavigableDestructionHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::NavigableDestructionHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FinalizeSameDocumentNavigationHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::FinalizeSameDocumentNavigationHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::CloseTopLevelTraversableHistoryOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::CloseTopLevelTraversableHistoryOperationParameters> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FlushSessionHistoryTraversalQueueOperationParameters const&);
template<>
WEBCOMMON_API ErrorOr<Web::FlushSessionHistoryTraversalQueueOperationParameters> decode(Decoder&);

}
