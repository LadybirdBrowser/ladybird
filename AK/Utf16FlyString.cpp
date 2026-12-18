/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/HashTable.h>
#include <AK/Mutex.h>
#include <AK/Singleton.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16StaticStringTable.h>
#include <AK/kmalloc.h>

namespace AK {

struct Utf16FlyStringTableHashTraits : public Traits<Detail::Utf16StringData const*> {
    static u32 hash(Detail::Utf16StringData const* string) { return string->hash(); }
    static bool equals(Detail::Utf16StringData const* a, Detail::Utf16StringData const* b) { return *a == *b; }
    static constexpr bool may_have_slow_equality_check() { return true; }
};

struct alignas(64) Utf16FlyStringShard {
    // Interned data only removes itself once its destructor holds this mutex, so lookups must try_ref() entries, and
    // nothing may drop a string reference while holding it.
    Mutex mutex;
    HashTable<Detail::Utf16StringData const*, Utf16FlyStringTableHashTraits> strings;
};

static constexpr size_t UTF16_FLY_STRING_SHARD_COUNT = 64;

struct Utf16FlyStringTable {
    AK_ALLOC_WITH_KMALLOC;

    Array<Utf16FlyStringShard, UTF16_FLY_STRING_SHARD_COUNT> shards;
};

static Utf16FlyStringTable& utf16_fly_string_table()
{
    static Singleton<Utf16FlyStringTable> table;
    return *table;
}

static Utf16FlyStringShard& utf16_fly_string_shard(u32 hash)
{
    auto& table = utf16_fly_string_table();
    return table.shards[(hash ^ (hash >> 16)) & (UTF16_FLY_STRING_SHARD_COUNT - 1)];
}

namespace Detail {

#if defined(AK_OS_WINDOWS)
extern "C" u32 const g_utf16_static_string_data[];
u32 const* utf16_static_string_data_table() { return g_utf16_static_string_data; }
#endif

void did_destroy_utf16_fly_string_data(Badge<Detail::Utf16StringData>, Detail::Utf16StringData const& data)
{
    auto const hash = data.hash();
    auto& shard = utf16_fly_string_shard(hash);
    MutexLocker locker { shard.mutex };

    // An equal string may have replaced this entry while the destructor waited for the mutex.
    auto it = shard.strings.find(hash, [&](auto const& entry) { return entry == &data; });
    if (it != shard.strings.end())
        shard.strings.remove(it);
}

}

// Finds the static string with the given content. The table of static strings is read-only, so this takes no lock.
template<typename ViewType>
static Optional<u32> find_static_string_offset(ViewType const& string, u32 hash)
{
    constexpr size_t mask = Detail::UTF16_STATIC_STRING_LOOKUP_TABLE_SIZE - 1;
    static_assert(is_power_of_two(Detail::UTF16_STATIC_STRING_LOOKUP_TABLE_SIZE));

    for (size_t index = hash & mask;; index = (index + 1) & mask) {
        auto entry = Detail::g_utf16_static_string_lookup_table[index];
        if (entry == 0)
            return {};
        if (static_cast<u32>(entry >> 32) != hash)
            continue;
        auto offset = static_cast<u32>(entry) - 1;
        if (*Detail::utf16_static_string_data(offset) == string)
            return offset;
    }
}

template<typename ViewType>
Optional<Utf16FlyString> Utf16FlyString::create_fly_string_from_cache(ViewType const& string)
{
    if (string.is_empty())
        return {};

    size_t length_in_code_units = 0;
    if constexpr (IsSame<ViewType, StringView>) {
        if (string.length() <= Detail::MAX_SHORT_STRING_BYTE_COUNT && string.is_ascii())
            return Utf16String::from_utf8_without_validation(string);
        // NB: This is the string's length in code units only if it is ASCII, as all but a few static strings are. The
        //     length is a filter here, and a string that is not ASCII is longer in bytes than in code units.
        length_in_code_units = string.length();
    } else {
        if (string.length_in_code_units() <= Detail::MAX_SHORT_STRING_BYTE_COUNT && string.is_ascii())
            return Utf16String::from_utf16(string);
        length_in_code_units = string.length_in_code_units();
    }

    auto const hash = string.hash();

    if (length_in_code_units >= Detail::UTF16_STATIC_STRING_MIN_LENGTH_IN_CODE_UNITS) {
        if (auto offset = find_static_string_offset(string, hash); offset.has_value())
            return Utf16FlyString::from_static_string_offset(*offset);
    }

    auto& shard = utf16_fly_string_shard(hash);
    MutexLocker locker { shard.mutex };

    auto it = shard.strings.find(hash, [&](auto const& entry) { return *entry == string; });
    if (it != shard.strings.end() && (*it)->try_ref())
        return Utf16FlyString { Detail::Utf16StringBase(adopt_ref(**it)) };

    return {};
}

Utf16FlyString Utf16FlyString::from_utf8(StringView string)
{
    if (auto result = create_fly_string_from_cache(string); result.has_value())
        return result.release_value();
    return Utf16String::from_utf8(string);
}

Utf16FlyString Utf16FlyString::from_ascii_without_validation(StringView string)
{
    if (auto result = create_fly_string_from_cache(string); result.has_value())
        return result.release_value();
    return Utf16String::from_ascii_without_validation(string.bytes());
}

Utf16FlyString Utf16FlyString::from_utf8_without_validation(StringView string)
{
    if (auto result = create_fly_string_from_cache(string); result.has_value())
        return result.release_value();
    return Utf16String::from_utf8_without_validation(string);
}

Utf16FlyString Utf16FlyString::from_utf16(Utf16View const& string)
{
    if (auto result = create_fly_string_from_cache(string); result.has_value())
        return result.release_value();
    return Utf16String::from_utf16(string);
}

Utf16FlyString::Utf16FlyString(Utf16String const& string)
{
    // NB: A string without long storage is its own fly string.
    if (!string.has_long_storage()) {
        m_data = string;
        return;
    }

    auto const* data = string.data({});

    // NB: The empty string is a short string as a fly string, whatever storage the string has.
    if (data->length_in_code_units() == 0) {
        m_data = Detail::Utf16StringBase {};
        return;
    }

    if (data->is_fly_string()) {
        m_data = string;
        return;
    }

    auto const hash = data->hash();

    if (auto offset = find_static_string_offset(data->utf16_view(), hash); offset.has_value()) {
        m_data = Detail::Utf16StringBase::from_static_string_offset(*offset);
        return;
    }

    auto& shard = utf16_fly_string_shard(hash);
    MutexLocker locker { shard.mutex };

    if (auto it = shard.strings.find(hash, [&](auto const& entry) { return *entry == *data; }); it != shard.strings.end() && (*it)->try_ref()) {
        m_data = Detail::Utf16StringBase(adopt_ref(**it));
        return;
    }

    // Replaces any equal entry that is waiting to be removed by its destructor.
    m_data = string;
    shard.strings.set(data);
    data->mark_as_fly_string({});
}

size_t Utf16FlyString::number_of_utf16_fly_strings()
{
    auto& table = utf16_fly_string_table();
    size_t count = 0;
    for (auto& shard : table.shards) {
        MutexLocker locker { shard.mutex };
        count += shard.strings.size();
    }
    return count;
}

}
