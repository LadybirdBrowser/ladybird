/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/FFIHelpers.h>
#include <AK/Utf16FlyString.h>

extern "C" void ak_remove_fly_string(FlatPtr);
extern "C" size_t ak_fly_string_count();

namespace AK {
namespace Detail {

#if defined(AK_OS_WINDOWS)
extern "C" u32 const g_utf16_static_string_data[];
u32 const* utf16_static_string_data_table() { return g_utf16_static_string_data; }
#endif

void will_destroy_utf16_fly_string_data(Badge<Detail::Utf16StringData>, Detail::Utf16StringData const& data)
{
    ak_remove_fly_string(reinterpret_cast<FlatPtr>(&data));
}

}

Utf16FlyString Utf16FlyString::from_utf8(StringView string)
{
    if (string.is_ascii())
        return from_ascii_without_validation(string);
    return Utf16String::from_utf8(string);
}

Utf16FlyString Utf16FlyString::from_ascii_without_validation(StringView string)
{
    return adopt_raw(ladybird_utf16_fly_string_from_latin1(string.bytes().data(), string.length()));
}

Utf16FlyString Utf16FlyString::from_utf8_without_validation(StringView string)
{
    if (string.is_ascii())
        return from_ascii_without_validation(string);
    return Utf16String::from_utf8_without_validation(string);
}

Utf16FlyString Utf16FlyString::from_utf16(Utf16View const& string)
{
    if (string.has_latin1_storage())
        return adopt_raw(ladybird_utf16_fly_string_from_latin1(string.latin1_span().data(), string.length_in_code_units()));
    return adopt_raw(ladybird_utf16_fly_string_from_utf16(reinterpret_cast<u16 const*>(string.utf16_span().data()), string.length_in_code_units()));
}

Utf16FlyString::Utf16FlyString(Utf16String const& string)
    : m_data(Detail::Utf16StringBase::adopt_raw(Badge<Utf16FlyString> {}, ladybird_utf16_fly_string_from_utf16_string(string.raw_identity())))
{
}

size_t Utf16FlyString::number_of_utf16_fly_strings()
{
    return ak_fly_string_count();
}

}
