/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibUnicode/ICU.h>
#include <LibUnicode/TextMapping.h>
#include <unicode/casemap.h>
#include <unicode/edits.h>
#include <unicode/stringoptions.h>

namespace Unicode {

static bool apply_case_mapping_to(Utf16View const& string, CaseMapping mapping, Optional<Utf16View> const& locale, bool preserve_existing, size_t max_length, UnicodeTextMappingOutput output)
{
    auto icu_source = icu_string(string);
    auto const* source = reinterpret_cast<char16_t const*>(icu_source.getBuffer());
    auto const source_length = icu_source.length();

    // NB: An empty name is ICU's root locale, which no language tailors. A null name would be the default locale of the
    //     process, which maps an English i to a dotted capital I on a Turkish system.
    char const* locale_name = "";
    if (locale.has_value()) {
        auto locale_string = MUST(locale->to_utf8(AllowLonelySurrogates::Yes));
        if (auto locale_data = LocaleData::for_locale(locale_string.bytes_as_string_view()); locale_data.has_value())
            locale_name = locale_data->locale().getName();
    }

    auto map = [&](char16_t* destination, i32 destination_capacity, icu::Edits* edits, UErrorCode& status) {
        switch (mapping) {
        case CaseMapping::Lowercase:
            return icu::CaseMap::toLower(locale_name, 0, source, source_length, destination, destination_capacity, edits, status);
        case CaseMapping::Uppercase:
            return icu::CaseMap::toUpper(locale_name, 0, source, source_length, destination, destination_capacity, edits, status);
        case CaseMapping::Titlecase: {
            u32 options = 0;
            if (preserve_existing)
                options |= U_TITLECASE_NO_LOWERCASE;
            return icu::CaseMap::toTitle(locale_name, options, nullptr, source, source_length, destination, destination_capacity, edits, status);
        }
        }
        VERIFY_NOT_REACHED();
    };

    // OPTIMIZATION: LibJS needs only the mapped text. Try the input size first so mappings that do not
    //               expand the text take a single pass. Callers tracking edits need an exact allocation.
    auto const capacity = !output.append_edit && static_cast<size_t>(source_length) <= max_length ? source_length : 0;
    auto* destination = capacity ? reinterpret_cast<char16_t*>(output.allocate_text(output.context, capacity)) : nullptr;
    UErrorCode status = U_ZERO_ERROR;
    auto const destination_length = map(destination, capacity, nullptr, status);
    if (destination_length < 0 || static_cast<size_t>(destination_length) > max_length || status == U_INDEX_OUTOFBOUNDS_ERROR)
        return false;
    if (status != U_BUFFER_OVERFLOW_ERROR)
        verify_icu_success(status);

    if (!output.append_edit && destination_length <= capacity) {
        if (destination_length < capacity)
            output.allocate_text(output.context, destination_length);
        return true;
    }

    status = U_ZERO_ERROR;
    destination = reinterpret_cast<char16_t*>(output.allocate_text(output.context, destination_length));
    icu::Edits icu_edits;
    VERIFY(map(destination, destination_length, output.append_edit ? &icu_edits : nullptr, status) == destination_length);
    verify_icu_success(status);
    if (!output.append_edit)
        return true;

    auto iterator = icu_edits.getFineChangesIterator();
    while (iterator.next(status)) {
        if (iterator.oldLength() == iterator.newLength())
            continue;
        output.append_edit(output.context,
            static_cast<size_t>(iterator.sourceIndex()),
            static_cast<size_t>(iterator.oldLength()),
            static_cast<size_t>(iterator.destinationIndex()),
            static_cast<size_t>(iterator.newLength()));
    }
    verify_icu_success(status);
    return true;
}

}

extern "C" void unicode_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, bool preserve_existing, UnicodeTextMappingOutput output)
{
    VERIFY(unicode_try_apply_case_mapping(text, length, mapping, locale, locale_length, preserve_existing, NumericLimits<size_t>::max(), output));
}

extern "C" bool unicode_try_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, bool preserve_existing, size_t max_length, UnicodeTextMappingOutput output)
{
    VERIFY(mapping <= to_underlying(Unicode::CaseMapping::Titlecase));
    auto locale_view = locale ? Optional<Utf16View> { Utf16View { reinterpret_cast<char16_t const*>(locale), locale_length } } : Optional<Utf16View> {};
    return Unicode::apply_case_mapping_to({ reinterpret_cast<char16_t const*>(text), length }, static_cast<Unicode::CaseMapping>(mapping), locale_view,
        preserve_existing, max_length, output);
}
