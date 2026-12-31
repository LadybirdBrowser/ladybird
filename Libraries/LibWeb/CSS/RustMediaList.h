/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

class MediaEnvironmentSnapshot {
public:
    explicit MediaEnvironmentSnapshot(DOM::Document const&);
    // The environment of a page that runs scripts and that nothing else is known of yet: for the queries that ask no
    // more than that, as those of the user agent style sheets do.
    static MediaEnvironmentSnapshot of_a_page_with_scripting();

    Parser::ValueParserFFI::FfiMediaEnvironment ffi_environment(Parser::ValueParserFFI::FfiSteadyViewport* steady_viewport) const
    {
        return {
            .features = m_features.has_value() ? &*m_features : nullptr,
            .steady_viewport = steady_viewport,
        };
    }

private:
    MediaEnvironmentSnapshot() = default;

    Optional<Parser::ValueParserFFI::MediaFeatureEnvironment> m_features;
};

}
