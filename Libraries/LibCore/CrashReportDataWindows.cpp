/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/CrashReportDataWindows.h>

#include <AK/Windows.h>

namespace Core::CrashReportData {

static void put_big_endian(BinaryID& binary, size_t offset, u32 value)
{
    for (size_t i = 0; i < sizeof(value); ++i)
        binary.bytes[offset + i] = static_cast<u8>(value >> (24 - 8 * i));
}

static bool read_codeview_id(u8 const* bytes, IMAGE_OPTIONAL_HEADER64 const& optional_header, BinaryID& binary)
{
    if (optional_header.NumberOfRvaAndSizes <= IMAGE_DIRECTORY_ENTRY_DEBUG)
        return false;
    auto image_size = optional_header.SizeOfImage;
    auto const& directory = optional_header.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG];
    if (!directory.VirtualAddress || directory.Size > image_size || directory.VirtualAddress > image_size - directory.Size)
        return false;

    constexpr u32 codeview_size = 4 + sizeof(GUID) + sizeof(u32);
    auto const* entries = reinterpret_cast<IMAGE_DEBUG_DIRECTORY const*>(bytes + directory.VirtualAddress);
    for (size_t i = 0; i < directory.Size / sizeof(IMAGE_DEBUG_DIRECTORY); ++i) {
        auto const& entry = entries[i];
        if (entry.Type != IMAGE_DEBUG_TYPE_CODEVIEW || entry.SizeOfData < codeview_size || !entry.AddressOfRawData
            || entry.AddressOfRawData > image_size - codeview_size)
            continue;
        auto const* codeview = bytes + entry.AddressOfRawData;
        if (__builtin_memcmp(codeview, "RSDS", 4) != 0)
            continue;

        GUID guid;
        __builtin_memcpy(&guid, codeview + 4, sizeof(guid));
        u32 age;
        __builtin_memcpy(&age, codeview + 4 + sizeof(guid), sizeof(age));
        put_big_endian(binary, 0, guid.Data1);
        binary.bytes[4] = static_cast<u8>(guid.Data2 >> 8);
        binary.bytes[5] = static_cast<u8>(guid.Data2);
        binary.bytes[6] = static_cast<u8>(guid.Data3 >> 8);
        binary.bytes[7] = static_cast<u8>(guid.Data3);
        __builtin_memcpy(binary.bytes.data() + 8, guid.Data4, sizeof(guid.Data4));
        put_big_endian(binary, 8 + sizeof(guid.Data4), age);
        binary.size = sizeof(guid) + sizeof(age);
        return true;
    }
    return false;
}

bool image_at_base(void const* base, Image& image)
{
    image = {};
    auto const* bytes = static_cast<u8 const*>(base);
    auto const& dos_header = *reinterpret_cast<IMAGE_DOS_HEADER const*>(bytes);
    if (dos_header.e_magic != IMAGE_DOS_SIGNATURE || dos_header.e_lfanew <= 0)
        return false;
    auto const& nt_headers = *reinterpret_cast<IMAGE_NT_HEADERS64 const*>(bytes + dos_header.e_lfanew);
    if (nt_headers.Signature != IMAGE_NT_SIGNATURE || nt_headers.OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC)
        return false;

    auto const& optional_header = nt_headers.OptionalHeader;
    u64 image_size = optional_header.SizeOfImage;
    u64 sections_offset = static_cast<u64>(dos_header.e_lfanew) + offsetof(IMAGE_NT_HEADERS64, OptionalHeader) + nt_headers.FileHeader.SizeOfOptionalHeader;
    if (sections_offset + nt_headers.FileHeader.NumberOfSections * sizeof(IMAGE_SECTION_HEADER) > image_size)
        return false;

    auto image_base = reinterpret_cast<FlatPtr>(base);
    image.relocation = image_base;
    auto const* sections = reinterpret_cast<IMAGE_SECTION_HEADER const*>(bytes + sections_offset);
    for (WORD i = 0; i < nt_headers.FileHeader.NumberOfSections; ++i) {
        auto const& section = sections[i];
        if (!(section.Characteristics & IMAGE_SCN_MEM_EXECUTE) || section.VirtualAddress >= image_size)
            continue;
        u64 size = section.Misc.VirtualSize ? section.Misc.VirtualSize : section.SizeOfRawData;
        size = min(size, image_size - section.VirtualAddress);
        auto start = image_base + section.VirtualAddress;
        auto end = start + size;
        image.start = image.start ? min(image.start, start) : start;
        image.end = max(image.end, end);
    }

    if (!read_codeview_id(bytes, optional_header, image.binary)) {
        put_big_endian(image.binary, 0, nt_headers.FileHeader.TimeDateStamp);
        put_big_endian(image.binary, sizeof(u32), optional_header.SizeOfImage);
        image.binary.size = 2 * sizeof(u32);
    }
    return image.end > image.start;
}

}
