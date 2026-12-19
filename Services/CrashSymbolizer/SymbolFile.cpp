/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <AK/Checked.h>
#include <AK/Demangle.h>
#include <CrashSymbolizer/SymbolFile.h>
#include <LibCore/CrashReportDataLinux.h>
#include <LibCore/System.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace CrashSymbolizer {

using namespace Core::CrashReportData;

static constexpr u64 maximum_file_size = 4 * GiB;
static constexpr u64 maximum_header_table_size = 4 * MiB;
static constexpr u64 maximum_notes_size = 64 * KiB;
static constexpr u64 maximum_symbol_table_size = 128 * MiB;
// All the symbol tables a run reads together, as a request can name many large binaries.
static u64 s_remaining_symbol_table_budget = 512 * MiB;

class FileReader {
public:
    FileReader(int fd, u64 size)
        : m_fd(fd)
        , m_size(size)
    {
    }

    ErrorOr<ByteBuffer> read(u64 offset, u64 size, u64 maximum_size) const
    {
        if (size > maximum_size)
            return Error::from_string_literal("The read is too large");
        auto buffer = TRY(ByteBuffer::create_uninitialized(size));
        TRY(read_into(offset, buffer.bytes()));
        return buffer;
    }

    template<typename T>
    ErrorOr<T> read_object(u64 offset) const
    {
        T object;
        TRY(read_into(offset, { reinterpret_cast<u8*>(&object), sizeof(T) }));
        return object;
    }

private:
    ErrorOr<void> read_into(u64 offset, Bytes destination) const
    {
        if (Checked<u64>::addition_would_overflow(offset, destination.size()) || offset + destination.size() > m_size)
            return Error::from_string_literal("The read is outside of the file");
        size_t read = 0;
        while (read < destination.size()) {
            auto result = pread(m_fd, destination.data() + read, destination.size() - read, static_cast<off_t>(offset + read));
            if (result < 0 && errno == EINTR)
                continue;
            if (result < 0)
                return Error::from_errno(errno);
            if (result == 0)
                return Error::from_string_literal("The file ended early");
            read += result;
        }
        return {};
    }

    int m_fd { -1 };
    u64 m_size { 0 };
};

template<typename T>
static ReadonlySpan<T> objects_in(ByteBuffer const& buffer)
{
    return { reinterpret_cast<T const*>(buffer.data()), buffer.size() / sizeof(T) };
}

static ErrorOr<BinaryID> read_build_id(FileReader const& file, ElfW(Ehdr) const& header)
{
    if (header.e_phentsize != sizeof(ElfW(Phdr)))
        return Error::from_string_literal("The program headers have an unknown size");
    auto program_headers = TRY(file.read(header.e_phoff, static_cast<u64>(header.e_phnum) * sizeof(ElfW(Phdr)), maximum_header_table_size));
    for (auto const& program_header : objects_in<ElfW(Phdr)>(program_headers)) {
        if (program_header.p_type != PT_NOTE)
            continue;
        auto notes = file.read(program_header.p_offset, program_header.p_filesz, maximum_notes_size);
        if (notes.is_error())
            continue;
        BinaryID binary;
        if (read_build_id_from_notes(notes.value().data(), notes.value().size(), binary))
            return binary;
    }
    return Error::from_string_literal("The binary has no build ID");
}

ErrorOr<SymbolFile::Input> SymbolFile::open_input(StringView path)
{
    // A device can do something on being opened, so only a path to a regular file is opened at all.
    if (!S_ISREG(TRY(Core::System::stat(path)).st_mode))
        return Error::from_string_literal("Not a regular file");
    // A FIFO swapped in since would block the open.
    auto handle = Core::Handle::adopt(TRY(Core::System::open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)));
    auto metadata = TRY(Core::System::fstat(handle.fd()));
    if (!S_ISREG(metadata.st_mode))
        return Error::from_string_literal("Not a regular file");
    if (static_cast<u64>(metadata.st_size) > maximum_file_size)
        return Error::from_string_literal("The file is too large");
    return Input { move(handle), static_cast<u64>(metadata.st_size) };
}

ErrorOr<NonnullOwnPtr<SymbolFile>> SymbolFile::read(Input const& input, BinaryID const& expected_binary)
{
    FileReader file { input.handle.fd(), input.size };

    auto header = TRY(file.read_object<ElfW(Ehdr)>(0));
    if (__builtin_memcmp(header.e_ident, ELFMAG, SELFMAG) != 0)
        return Error::from_string_literal("Not an ELF binary");
    if (header.e_ident[EI_CLASS] != (sizeof(FlatPtr) == 8 ? ELFCLASS64 : ELFCLASS32) || header.e_ident[EI_DATA] != ELFDATA2LSB)
        return Error::from_string_literal("The binary is for another architecture");

    auto symbol_file = adopt_own(*new SymbolFile);
    symbol_file->m_binary = TRY(read_build_id(file, header));
    if (!symbol_file->has_binary(expected_binary))
        return Error::from_string_literal("The file holds another binary");

    if (header.e_shentsize != sizeof(ElfW(Shdr)))
        return symbol_file;
    auto section_headers = TRY(file.read(header.e_shoff, static_cast<u64>(header.e_shnum) * sizeof(ElfW(Shdr)), maximum_header_table_size));
    auto sections = objects_in<ElfW(Shdr)>(section_headers);
    // A stripped binary keeps only the functions it exports, in its dynamic symbol table.
    for (u32 type : { SHT_SYMTAB, SHT_DYNSYM }) {
        for (auto const& section : sections) {
            if (section.sh_type != type || section.sh_entsize != sizeof(ElfW(Sym)) || section.sh_link >= sections.size())
                continue;
            auto const& string_section = sections[section.sh_link];
            if (string_section.sh_type != SHT_STRTAB)
                continue;
            if (section.sh_size > s_remaining_symbol_table_budget || string_section.sh_size > s_remaining_symbol_table_budget - section.sh_size)
                continue;
            // Reads that fail count too, as they can read as much before failing.
            s_remaining_symbol_table_budget -= section.sh_size + string_section.sh_size;
            auto symbols = file.read(section.sh_offset, section.sh_size, maximum_symbol_table_size);
            auto strings = file.read(string_section.sh_offset, string_section.sh_size, maximum_symbol_table_size);
            if (symbols.is_error() || strings.is_error())
                continue;
            symbol_file->m_symbol_tables.append({ symbols.release_value(), strings.release_value() });
            break;
        }
    }
    return symbol_file;
}

Optional<ByteString> SymbolFile::describe(u64 address) const
{
    // Only a function whose extent contains the address names it. The nearest symbol before the address can be unrelated
    // code, as a stripped binary has no symbols for most of its functions.
    for (auto const& table : m_symbol_tables) {
        auto strings = table.strings.bytes();
        for (auto const& symbol : objects_in<ElfW(Sym)>(table.symbols)) {
            auto type = ELF64_ST_TYPE(symbol.st_info);
            if ((type != STT_FUNC && type != STT_GNU_IFUNC) || symbol.st_shndx == SHN_UNDEF)
                continue;
            if (address < symbol.st_value || address - symbol.st_value >= symbol.st_size || symbol.st_name >= strings.size())
                continue;
            auto const* name = reinterpret_cast<char const*>(strings.data() + symbol.st_name);
            auto name_length = strnlen(name, strings.size() - symbol.st_name);
            if (name_length == 0 || name_length == strings.size() - symbol.st_name)
                continue;
            auto description = ByteString::formatted("{} + {:#x}", demangle({ name, name_length }), address - symbol.st_value);
            if (!all_of(description.view(), is_ascii_printable))
                return {};
            return description;
        }
    }
    return {};
}

}
