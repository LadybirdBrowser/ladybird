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

extern "C" bool unicode_normalize(u16 const* text, size_t length, u8 form, size_t max_length, UnicodeTextMappingOutput output)
{
    VERIFY(form <= to_underlying(Unicode::NormalizationForm::NFKC));
    Utf16View input { reinterpret_cast<char16_t const*>(text), length };
    auto normalization_form = static_cast<Unicode::NormalizationForm>(form);

    // U+FDFA has the longest decomposition, at 18 code units. Measure larger inputs at normalization boundaries
    // so ICU needn't allocate the entire result to find its length.
    if (length > max_length / 18) {
        UErrorCode status = U_ZERO_ERROR;
        auto const* normalizer = Unicode::normalizer_for_form(normalization_form, status);
        if (U_FAILURE(status))
            return false;
        auto source = Unicode::icu_string(input);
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

    auto normalized = Unicode::normalize(input, normalization_form);
    auto view = normalized.utf16_view();
    if (view.length_in_code_units() > max_length)
        return false;
    auto* destination = output.allocate_text(output.context, view.length_in_code_units());
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        destination[i] = view.code_unit_at(i);
    return true;
}
