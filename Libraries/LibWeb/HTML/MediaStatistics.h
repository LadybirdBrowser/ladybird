/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaClient/Forward.h>

namespace Web::HTML {

struct MediaStatisticsRow {
    String label;
    String value;

    bool operator==(MediaStatisticsRow const&) const = default;
};

struct MediaStatisticsGroup {
    String title;
    Vector<MediaStatisticsRow> rows;

    bool operator==(MediaStatisticsGroup const&) const = default;
};

// The element, or one source of its media, with the tracks read from that source grouped under it.
struct MediaStatisticsSection {
    String title;
    Vector<MediaStatisticsRow> rows;
    Vector<MediaStatisticsGroup> groups;

    bool operator==(MediaStatisticsSection const&) const = default;
};

// Describes how a media element's media is decoded and played, from the element's own state and its playback's
// latest description of itself, if there is one.
Vector<MediaStatisticsSection> describe_media_statistics(HTMLMediaElement const&, MediaClient::PlaybackDebugInfo const*);
String media_statistics_as_text(ReadonlySpan<MediaStatisticsSection>);

}
