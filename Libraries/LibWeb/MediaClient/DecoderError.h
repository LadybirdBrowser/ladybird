/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// A Media::DecoderError, as the client reports it.
class DecoderError {
public:
    DecoderError(DecoderErrorCategory category, ByteString description)
        : m_category(category)
        , m_description(move(description))
    {
    }

    static DecoderError from_ffi(RustFFI::FfiDecoderError const& error)
    {
        return { error.category, ByteString { StringView { error.description } } };
    }

    DecoderErrorCategory category() const { return m_category; }
    StringView description() const { return m_description; }

private:
    DecoderErrorCategory m_category;
    ByteString m_description;
};

}
