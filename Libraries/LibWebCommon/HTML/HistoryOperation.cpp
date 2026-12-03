/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/HistoryOperation.h>

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.navigable_id));
    TRY(encoder.encode(parameters.history_entry));
    TRY(encoder.encode(parameters.navigation_id));
    TRY(encoder.encode(parameters.user_involvement));
    TRY(encoder.encode(parameters.environment_id));
    TRY(encoder.encode(parameters.document_id));
    TRY(encoder.encode(parameters.iframe_element_referrer_policy));
    return {};
}

template<>
ErrorOr<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .history_entry = TRY(decoder.decode<Optional<Web::HTML::PendingSessionHistoryEntryDescriptor>>()),
        .navigation_id = TRY(decoder.decode<Utf16String>()),
        .user_involvement = TRY(decoder.decode<Optional<Web::HTML::UserNavigationInvolvement>>()),
        .environment_id = TRY(decoder.decode<Optional<Web::HTML::EnvironmentId>>()),
        .document_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::ReloadHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.navigable_id));
    TRY(encoder.encode(parameters.entry));
    TRY(encoder.encode(parameters.navigation_api_state));
    TRY(encoder.encode(parameters.user_involvement));
    return {};
}

template<>
ErrorOr<Web::ReloadHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::ReloadHistoryOperationParameters {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .entry = TRY(decoder.decode<Web::HTML::SessionHistoryEntryIdentity>()),
        .navigation_api_state = TRY(decoder.decode<Optional<Web::HTML::StorageSerializationRecord>>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::TraverseByDeltaHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.delta));
    TRY(encoder.encode(parameters.initiator_to_check));
    TRY(encoder.encode(parameters.source_snapshot_params));
    TRY(encoder.encode(parameters.user_involvement));
    return {};
}

template<>
ErrorOr<Web::TraverseByDeltaHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::TraverseByDeltaHistoryOperationParameters {
        .delta = TRY(decoder.decode<i32>()),
        .initiator_to_check = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .source_snapshot_params = TRY(decoder.decode<Optional<Web::HTML::NavigationSourceSnapshot>>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::NavigationAPITraverseHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.navigable_id));
    TRY(encoder.encode(parameters.key));
    TRY(encoder.encode(parameters.source_snapshot_params));
    TRY(encoder.encode(parameters.user_involvement));
    return {};
}

template<>
ErrorOr<Web::NavigationAPITraverseHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::NavigationAPITraverseHistoryOperationParameters {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .key = TRY(decoder.decode<Utf16String>()),
        .source_snapshot_params = TRY(decoder.decode<Web::HTML::NavigationSourceSnapshot>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::ResumeTraverseHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.navigable_id));
    TRY(encoder.encode(parameters.target_step));
    TRY(encoder.encode(parameters.user_involvement));
    return {};
}

template<>
ErrorOr<Web::ResumeTraverseHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::ResumeTraverseHistoryOperationParameters {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .target_step = TRY(decoder.decode<i32>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::NavigableCreationHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.parent_navigable_id));
    TRY(encoder.encode(parameters.navigable_id));
    return {};
}

template<>
ErrorOr<Web::NavigableCreationHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::NavigableCreationHistoryOperationParameters {
        .parent_navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::NavigableDestructionHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.parent_navigable_id));
    TRY(encoder.encode(parameters.parent_document_state_id));
    TRY(encoder.encode(parameters.navigable_id));
    return {};
}

template<>
ErrorOr<Web::NavigableDestructionHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::NavigableDestructionHistoryOperationParameters {
        .parent_navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .parent_document_state_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::FinalizeSameDocumentNavigationHistoryOperationParameters const& parameters)
{
    TRY(encoder.encode(parameters.navigable_id));
    TRY(encoder.encode(parameters.document_id));
    TRY(encoder.encode(parameters.target_entry));
    TRY(encoder.encode(parameters.entry_to_replace));
    TRY(encoder.encode(parameters.previous_entry_persisted_state));
    TRY(encoder.encode(parameters.history_handling));
    TRY(encoder.encode(parameters.user_involvement));
    return {};
}

template<>
ErrorOr<Web::FinalizeSameDocumentNavigationHistoryOperationParameters> IPC::decode(Decoder& decoder)
{
    return Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
        .navigable_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .document_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .target_entry = TRY(decoder.decode<Web::HTML::SameDocumentNavigationEntry>()),
        .entry_to_replace = TRY(decoder.decode<Optional<Web::HTML::SessionHistoryEntryIdentity>>()),
        .previous_entry_persisted_state = TRY(decoder.decode<Optional<Web::HTML::SessionHistoryEntryPersistedState>>()),
        .history_handling = TRY(decoder.decode<Web::HTML::HistoryHandlingBehavior>()),
        .user_involvement = TRY(decoder.decode<Web::HTML::UserNavigationInvolvement>()),
    };
}

template<>
ErrorOr<void> IPC::encode(Encoder&, Web::NavigationAPITraversalRejected const&)
{
    return {};
}

template<>
ErrorOr<Web::NavigationAPITraversalRejected> IPC::decode(Decoder&)
{
    return Web::NavigationAPITraversalRejected {};
}

template<>
ErrorOr<void> IPC::encode(Encoder&, Web::CloseTopLevelTraversableHistoryOperationParameters const&)
{
    return {};
}

template<>
ErrorOr<Web::CloseTopLevelTraversableHistoryOperationParameters> IPC::decode(Decoder&)
{
    return Web::CloseTopLevelTraversableHistoryOperationParameters {};
}

template<>
ErrorOr<void> IPC::encode(Encoder&, Web::FlushSessionHistoryTraversalQueueOperationParameters const&)
{
    return {};
}

template<>
ErrorOr<Web::FlushSessionHistoryTraversalQueueOperationParameters> IPC::decode(Decoder&)
{
    return Web::FlushSessionHistoryTraversalQueueOperationParameters {};
}
