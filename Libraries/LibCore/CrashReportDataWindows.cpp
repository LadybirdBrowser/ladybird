/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Span.h>
#include <LibCore/CrashReportDataWindows.h>

#include <AK/Windows.h>

namespace Core::CrashReportData {

static void put_big_endian(BinaryID& binary, size_t offset, u32 value)
{
    for (size_t i = 0; i < sizeof(value); ++i)
        binary.bytes[offset + i] = static_cast<u8>(value >> (24 - 8 * i));
}

static constexpr u32 codeview_header_size = 4 + sizeof(GUID) + sizeof(u32);

// The record holds a signature, the PDB's GUID and age, and the path the PDB was linked to.
static ReadonlyBytes find_codeview_record(u8 const* bytes, IMAGE_OPTIONAL_HEADER64 const& optional_header)
{
    if (optional_header.NumberOfRvaAndSizes <= IMAGE_DIRECTORY_ENTRY_DEBUG)
        return {};
    auto image_size = optional_header.SizeOfImage;
    auto const& directory = optional_header.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG];
    if (!directory.VirtualAddress || directory.Size > image_size || directory.VirtualAddress > image_size - directory.Size)
        return {};

    auto const* entries = reinterpret_cast<IMAGE_DEBUG_DIRECTORY const*>(bytes + directory.VirtualAddress);
    for (size_t i = 0; i < directory.Size / sizeof(IMAGE_DEBUG_DIRECTORY); ++i) {
        auto const& entry = entries[i];
        if (entry.Type != IMAGE_DEBUG_TYPE_CODEVIEW || entry.SizeOfData < codeview_header_size || entry.SizeOfData > image_size
            || !entry.AddressOfRawData || entry.AddressOfRawData > image_size - entry.SizeOfData)
            continue;
        auto const* codeview = bytes + entry.AddressOfRawData;
        if (__builtin_memcmp(codeview, "RSDS", 4) == 0)
            return { codeview, entry.SizeOfData };
    }
    return {};
}

static BinaryID binary_id(u8 const* bytes, IMAGE_NT_HEADERS64 const& nt_headers)
{
    BinaryID binary;
    auto codeview = find_codeview_record(bytes, nt_headers.OptionalHeader);
    if (codeview.is_empty()) {
        put_big_endian(binary, 0, nt_headers.FileHeader.TimeDateStamp);
        put_big_endian(binary, sizeof(u32), nt_headers.OptionalHeader.SizeOfImage);
        binary.size = 2 * sizeof(u32);
        return binary;
    }

    GUID guid;
    __builtin_memcpy(&guid, codeview.data() + 4, sizeof(guid));
    u32 age;
    __builtin_memcpy(&age, codeview.data() + 4 + sizeof(guid), sizeof(age));
    put_big_endian(binary, 0, guid.Data1);
    binary.bytes[4] = static_cast<u8>(guid.Data2 >> 8);
    binary.bytes[5] = static_cast<u8>(guid.Data2);
    binary.bytes[6] = static_cast<u8>(guid.Data3 >> 8);
    binary.bytes[7] = static_cast<u8>(guid.Data3);
    __builtin_memcpy(binary.bytes.data() + 8, guid.Data4, sizeof(guid.Data4));
    put_big_endian(binary, 8 + sizeof(guid.Data4), age);
    binary.size = sizeof(guid) + sizeof(age);
    return binary;
}

static IMAGE_NT_HEADERS64 const* find_nt_headers(u8 const* bytes)
{
    auto const& dos_header = *reinterpret_cast<IMAGE_DOS_HEADER const*>(bytes);
    if (dos_header.e_magic != IMAGE_DOS_SIGNATURE || dos_header.e_lfanew <= 0)
        return nullptr;
    auto const& nt_headers = *reinterpret_cast<IMAGE_NT_HEADERS64 const*>(bytes + dos_header.e_lfanew);
    if (nt_headers.Signature != IMAGE_NT_SIGNATURE || nt_headers.OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC)
        return nullptr;
    return &nt_headers;
}

// PDB paths can lie in the home directory of whoever built the binary, so only the last part is ever copied.
static void copy_file_name(ReadonlyBytes path, Array<char, 256>& name)
{
    size_t start = 0;
    size_t end = 0;
    for (; end < path.size() && path[end] != '\0'; end++) {
        if (path[end] == '\\' || path[end] == '/')
            start = end + 1;
    }
    auto length = end - start;
    if (length < name.size())
        __builtin_memcpy(name.data(), path.data() + start, length);
}

static ReadonlyBytes find_exported_name(u8 const* bytes, IMAGE_OPTIONAL_HEADER64 const& optional_header)
{
    if (optional_header.NumberOfRvaAndSizes <= IMAGE_DIRECTORY_ENTRY_EXPORT)
        return {};
    auto image_size = optional_header.SizeOfImage;
    auto address = optional_header.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    if (!address || image_size < sizeof(IMAGE_EXPORT_DIRECTORY) || address > image_size - sizeof(IMAGE_EXPORT_DIRECTORY))
        return {};

    // Linkers do not always align the directory.
    IMAGE_EXPORT_DIRECTORY directory;
    __builtin_memcpy(&directory, bytes + address, sizeof(directory));
    if (!directory.Name || directory.Name >= image_size)
        return {};
    return { bytes + directory.Name, image_size - directory.Name };
}

ModuleFile module_file_at_base(void const* base)
{
    ModuleFile file;
    auto const* bytes = static_cast<u8 const*>(base);
    auto const* nt_headers = find_nt_headers(bytes);
    if (!nt_headers)
        return file;

    file.binary = binary_id(bytes, *nt_headers);
    file.timestamp = nt_headers->FileHeader.TimeDateStamp;
    file.image_size = nt_headers->OptionalHeader.SizeOfImage;
    copy_file_name(find_exported_name(bytes, nt_headers->OptionalHeader), file.path);
    if (auto codeview = find_codeview_record(bytes, nt_headers->OptionalHeader); !codeview.is_empty())
        copy_file_name(codeview.slice(codeview_header_size), file.pdb_name);
    return file;
}

bool image_at_base(void const* base, Image& image)
{
    image = {};
    auto const* bytes = static_cast<u8 const*>(base);
    auto const* found_nt_headers = find_nt_headers(bytes);
    if (!found_nt_headers)
        return false;

    auto const& nt_headers = *found_nt_headers;
    auto const& optional_header = nt_headers.OptionalHeader;
    auto headers_offset = static_cast<u64>(reinterpret_cast<u8 const*>(found_nt_headers) - bytes);
    u64 image_size = optional_header.SizeOfImage;
    u64 sections_offset = headers_offset + offsetof(IMAGE_NT_HEADERS64, OptionalHeader) + nt_headers.FileHeader.SizeOfOptionalHeader;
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

    image.binary = binary_id(bytes, nt_headers);
    return image.end > image.start;
}

}
