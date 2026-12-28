/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/CharacterTypes.h>
#include <AK/NonnullRefPtr.h>
#include <AK/StringBase.h>
#include <AK/StringView.h>
#include <AK/Utf16StringData.h>
#include <AK/Utf16View.h>

namespace AK::Detail {

// The lowest byte of the word distinguishes three forms of storage.
// - Short storage holds up to seven Latin-1 bytes or three UTF-16 code units inline. Bits 2..4 give the length
//   in code units. The width flags are both clear for ASCII. Keep this layout in sync with AK/Rust/src/lib.rs.
// - Static storage: the byte is STATIC_STRING_TAG, and the word holds the offset of the string's data in the table of
//   static strings above it. A static string is a fly string, and a Utf16String made from one shares its word.
// - Long storage: the word is a pointer to a Utf16StringData, which is reference-counted. Its lowest bit is clear.
// Only long storage has a reference count, so SHORT_STRING_FLAG alone tells whether a string has one.
class Utf16StringBase {
public:
    static constexpr u8 SHORT_LATIN1_FLAG = 0x20;
    static constexpr u8 SHORT_UTF16_FLAG = 0x40;
    static constexpr u8 SHORT_STRING_LENGTH_MASK = 0x1c;
    static constexpr u8 STATIC_STRING_TAG = 0x80 | StringBase::SHORT_STRING_FLAG;
    static constexpr unsigned STATIC_STRING_OFFSET_SHIFT_COUNT = 8;

    constexpr Utf16StringBase()
        : Utf16StringBase(ShortString::create_empty())
    {
    }

    explicit constexpr Utf16StringBase(ShortString short_string)
        : m_value { .short_ascii_string = short_string }
    {
    }

    ALWAYS_INLINE explicit Utf16StringBase(NonnullRefPtr<Utf16StringData const> value)
        : m_value { .data = &value.leak_ref() }
    {
    }

    ALWAYS_INLINE Utf16StringBase(Utf16StringBase const& other)
        : m_value(other.m_value)
    {
        if (has_long_storage()) {
            if (auto const* data = data_without_union_member_assertion())
                data->ref();
        }
    }

    constexpr Utf16StringBase(Utf16StringBase&& other)
        : m_value(other.m_value)
    {
        other.m_value = { .short_ascii_string = ShortString::create_empty() };
    }

    ALWAYS_INLINE constexpr ~Utf16StringBase()
    {
        if !consteval {
            destroy_string();
        }
    }

    ALWAYS_INLINE operator Utf16View() const& LIFETIME_BOUND { return utf16_view(); }
    explicit operator Utf16View() const&& = delete;

    [[nodiscard]] ALWAYS_INLINE String to_utf8(AllowLonelySurrogates allow_lonely_surrogates = AllowLonelySurrogates::Yes) const
    {
        return MUST(utf16_view().to_utf8(allow_lonely_surrogates));
    }

    [[nodiscard]] ALWAYS_INLINE String to_utf8_but_should_be_ported_to_utf16(AllowLonelySurrogates allow_lonely_surrogates = AllowLonelySurrogates::Yes) const
    {
        return to_utf8(allow_lonely_surrogates);
    }

    [[nodiscard]] ALWAYS_INLINE ByteString to_byte_string(AllowLonelySurrogates allow_lonely_surrogates = AllowLonelySurrogates::Yes) const
    {
        return MUST(utf16_view().to_byte_string(allow_lonely_surrogates));
    }

    [[nodiscard]] ALWAYS_INLINE StringView ascii_view() const& LIFETIME_BOUND
    {
        if (has_short_ascii_storage())
            return short_ascii_string_without_union_member_assertion().bytes();

        if (auto const* data = string_data())
            return data->ascii_view();
        return {};
    }

    [[nodiscard]] ALWAYS_INLINE Utf16View utf16_view() const& LIFETIME_BOUND
    {
        if (has_short_storage()) {
            auto length = length_in_code_units();
            if (raw() & SHORT_UTF16_FLAG) {
                auto const* units = reinterpret_cast<char16_t const*>(&m_value);
#if __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
                // The tag and one padding byte precede the aligned UTF-16 payload.
                ++units;
#endif
                return Utf16View { units, length };
            }
            return Utf16View::from_latin1({ short_ascii_string_without_union_member_assertion().storage, length }, has_short_ascii_storage());
        }

        if (auto const* data = string_data())
            return data->utf16_view();
        return {};
    }

    StringView ascii_view() const&& = delete;
    Utf16View utf16_view() const&& = delete;

    template<Arithmetic T>
    ALWAYS_INLINE Optional<T> to_number(TrimWhitespace trim_whitespace = TrimWhitespace::Yes, int base = 10) const
    {
        return utf16_view().to_number<T>(trim_whitespace, base);
    }

    ALWAYS_INLINE Utf16StringBase& operator=(Utf16StringBase const& other)
    {
        if (&other != this) {
            if (has_long_storage()) {
                if (auto const* data = data_without_union_member_assertion())
                    data->unref();
            }

            m_value = other.m_value;

            if (has_long_storage()) {
                if (auto const* data = data_without_union_member_assertion())
                    data->ref();
            }
        }

        return *this;
    }

    ALWAYS_INLINE Utf16StringBase& operator=(Utf16StringBase&& other)
    {
        if (has_long_storage()) {
            if (auto const* data = data_without_union_member_assertion())
                data->unref();
        }

        m_value = exchange(other.m_value, { .short_ascii_string = ShortString::create_empty() });
        return *this;
    }

    [[nodiscard]] ALWAYS_INLINE bool operator==(Utf16StringBase const& other) const
    {
        // NB: A string with short or static storage has no other word, so two of them are equal only as the same word.
        if (!has_long_storage() && !other.has_long_storage())
            return bit_cast<FlatPtr>(m_value) == bit_cast<FlatPtr>(other.m_value);

        if (has_long_storage() && other.has_long_storage()) {
            auto const* this_data = data_without_union_member_assertion();
            auto const* other_data = other.data_without_union_member_assertion();

            if (!this_data || !other_data)
                return this_data == other_data;

            return *this_data == *other_data;
        }

        return utf16_view() == other.utf16_view();
    }

    [[nodiscard]] ALWAYS_INLINE bool operator==(Utf16View const& other) const { return utf16_view() == other; }
    [[nodiscard]] ALWAYS_INLINE bool operator==(StringView other) const { return utf16_view() == other; }

    [[nodiscard]] ALWAYS_INLINE int operator<=>(Utf16StringBase const& other) const { return utf16_view().operator<=>(other.utf16_view()); }
    [[nodiscard]] ALWAYS_INLINE int operator<=>(Utf16View const& other) const { return utf16_view().operator<=>(other); }

    [[nodiscard]] ALWAYS_INLINE bool equals_ignoring_ascii_case(Utf16View const& other) const { return utf16_view().equals_ignoring_ascii_case(other); }
    [[nodiscard]] ALWAYS_INLINE bool equals_ignoring_ascii_case(Utf16StringBase const& other) const { return utf16_view().equals_ignoring_ascii_case(other.utf16_view()); }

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

    [[nodiscard]] ALWAYS_INLINE u32 hash() const
    {
        if (has_short_storage())
            return utf16_view().hash();

        if (auto const* data = string_data())
            return data->hash();
        return string_hash<char16_t>(nullptr, 0);
    }

    [[nodiscard]] ALWAYS_INLINE bool is_empty() const { return length_in_code_units() == 0uz; }
    [[nodiscard]] ALWAYS_INLINE bool is_ascii() const { return utf16_view().is_ascii(); }
    [[nodiscard]] ALWAYS_INLINE bool is_ascii_whitespace() const { return utf16_view().is_ascii_whitespace(); }

    [[nodiscard]] ALWAYS_INLINE size_t length_in_code_units() const
    {
        if (has_short_storage())
            return (raw() & SHORT_STRING_LENGTH_MASK) >> StringBase::SHORT_STRING_BYTE_COUNT_SHIFT_COUNT;

        if (auto const* data = string_data())
            return data->length_in_code_units();
        return 0;
    }

    [[nodiscard]] ALWAYS_INLINE size_t length_in_code_points() const
    {
        if (has_short_storage())
            return utf16_view().length_in_code_points();

        if (auto const* data = string_data())
            return data->length_in_code_points();
        return 0;
    }

    [[nodiscard]] ALWAYS_INLINE char16_t code_unit_at(size_t code_unit_offset) const { return utf16_view().code_unit_at(code_unit_offset); }
    [[nodiscard]] ALWAYS_INLINE u32 code_point_at(size_t code_unit_offset) const { return utf16_view().code_point_at(code_unit_offset); }

    [[nodiscard]] ALWAYS_INLINE size_t code_unit_offset_of(size_t code_point_offset) const
    {
        if (has_ascii_storage())
            return code_point_offset;
        return utf16_view().code_unit_offset_of(code_point_offset);
    }

    [[nodiscard]] ALWAYS_INLINE size_t code_point_offset_of(size_t code_unit_offset) const
    {
        if (has_ascii_storage())
            return code_unit_offset;
        return utf16_view().code_point_offset_of(code_unit_offset);
    }

    [[nodiscard]] ALWAYS_INLINE Utf16CodePointIterator begin() const { return utf16_view().begin(); }
    [[nodiscard]] ALWAYS_INLINE Utf16CodePointIterator end() const { return utf16_view().end(); }

    [[nodiscard]] ALWAYS_INLINE Utf16View substring_view(size_t code_unit_offset, size_t code_unit_length) const LIFETIME_BOUND
    {
        return utf16_view().substring_view(code_unit_offset, code_unit_length);
    }

    [[nodiscard]] ALWAYS_INLINE Utf16View substring_view(size_t code_unit_offset) const LIFETIME_BOUND
    {
        return utf16_view().substring_view(code_unit_offset);
    }

    ALWAYS_INLINE Optional<size_t> find_code_unit_offset(char16_t needle, size_t start_offset = 0) const
    {
        return utf16_view().find_code_unit_offset(needle, start_offset);
    }

    ALWAYS_INLINE Optional<size_t> find_code_unit_offset(Utf16View const& needle, size_t start_offset = 0) const
    {
        return utf16_view().find_code_unit_offset(needle, start_offset);
    }

    ALWAYS_INLINE Optional<size_t> find_code_unit_offset_ignoring_case(Utf16View const& needle, size_t start_offset = 0) const
    {
        return utf16_view().find_code_unit_offset_ignoring_case(needle, start_offset);
    }

    [[nodiscard]] ALWAYS_INLINE bool contains(char16_t needle) const { return find_code_unit_offset(needle).has_value(); }
    [[nodiscard]] ALWAYS_INLINE bool contains(Utf16View const& needle) const { return find_code_unit_offset(needle).has_value(); }
    [[nodiscard]] ALWAYS_INLINE bool contains_any_of(ReadonlySpan<u32> needles) const { return utf16_view().contains_any_of(needles); }

    [[nodiscard]] ALWAYS_INLINE size_t count(Utf16View const& needle) const { return utf16_view().count(needle); }

    [[nodiscard]] ALWAYS_INLINE bool starts_with(char16_t needle) const { return utf16_view().starts_with(needle); }
    [[nodiscard]] ALWAYS_INLINE bool starts_with(Utf16View const& needle) const { return utf16_view().starts_with(needle); }

    [[nodiscard]] ALWAYS_INLINE bool ends_with(char16_t needle) const { return utf16_view().ends_with(needle); }
    [[nodiscard]] ALWAYS_INLINE bool ends_with(Utf16View const& needle) const { return utf16_view().ends_with(needle); }

    [[nodiscard]] ALWAYS_INLINE Vector<Utf16View> split_view(char16_t needle, SplitBehavior split_behavior) const { return utf16_view().split_view(needle, split_behavior); }
    [[nodiscard]] ALWAYS_INLINE Vector<Utf16View> split_view(Utf16View const& needle, SplitBehavior split_behavior) const { return utf16_view().split_view(needle, split_behavior); }

    template<typename Callback>
    ALWAYS_INLINE void for_each_split_view(char16_t separator, SplitBehavior split_behavior, Callback&& callback) const
    {
        utf16_view().for_each_split_view(separator, split_behavior, forward<Callback>(callback));
    }

    template<typename Callback>
    ALWAYS_INLINE void for_each_split_view(Utf16View const& separator, SplitBehavior split_behavior, Callback&& callback) const
    {
        utf16_view().for_each_split_view(separator, split_behavior, forward<Callback>(callback));
    }

    [[nodiscard]] constexpr bool has_short_storage() const
    {
        return (raw() & STATIC_STRING_TAG) == StringBase::SHORT_STRING_FLAG;
    }

    [[nodiscard]] constexpr bool has_short_ascii_storage() const
    {
        return (raw() & (STATIC_STRING_TAG | SHORT_LATIN1_FLAG | SHORT_UTF16_FLAG)) == StringBase::SHORT_STRING_FLAG;
    }

    [[nodiscard]] constexpr bool has_static_storage() const
    {
        if consteval {
            return m_value.short_ascii_string.byte_count_and_short_string_flag == STATIC_STRING_TAG;
        } else {
            return short_ascii_string_without_union_member_assertion().byte_count_and_short_string_flag == STATIC_STRING_TAG;
        }
    }

    [[nodiscard]] static constexpr bool is_static_string_raw(FlatPtr raw) { return (raw & 0xff) == STATIC_STRING_TAG; }

    // The offset of the data of a string with static storage in the table of static strings, in 8-byte words.
    [[nodiscard]] constexpr u32 static_string_offset() const
    {
        return static_cast<u32>(raw() >> STATIC_STRING_OFFSET_SHIFT_COUNT);
    }

    [[nodiscard]] static constexpr Utf16StringBase from_static_string_offset(u32 offset_in_words)
    {
        ShortString static_string;
        static_string.byte_count_and_short_string_flag = STATIC_STRING_TAG;
        for (size_t i = 0; i < sizeof(offset_in_words) && i < MAX_SHORT_STRING_BYTE_COUNT; ++i) {
#if __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
            static_string.storage[i] = static_cast<u8>(offset_in_words >> (i * 8));
#else
            static_string.storage[MAX_SHORT_STRING_BYTE_COUNT - 1 - i] = static_cast<u8>(offset_in_words >> (i * 8));
#endif
        }
        return Utf16StringBase { static_string };
    }

    [[nodiscard]] ALWAYS_INLINE bool has_fly_string_storage() const
    {
        if (!has_long_storage())
            return true;
        auto const* data = data_without_union_member_assertion();
        return !data || data->is_fly_string();
    }

    [[nodiscard]] constexpr FlatPtr raw_identity() const { return raw(); }

    // This is primarily interesting to unit tests.
    [[nodiscard]] ALWAYS_INLINE bool has_long_ascii_storage() const
    {
        if (auto const* data = string_data())
            return data->has_ascii_storage();
        return false;
    }

    // This is primarily interesting to unit tests.
    [[nodiscard]] ALWAYS_INLINE bool has_ascii_storage() const
    {
        return has_short_ascii_storage() || has_long_ascii_storage();
    }

    // This is primarily interesting to unit tests.
    [[nodiscard]] ALWAYS_INLINE bool has_long_utf16_storage() const
    {
        if (auto const* data = string_data())
            return data->has_utf16_storage();
        return false;
    }

    // Whether the string is a pointer to reference-counted data.
    [[nodiscard]] ALWAYS_INLINE bool has_long_storage() const
    {
        return (short_ascii_string_without_union_member_assertion().byte_count_and_short_string_flag & StringBase::SHORT_STRING_FLAG) == 0;
    }

    [[nodiscard]] ALWAYS_INLINE Utf16StringData const* data(Badge<Utf16FlyString>) const
    {
        VERIFY(has_long_storage());
        return data_without_union_member_assertion();
    }

    template<OneOf<Utf16String, Utf16FlyString> T>
    constexpr Utf16StringBase(Badge<T>, nullptr_t)
        : m_value { .data = nullptr }
    {
    }

    [[nodiscard]] constexpr FlatPtr raw(Badge<Utf16FlyString>) const { return raw(); }

    template<OneOf<Utf16String, Utf16FlyString> T>
    [[nodiscard]] constexpr FlatPtr leak_raw(Badge<T>)
    {
        auto raw_value = raw();
        m_value = { .short_ascii_string = ShortString::create_empty() };
        return raw_value;
    }

    // NB: Adopts a raw value previously produced by raw(), together with ownership of one
    //     reference to its data if it has long storage. For FFI bridges that retain the raw
    //     representation of a string.
    template<OneOf<Utf16String, Utf16FlyString> T>
    [[nodiscard]] ALWAYS_INLINE static Utf16StringBase adopt_raw(Badge<T>, FlatPtr raw)
    {
        Utf16StringBase string;
        auto const** data = __builtin_launder(&string.m_value.data);
        *data = bit_cast<Utf16StringData const*>(raw);
        return string;
    }

protected:
    [[nodiscard]] constexpr FlatPtr raw() const
    {
        if consteval {
            // NB: A string made at compile time has short or static storage, which the short string holds.
            FlatPtr raw_value = m_value.short_ascii_string.byte_count_and_short_string_flag;
            for (size_t i = 0; i < MAX_SHORT_STRING_BYTE_COUNT; ++i) {
#if __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
                raw_value |= static_cast<FlatPtr>(m_value.short_ascii_string.storage[i]) << ((i + 1) * 8);
#else
                raw_value |= static_cast<FlatPtr>(m_value.short_ascii_string.storage[i]) << ((MAX_SHORT_STRING_BYTE_COUNT - i) * 8);
#endif
            }
            return raw_value;
        } else {
            return bit_cast<FlatPtr>(m_value);
        }
    }

    // The data of a string that does not have short storage: reference-counted data, or the data of a static string.
    [[nodiscard]] ALWAYS_INLINE Utf16StringData const* string_data() const
    {
        if (has_long_storage()) [[likely]]
            return data_without_union_member_assertion();
        if (has_static_storage())
            return utf16_static_string_data(static_string_offset());
        return nullptr;
    }

    ALWAYS_INLINE void destroy_string() const
    {
        if (has_long_storage()) {
            if (auto const* data = data_without_union_member_assertion())
                data->unref();
        }
    }

    // This is technically **invalid**! See StringBase for details.
    ALWAYS_INLINE ShortString const& short_ascii_string_without_union_member_assertion() const { return *__builtin_launder(&m_value.short_ascii_string); }
    ALWAYS_INLINE Utf16StringData const* data_without_union_member_assertion() const { return *__builtin_launder(&m_value.data); }

    union {
        ShortString short_ascii_string;
        Utf16StringData const* data;
    } m_value;
};

}
