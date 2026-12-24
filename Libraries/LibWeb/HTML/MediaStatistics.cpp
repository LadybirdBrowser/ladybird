/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/MediaError.h>
#include <LibWeb/HTML/MediaStatistics.h>

namespace Web::HTML {

Vector<MediaStatisticsSection> describe_media_statistics(HTMLMediaElement const& media_element)
{
    Utf16String error_message;
    if (auto error = media_error(media_element))
        error_message = error->message();
    auto frame_counts = video_frame_counts_since_last_load(media_element);
    Vector<MediaStatisticsSection> sections;
    DOM::RustFFI::rust_html_media_describe_statistics(
        &media_element, error_message.raw_identity(), frame_counts.presented, frame_counts.dropped, &sections,
        [](void* context, DOM::RustFFI::MediaStatisticsEntry entry, ReadonlyBytes first, ReadonlyBytes second) {
            auto& sections = *static_cast<Vector<MediaStatisticsSection>*>(context);
            auto first_string = MUST(String::from_utf8(StringView { first }));
            switch (entry) {
            case DOM::RustFFI::MediaStatisticsEntry::Section:
                sections.append({ move(first_string), {}, {} });
                return;
            case DOM::RustFFI::MediaStatisticsEntry::Group:
                sections.last().groups.append({ move(first_string), {} });
                return;
            case DOM::RustFFI::MediaStatisticsEntry::Row: {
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
