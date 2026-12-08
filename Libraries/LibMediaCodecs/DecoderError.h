/*
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Format.h>
#include <AK/SourceLocation.h>
#include <LibIPC/Forward.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Forward.h>
#include <errno.h>

namespace Media {

template<typename T>
using DecoderErrorOr = ErrorOr<T, DecoderError>;

enum class DecoderErrorCategory : u8 {
    Aborted,
    PermanentlyUnavailable,
    Unknown,
    IO,
    NeedsMoreInput,
    TryAgain,
    EndOfStream,
    Memory,
    // The input is corrupted.
    Corrupted,
    // Invalid call.
    Invalid,
    // The input uses features that are not yet implemented.
    NotImplemented,
    // A reader doesn't recognize the provided data.
    UnrecognizedFormat,
    // The decoder lost its state, so coded data must be submitted to it again starting from a keyframe.
    NeedsResubmission,
};

inline bool is_stream_control_flow(DecoderErrorCategory category)
{
    if (category == DecoderErrorCategory::Aborted)
        return true;
    if (category == DecoderErrorCategory::PermanentlyUnavailable)
        return true;
    return false;
}

class DecoderError {
public:
    AK_ALLOC_WITH_KMALLOC;

    template<OneOf<StringView, ByteString> T>
    static DecoderError with_description(DecoderErrorCategory category, T description)
    {
        return DecoderError(category, description);
    }

    template<typename... Parameters>
    static DecoderError format(DecoderErrorCategory category, CheckedFormatString<Parameters...>&& format_string, Parameters const&... parameters)
    {
        AK::VariadicFormatParams<AK::AllowDebugOnlyFormatters::No, Parameters...> variadic_format_params { parameters... };
        return DecoderError::with_description(category, ByteString::vformatted(format_string.view(), variadic_format_params));
    }

    static DecoderError from_source_location(DecoderErrorCategory category, StringView description, SourceLocation location = SourceLocation::current())
    {
        return DecoderError::format(category, "[{} @ {}:{}]: {}", location.function_name(), location.filename(), location.line_number(), description);
    }

    static DecoderError corrupted(StringView description, SourceLocation location = SourceLocation::current())
    {
        return DecoderError::from_source_location(DecoderErrorCategory::Corrupted, description, location);
    }

    static DecoderError not_implemented(SourceLocation location = SourceLocation::current())
    {
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "{} is not implemented", location.function_name());
    }

    DecoderErrorCategory category() const { return m_category; }
    StringView description() const LIFETIME_BOUND
    {
        return m_description.visit([](StringView x) { return x; }, [](ByteString const& x) { return x.view(); });
    }
    // For compatibility with AK::Error
    StringView string_literal() const LIFETIME_BOUND { return description(); }

private:
    template<OneOf<StringView, ByteString> T>
    DecoderError(DecoderErrorCategory category, T description)
        : m_category(category)
        , m_description(move(description))
    {
    }

    DecoderErrorCategory m_category { DecoderErrorCategory::Unknown };
    Variant<StringView, ByteString> m_description;
};

constexpr StringView decoder_error_category_to_string(DecoderErrorCategory category)
{
    switch (category) {
    case DecoderErrorCategory::Aborted:
        return "Aborted"sv;
    case DecoderErrorCategory::PermanentlyUnavailable:
        return "PermanentlyUnavailable"sv;
    case DecoderErrorCategory::Unknown:
        return "Unknown"sv;
    case DecoderErrorCategory::IO:
        return "IO"sv;
    case DecoderErrorCategory::NeedsMoreInput:
        return "NeedsMoreInput"sv;
    case DecoderErrorCategory::TryAgain:
        return "TryAgain"sv;
    case DecoderErrorCategory::EndOfStream:
        return "EndOfStream"sv;
    case DecoderErrorCategory::Memory:
        return "Memory"sv;
    case DecoderErrorCategory::Corrupted:
        return "Corrupted"sv;
    case DecoderErrorCategory::Invalid:
        return "Invalid"sv;
    case DecoderErrorCategory::NotImplemented:
        return "NotImplemented"sv;
    case DecoderErrorCategory::UnrecognizedFormat:
        return "UnrecognizedFormat"sv;
    case DecoderErrorCategory::NeedsResubmission:
        return "NeedsResubmission"sv;
    }
    return "Invalid"sv;
}

#define DECODER_TRY(category, expression)                                                  \
    ({                                                                                     \
        auto&& _result = ((expression));                                                   \
        if (_result.is_error()) [[unlikely]] {                                             \
            auto _error_string = _result.error().string_literal();                         \
            return DecoderError::from_source_location(                                     \
                ((category)), _error_string, SourceLocation::current());                   \
        }                                                                                  \
        static_assert(!::AK::Detail::IsLvalueReference<decltype(_result.release_value())>, \
            "Do not return a reference from a fallible expression");                       \
        _result.release_value();                                                           \
    })

#define DECODER_TRY_ALLOC(expression) DECODER_TRY(DecoderErrorCategory::Memory, expression)

}

namespace AK {

template<>
struct Formatter<Media::DecoderErrorCategory> : StandardFormatter {
    ErrorOr<void> format(FormatBuilder& builder, Media::DecoderErrorCategory const& decoder_error_category)
    {
        return builder.put_literal(Media::decoder_error_category_to_string(decoder_error_category));
    }
};

template<>
struct Formatter<Media::DecoderError> : Formatter<FormatString> {
    ErrorOr<void> format(FormatBuilder& builder, Media::DecoderError const& decoder_error)
    {
        return Formatter<FormatString>::format(builder, "[DecoderError] ({}): {}"sv, decoder_error.category(), decoder_error.description());
    }
};

}

namespace IPC {

template<>
MEDIACODECS_API ErrorOr<void> encode(Encoder&, Media::DecoderError const&);

template<>
MEDIACODECS_API ErrorOr<Media::DecoderError> decode(Decoder&);

}
