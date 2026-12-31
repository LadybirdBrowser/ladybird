/*
 * Copyright (c) 2022, mat
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibUnicode/ICU.h>
#include <LibUnicode/Normalize.h>
#include <LibUnicode/TextMapping.h>

#include <unicode/normalizer2.h>

namespace Unicode {

static icu::Normalizer2 const* normalizer_for_form(NormalizationForm form, UErrorCode& status)
{
    switch (form) {
    case NormalizationForm::NFD:
        return icu::Normalizer2::getNFDInstance(status);
    case NormalizationForm::NFC:
        return icu::Normalizer2::getNFCInstance(status);
    case NormalizationForm::NFKD:
        return icu::Normalizer2::getNFKDInstance(status);
    case NormalizationForm::NFKC:
        return icu::Normalizer2::getNFKCInstance(status);
    }
    VERIFY_NOT_REACHED();
}

String normalize(StringView string, NormalizationForm form)
{
    UErrorCode status = U_ZERO_ERROR;
    auto const* normalizer = normalizer_for_form(form, status);

    if (icu_failure(status))
        return MUST(String::from_utf8(string));

    VERIFY(normalizer);

    StringBuilder builder { string.length() };
    icu::StringByteSink sink { &builder };

    normalizer->normalizeUTF8(0, icu_string_piece(string), sink, nullptr, status);
    if (icu_failure(status))
        return MUST(String::from_utf8(string));

    return MUST(builder.to_string());
}

Utf16String normalize(Utf16View string, NormalizationForm form)
{
    UErrorCode status = U_ZERO_ERROR;
    auto const* normalizer = normalizer_for_form(form, status);

    if (icu_failure(status))
        return Utf16String::from_utf16(string);

    VERIFY(normalizer);

    auto icu_input = icu_string(string);
    UErrorCode normalize_status = U_ZERO_ERROR;
    auto icu_output = normalizer->normalize(icu_input, normalize_status);
    if (icu_failure(normalize_status))
        return Utf16String::from_utf16(string);

    return icu_string_to_utf16_string(icu_output);
}

}

extern "C" bool unicode_normalize(u16 const* text, size_t length, u8 form, size_t starter_prefix, size_t max_length, void* context, void (*set_result)(void*, u16 const*, size_t))
{
    VERIFY(form <= to_underlying(Unicode::NormalizationForm::NFKC));
    Utf16View input { reinterpret_cast<char16_t const*>(text), length };
    UErrorCode status = U_ZERO_ERROR;
    auto const* normalizer = Unicode::normalizer_for_form(static_cast<Unicode::NormalizationForm>(form), status);
    if (U_FAILURE(status))
        return length <= max_length;

    auto source = Unicode::icu_string(input);
    // OPTIMIZATION: The caller has already checked a prefix of BMP starters.
    //               Include its last starter in case the next unit combines with it.
    VERIFY(starter_prefix <= length);
    auto check_start = starter_prefix ? static_cast<i32>(starter_prefix - 1) : 0;
    auto prefix = check_start + normalizer->spanQuickCheckYes(source.tempSubString(check_start), status);
    if (U_FAILURE(status) || prefix == source.length())
        return length <= max_length;

    // U+FDFA has the longest decomposition, at 18 code units. Measure larger inputs at normalization boundaries
    // so ICU needn't allocate the entire result to find its length.
    if (length > max_length / 18) {
        size_t remaining = max_length;
        for (i32 start = 0; start < source.length();) {
            auto end = start + min(16384, source.length() - start);
            if (end < source.length())
                end = source.getChar32Start(end);
            while (end < source.length() && !normalizer->hasBoundaryBefore(source.char32At(end)))
                end = source.moveIndex32(end, 1);
            auto section = normalizer->normalize(source.tempSubStringBetween(start, end), status);
            if (U_FAILURE(status) || static_cast<size_t>(section.length()) > remaining)
                return false;
            remaining -= section.length();
            start = end;
        }
    }

    // OPTIMIZATION: Leave the normalized prefix alone and borrow the result while ICU owns it.
    auto normalized = source.tempSubStringBetween(0, prefix);
    normalizer->normalizeSecondAndAppend(normalized, source.tempSubString(prefix), status);
    if (U_FAILURE(status))
        return length <= max_length;
    auto normalized_length = static_cast<size_t>(normalized.length());
    if (normalized_length > max_length)
        return false;
    set_result(context, reinterpret_cast<u16 const*>(normalized.getBuffer()), normalized_length);
    return true;
}
