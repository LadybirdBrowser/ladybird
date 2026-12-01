/*
 * Copyright (c) 2024-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/SourceLocation.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibUnicode/DurationFormat.h>

#include <unicode/locid.h>
#include <unicode/strenum.h>
#include <unicode/stringpiece.h>
#include <unicode/uiter.h>
#include <unicode/uloc.h>
#include <unicode/ulocdata.h>
#include <unicode/unistr.h>
#include <unicode/utypes.h>
#include <unicode/uversion.h>

U_NAMESPACE_BEGIN
class DateTimePatternGenerator;
class LocaleDisplayNames;
class NumberingSystem;
class TimeZone;
class TimeZoneNames;
U_NAMESPACE_END

template<DerivedFrom<icu::UMemory> T>
constexpr bool AllocatedWithSystemAllocator<T> = true;

namespace Unicode {

// Cache entries, returned references, and lazy ICU objects are confined to the calling thread.
class LocaleData {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Optional<LocaleData&> for_locale(StringView locale);
    static Optional<LocaleData&> for_locale(Utf16View const& locale);

    // The data of the locale, or of the default locale where the locale isn't one ICU can parse, such as the raw value
    // of an element's lang attribute can be.
    static LocaleData& for_locale_or_default(Utf16View const& locale);
    static Optional<Utf16String> canonicalize(StringView locale);

    ALWAYS_INLINE icu::Locale& locale() { return m_locale; }

    icu::LocaleDisplayNames& standard_display_names();
    icu::LocaleDisplayNames& dialect_display_names();

    icu::NumberingSystem& numbering_system();

    Optional<icu::DateTimePatternGenerator&> date_time_pattern_generator();

    icu::TimeZoneNames& time_zone_names();
    icu::UnicodeString const& quotation_mark(ULocaleDataDelimiterType);

    Optional<DigitalFormat> const& digital_format() { return m_digital_format; }
    void set_digital_format(DigitalFormat digital_format) { m_digital_format = move(digital_format); }

private:
    explicit LocaleData(icu::Locale locale);

    icu::Locale m_locale;
    Optional<Utf16String> m_canonical_locale_string;

    OwnPtr<icu::LocaleDisplayNames> m_standard_display_names;
    OwnPtr<icu::LocaleDisplayNames> m_dialect_display_names;
    OwnPtr<icu::NumberingSystem> m_numbering_system;
    OwnPtr<icu::DateTimePatternGenerator> m_date_time_pattern_generator;
    OwnPtr<icu::TimeZoneNames> m_time_zone_names;
    Optional<DigitalFormat> m_digital_format;
    Optional<Array<icu::UnicodeString, 4>> m_quotation_marks;
};

// Cache entries and their ICU objects are confined to the calling thread.
class TimeZoneData {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Optional<TimeZoneData&> for_time_zone(Utf16View time_zone);

    ALWAYS_INLINE icu::TimeZone& time_zone() { return *m_time_zone; }

private:
    explicit TimeZoneData(NonnullOwnPtr<icu::TimeZone>);

    NonnullOwnPtr<icu::TimeZone> m_time_zone;
};

constexpr bool icu_success(UErrorCode code)
{
    return static_cast<bool>(U_SUCCESS(code));
}

constexpr bool icu_failure(UErrorCode code)
{
    return static_cast<bool>(U_FAILURE(code));
}

inline void verify_icu_success(UErrorCode code, SourceLocation location = SourceLocation::current())
{
    if (icu_failure(code)) [[unlikely]] {
        dbgln("\033[31;1mICU error\033[0m: {} {}", u_errorName(code), location);
        VERIFY_NOT_REACHED();
    }
}

// The longest text that ICU takes. It adds to the lengths it is given, and refuses text close to the largest i32.
static constexpr size_t MAX_ICU_LENGTH = NumericLimits<i32>::max() - 16;

ALWAYS_INLINE i32 icu_length(size_t length)
{
    VERIFY(length <= MAX_ICU_LENGTH);
    return static_cast<i32>(length);
}

ALWAYS_INLINE icu::StringPiece icu_string_piece(StringView string)
{
    return { string.characters_without_null_termination(), icu_length(string.length()) };
}

ALWAYS_INLINE icu::UnicodeString icu_string(StringView string)
{
    return icu::UnicodeString::fromUTF8(icu_string_piece(string));
}

// If the Utf16View has Latin-1 storage, this creates an owned icu::UnicodeString. Otherwise, the icu::UnicodeString is
// unowned (i.e. it is effectively a view).
ALWAYS_INLINE icu::UnicodeString icu_string(Utf16View const& string)
{
    if (string.has_ascii_storage())
        return icu::UnicodeString::fromUTF8(icu_string_piece(string.ascii_bytes()));
    if (string.has_latin1_storage()) {
        auto latin1 = string.latin1_span();
        auto length = icu_length(latin1.size());
        icu::UnicodeString result;
        auto* buffer = result.getBuffer(length);
        VERIFY(buffer);
        for (size_t i = 0; i < latin1.size(); ++i)
            buffer[i] = latin1[i];
        result.releaseBuffer(length);
        return result;
    }
    return { false, string.utf16_span().data(), icu_length(string.length_in_code_units()) };
}

ALWAYS_INLINE icu::UnicodeString icu_string_copy(Utf16View const& string)
{
    if (string.has_latin1_storage())
        return icu_string(string);
    return { string.utf16_span().data(), icu_length(string.length_in_code_units()) };
}

Vector<icu::UnicodeString> icu_string_list(ReadonlySpan<Utf16String> strings);

String icu_string_to_string(icu::UnicodeString const& string);
String icu_string_to_string(UChar const*, i32 length);

Utf16String icu_string_to_utf16_string(icu::UnicodeString const& string);
Utf16String icu_string_to_utf16_string(UChar const*, i32 length);

Utf16View icu_string_to_utf16_view(icu::UnicodeString const& string);

UCharIterator icu_string_iterator(Utf16View const&);

template<typename Filter>
Vector<String> icu_string_enumeration_to_list(OwnPtr<icu::StringEnumeration> enumeration, char const* bcp47_keyword, Filter&& filter)
{
    UErrorCode status = U_ZERO_ERROR;
    Vector<String> result;

    if (!enumeration)
        return {};

    while (true) {
        i32 length = 0;
        auto const* value = enumeration->next(&length, status);

        if (icu_failure(status) || value == nullptr)
            break;

        if (!filter(value, static_cast<size_t>(length)))
            continue;

        if (bcp47_keyword) {
            if (auto const* bcp47_value = uloc_toUnicodeLocaleType(bcp47_keyword, value))
                result.append(MUST(String::from_utf8({ bcp47_value, strlen(bcp47_value) })));
        } else {
            result.append(MUST(String::from_utf8({ value, static_cast<size_t>(length) })));
        }
    }

    return result;
}

ALWAYS_INLINE Vector<String> icu_string_enumeration_to_list(OwnPtr<icu::StringEnumeration> enumeration, char const* bcp47_keyword)
{
    return icu_string_enumeration_to_list(move(enumeration), bcp47_keyword, [](char const*, size_t) { return true; });
}

}
