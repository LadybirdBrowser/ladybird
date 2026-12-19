/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/Traits.h>
#include <AK/Utf16String.h>
#include <AK/kmalloc.h>

namespace AK {

class [[nodiscard]] Utf16FlyString {
    AK_MAKE_DEFAULT_MOVABLE(Utf16FlyString);
    AK_MAKE_DEFAULT_COPYABLE(Utf16FlyString);

public:
    AK_ALLOC_WITH_KMALLOC_PARTITION(HeapPartition::Container);

    constexpr Utf16FlyString() = default;
    ALWAYS_INLINE ~Utf16FlyString() = default;

    static Utf16FlyString from_utf8(StringView);
    static Utf16FlyString from_utf8(String const& string) { return from_utf8_without_validation(string); }
    static Utf16FlyString from_ascii_without_validation(StringView);
    static Utf16FlyString from_utf8_without_validation(StringView);
    static Utf16FlyString from_utf8_but_should_be_ported_to_utf16(StringView string) { return from_utf8_without_validation(string); }

    static Utf16FlyString from_utf16(Utf16View const&);

    // NB: These round-trip the one-word raw representation through FFI bridges (e.g. the LibWeb
    //     Rust style value data), which retain the raw value and manage its reference manually.
    //     to_raw_leaked() leaks one reference to the bridge, from_raw() reconstructs a fly string
    //     without consuming the bridge's reference, and unref_raw() releases it.
    [[nodiscard]] FlatPtr to_raw_leaked() const
    {
        if (m_data.has_long_storage())
            m_data.data({})->ref();
        return m_data.raw({});
    }

    // Transfer this string's existing ownership reference to an FFI caller. The caller must
    // eventually pass the raw value to adopt_raw() or unref_raw().
    [[nodiscard]] FlatPtr into_raw() &&
    {
        return m_data.leak_raw(Badge<Utf16FlyString> {});
    }

    // NB: This is a constant for a string with short or static storage, so it can be a `case` label.
    [[nodiscard]] constexpr FlatPtr raw_identity() const { return m_data.raw({}); }
    [[nodiscard]] constexpr bool has_short_ascii_storage() const { return m_data.has_short_ascii_storage(); }

    // Whether this is a static string: one that is known when the engine is built. See Utf16StringData.h.
    [[nodiscard]] constexpr bool has_static_storage() const { return m_data.has_static_storage(); }

    // The static string with its data at the given offset in the table of static strings. Only the code that
    // Meta/Generators/generate_utf16_static_strings.py generates knows the offsets: use a named constant, or
    // operator""_static_utf16_fly_string from AK/Utf16StaticFlyString.h.
    [[nodiscard]] static constexpr Utf16FlyString from_static_string_offset(u32 offset_in_words)
    {
        return Utf16FlyString { Detail::Utf16StringBase::from_static_string_offset(offset_in_words) };
    }

    [[nodiscard]] static Utf16FlyString from_raw(FlatPtr raw)
    {
        auto base = Detail::Utf16StringBase::adopt_raw(Badge<Utf16FlyString> {}, raw);
        if (base.has_long_storage())
            base.data({})->ref();

        Utf16FlyString string;
        string.m_data = move(base);
        return string;
    }

    // Adopt a raw value produced by into_raw() without changing its reference count.
    [[nodiscard]] static Utf16FlyString adopt_raw(FlatPtr raw)
    {
        return Utf16FlyString { Detail::Utf16StringBase::adopt_raw(Badge<Utf16FlyString> {}, raw) };
    }

    static void ref_raw(FlatPtr raw)
    {
        auto string = adopt_raw(raw);
        if (string.m_data.has_long_storage())
            string.m_data.data({})->ref();
        (void)move(string).into_raw();
    }

    static void unref_raw(FlatPtr raw)
    {
        // Adopt the bridge's reference and let it drop.
        auto string = adopt_raw(raw);
    }

    template<typename T>
    requires(IsOneOf<RemoveCVReference<T>, Utf16String, Utf16FlyString>)
    static Utf16FlyString from_utf16(T&&) = delete;

    Utf16FlyString(Utf16String const&);

    [[nodiscard]] ALWAYS_INLINE Utf16View view() const LIFETIME_BOUND { return m_data.utf16_view(); }

    ALWAYS_INLINE explicit operator Utf16String() const { return to_utf16_string(); }

    ALWAYS_INLINE operator Utf16View() const& LIFETIME_BOUND { return view(); }
    explicit operator Utf16View() const&& = delete;

    ALWAYS_INLINE Utf16String to_utf16_string() const
    {
        Detail::Utf16StringBase copy { m_data };
        return Utf16String { move(copy) };
    }

    ALWAYS_INLINE Utf16FlyString to_ascii_lowercase() const
    {
        auto view = m_data.utf16_view();

        if (view.has_latin1_storage()) {
            if (!any_of(view.latin1_span(), is_ascii_upper_alpha))
                return *this;
        } else {
            if (!any_of(view.utf16_span(), is_ascii_upper_alpha))
                return *this;
        }

        return view.to_ascii_lowercase();
    }

    ALWAYS_INLINE Utf16FlyString to_ascii_uppercase() const
    {
        auto view = m_data.utf16_view();

        if (view.has_latin1_storage()) {
            if (!any_of(view.latin1_span(), is_ascii_lower_alpha))
                return *this;
        } else {
            if (!any_of(view.utf16_span(), is_ascii_lower_alpha))
                return *this;
        }

        return view.to_ascii_uppercase();
    }

    ALWAYS_INLINE Utf16FlyString to_ascii_titlecase() const
    {
        return view().to_ascii_titlecase();
    }

    template<Arithmetic T>
    ALWAYS_INLINE Optional<T> to_number(TrimWhitespace trim_whitespace = TrimWhitespace::Yes, int base = 10) const
    {
        return m_data.to_number<T>(trim_whitespace, base);
    }

    ALWAYS_INLINE Utf16FlyString& operator=(Utf16String const& string)
    {
        *this = Utf16FlyString { string };
        return *this;
    }

    [[nodiscard]] ALWAYS_INLINE bool operator==(Utf16FlyString const& other) const { return m_data.raw({}) == other.m_data.raw({}); }
    [[nodiscard]] ALWAYS_INLINE bool operator==(Utf16String const& other) const { return m_data == other; }
    [[nodiscard]] ALWAYS_INLINE bool operator==(Utf16View const& other) const { return m_data == other; }
    [[nodiscard]] ALWAYS_INLINE bool operator==(StringView other) const { return m_data == other; }

    [[nodiscard]] ALWAYS_INLINE int operator<=>(Utf16FlyString const& other) const { return m_data.operator<=>(other.m_data); }
    [[nodiscard]] ALWAYS_INLINE int operator<=>(Utf16View const& other) const { return m_data.operator<=>(other); }

    [[nodiscard]] ALWAYS_INLINE bool equals_ignoring_ascii_case(Utf16FlyString const& other) const
    {
        if (*this == other)
            return true;
        return m_data.equals_ignoring_ascii_case(other.m_data);
    }

    [[nodiscard]] ALWAYS_INLINE bool equals_ignoring_ascii_case(Utf16View const& other) const { return m_data.equals_ignoring_ascii_case(other); }
    [[nodiscard]] ALWAYS_INLINE bool equals_ignoring_ascii_case(StringView other) const { return view().equals_ignoring_ascii_case(other); }

    [[nodiscard]] ALWAYS_INLINE bool starts_with(StringView string) const { return view().starts_with(string); }
    [[nodiscard]] ALWAYS_INLINE bool starts_with_ignoring_ascii_case(StringView string) const { return view().starts_with_ignoring_ascii_case(string); }

    template<typename... Ts>
    [[nodiscard]] ALWAYS_INLINE bool is_one_of(Ts&&... strings) const
    {
        return (this->operator==(forward<Ts>(strings)) || ...);
    }

    template<typename... Ts>
    [[nodiscard]] ALWAYS_INLINE bool is_one_of_ignoring_ascii_case(Ts&&... strings) const
    {
        return (this->equals_ignoring_ascii_case(forward<Ts>(strings)) || ...);
    }

    [[nodiscard]] ALWAYS_INLINE u32 hash() const { return m_data.hash(); }
    [[nodiscard]] ALWAYS_INLINE u32 ascii_case_insensitive_hash() const { return view().ascii_case_insensitive_hash(); }
    [[nodiscard]] ALWAYS_INLINE bool is_empty() const { return m_data.is_empty(); }
    [[nodiscard]] ALWAYS_INLINE bool is_ascii() const { return m_data.is_ascii(); }

    [[nodiscard]] ALWAYS_INLINE size_t length_in_code_units() const { return m_data.length_in_code_units(); }
    [[nodiscard]] ALWAYS_INLINE size_t length_in_code_points() const { return m_data.length_in_code_points(); }

    [[nodiscard]] ALWAYS_INLINE char16_t code_unit_at(size_t code_unit_offset) const { return m_data.code_unit_at(code_unit_offset); }
    [[nodiscard]] ALWAYS_INLINE u32 code_point_at(size_t code_unit_offset) const { return m_data.code_point_at(code_unit_offset); }

    [[nodiscard]] ALWAYS_INLINE size_t code_unit_offset_of(size_t code_point_offset) const { return m_data.code_unit_offset_of(code_point_offset); }
    [[nodiscard]] ALWAYS_INLINE size_t code_point_offset_of(size_t code_unit_offset) const { return m_data.code_point_offset_of(code_unit_offset); }

    constexpr Utf16FlyString(Badge<SentinelOptionalTraits<Utf16FlyString>>, nullptr_t)
        : m_data(Badge<Utf16FlyString> {}, nullptr)
    {
    }

    [[nodiscard]] constexpr bool is_invalid(Badge<SentinelOptionalTraits<Utf16FlyString>>) const { return m_data.raw({}) == 0; }

    // This is primarily interesting to unit tests.
    [[nodiscard]] static size_t number_of_utf16_fly_strings();

    [[nodiscard]] static constexpr Utf16FlyString from_ascii_short_string_without_validation(char const* data, size_t length)
    {
        VERIFY(length <= Detail::MAX_SHORT_STRING_BYTE_COUNT);
        auto short_string = Detail::ShortString::create_with_byte_count(length);
        for (size_t i = 0; i < length; ++i)
            short_string.storage[i] = static_cast<u8>(data[i]);
        return Utf16FlyString { Detail::Utf16StringBase { short_string } };
    }

    [[nodiscard]] static constexpr Utf16FlyString from_ascii_short_string_without_validation(char16_t const* data, size_t length)
    {
        VERIFY(length <= Detail::MAX_SHORT_STRING_BYTE_COUNT);
        auto short_string = Detail::ShortString::create_with_byte_count(length);
        for (size_t i = 0; i < length; ++i)
            short_string.storage[i] = static_cast<u8>(data[i]);
        return Utf16FlyString { Detail::Utf16StringBase { short_string } };
    }

private:
    ALWAYS_INLINE constexpr explicit Utf16FlyString(Detail::Utf16StringBase data)
        : m_data(move(data))
    {
    }

    template<typename ViewType>
    static Optional<Utf16FlyString> create_fly_string_from_cache(ViewType const&);

    Detail::Utf16StringBase m_data;
};

template<>
struct SentinelOptionalTraits<Utf16FlyString> {
    static constexpr Utf16FlyString sentinel_value() { return Utf16FlyString({}, nullptr); }
    static constexpr bool is_sentinel(Utf16FlyString const& value) { return value.is_invalid({}); }
};

template<>
class Optional<Utf16FlyString> : public SentinelOptional<Utf16FlyString> {
    AK_MAKE_DEFAULT_MOVABLE(Optional);
    AK_MAKE_DEFAULT_COPYABLE(Optional);

public:
    using SentinelOptional::SentinelOptional;
    ALWAYS_INLINE ~Optional() = default;
};

template<>
struct Traits<Utf16FlyString> : public DefaultTraits<Utf16FlyString> {
    static unsigned hash(Utf16FlyString const& string) { return string.hash(); }
    static constexpr bool may_have_slow_equality_check() { return false; }
};

struct ASCIICaseInsensitiveUtf16FlyStringTraits : public Traits<Utf16FlyString> {
    static unsigned hash(Utf16FlyString const& string) { return string.ascii_case_insensitive_hash(); }
    static bool equals(Utf16FlyString const& a, Utf16FlyString const& b) { return a.equals_ignoring_ascii_case(b); }
};

template<>
struct Formatter<Utf16FlyString> : Formatter<Utf16String> {
    ErrorOr<void> format(FormatBuilder& builder, Utf16FlyString const& string)
    {
        return Formatter<Utf16String> {}.format(builder, string.to_utf16_string());
    }
};

namespace Detail {

template<>
inline constexpr bool IsHashCompatible<Utf16View, Utf16FlyString> = true;

template<>
inline constexpr bool IsHashCompatible<Utf16FlyString, Utf16View> = true;

template<>
inline constexpr bool IsHashCompatible<Utf16String, Utf16FlyString> = true;

template<>
inline constexpr bool IsHashCompatible<Utf16FlyString, Utf16String> = true;

}

}

[[nodiscard]] ALWAYS_INLINE constexpr AK::Utf16FlyString operator""_utf16_fly_string(char const* string, size_t length)
{
    // OPTIMIZATION: Short ASCII strings become compile-time constants with no runtime validation or table lookup.
    if (length <= AK::Detail::MAX_SHORT_STRING_BYTE_COUNT
        && AK::all_of(string, string + length, AK::is_ascii)) {
        return AK::Utf16FlyString::from_ascii_short_string_without_validation(string, length);
    }

    AK::StringView view { string, length };

    ASSERT(AK::Utf8View { view }.validate());
    return AK::Utf16FlyString::from_utf8_without_validation(view);
}

[[nodiscard]] ALWAYS_INLINE constexpr AK::Utf16FlyString operator""_utf16_fly_string(char16_t const* string, size_t length)
{
    // OPTIMIZATION: Short ASCII strings become compile-time constants with no runtime work.
    if (length <= AK::Detail::MAX_SHORT_STRING_BYTE_COUNT
        && AK::all_of(string, string + length, AK::is_ascii))
        return AK::Utf16FlyString::from_ascii_short_string_without_validation(string, length);

    return AK::Utf16FlyString::from_utf16({ string, length });
}
