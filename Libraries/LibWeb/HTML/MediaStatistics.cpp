/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/MediaError.h>
#include <LibWeb/HTML/MediaStatistics.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace Web::HTML {

static_assert(to_underlying(HTMLMediaElement::ReadyState::HaveNothing) == 0);
static_assert(to_underlying(HTMLMediaElement::ReadyState::HaveEnoughData) == 4);
static_assert(to_underlying(HTMLMediaElement::NetworkState::Empty) == 0);
static_assert(to_underlying(HTMLMediaElement::NetworkState::NoSource) == 3);

Vector<MediaStatisticsSection> describe_media_statistics(HTMLMediaElement const& media_element)
{
    MediaClient::RustFFI::FfiMediaElementState element_state {};
    element_state.ready_state = to_underlying(media_element.ready_state());
    element_state.network_state = to_underlying(media_element.network_state());
    String error_message;
    if (auto error = media_element.error(); error != nullptr) {
        error_message = error->message().to_utf8();
        element_state.has_error = true;
        element_state.error_code = to_underlying(error->code());
        element_state.error_message = error_message.bytes();
    }
    element_state.playback_rate = media_element.playback_rate();
    if (is<HTMLVideoElement>(media_element)) {
        auto frame_counts = media_element.video_frame_counts_since_last_load();
        element_state.is_video = true;
        element_state.presented_video_frame_count = frame_counts.presented;
        element_state.dropped_video_frame_count = frame_counts.dropped;
    }

    MediaClient::RustFFI::RemotePlaybackManager const* playback_manager = nullptr;
    if (media_element.has_playback_manager())
        playback_manager = &media_element.playback_manager().rust_playback_manager();

    Vector<MediaStatisticsSection> sections;
    MediaClient::RustFFI::media_client_describe_media_statistics(
        &element_state, playback_manager, &sections,
        [](void* context, MediaClient::RustFFI::FfiMediaStatisticsEntry entry, ReadonlyBytes first, ReadonlyBytes second) {
            auto& sections = *static_cast<Vector<MediaStatisticsSection>*>(context);
            auto first_string = MUST(String::from_utf8(StringView { first }));
            switch (entry) {
            case MediaClient::RustFFI::FfiMediaStatisticsEntry::Section:
                sections.append({ move(first_string), {}, {} });
                return;
            case MediaClient::RustFFI::FfiMediaStatisticsEntry::Group:
                sections.last().groups.append({ move(first_string), {} });
                return;
            case MediaClient::RustFFI::FfiMediaStatisticsEntry::Row: {
                MediaStatisticsRow row { move(first_string), MUST(String::from_utf8(StringView { second })) };
                auto& section = sections.last();
                if (section.groups.is_empty())
                    section.rows.append(move(row));
                else
                    section.groups.last().rows.append(move(row));
                return;
            }
            }
            VERIFY_NOT_REACHED();
        });
    return sections;
}

String media_statistics_as_text(ReadonlySpan<MediaStatisticsSection> sections)
{
    StringBuilder builder;
    for (auto const& section : sections) {
        builder.appendff("{}\n", section.title);
        for (auto const& row : section.rows)
            builder.appendff("  {}: {}\n", row.label, row.value);
        for (auto const& group : section.groups) {
            builder.appendff("  {}\n", group.title);
            for (auto const& row : group.rows)
                builder.appendff("    {}: {}\n", row.label, row.value);
        }
    }
    return builder.to_string_without_validation();
}

}
