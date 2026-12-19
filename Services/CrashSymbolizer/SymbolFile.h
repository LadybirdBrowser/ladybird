/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/Handle.h>

namespace CrashSymbolizer {

// The function symbols of an ELF binary, read from a file that the crashed process named and that anyone could have put
// there. Every read is bounded and checked against the file's size.
class SymbolFile {
    AK_MAKE_NONCOPYABLE(SymbolFile);
    AK_MAKE_NONMOVABLE(SymbolFile);

public:
    AK_ALLOC_WITH_KMALLOC;

    // A regular file that was opened before the sandbox, of which nothing has been read yet.
    struct Input {
        Core::Handle handle;
        u64 size { 0 };
    };
    static ErrorOr<Input> open_input(StringView path);

    // Fails before reading any symbols if the binary in the file is not the expected one.
    static ErrorOr<NonnullOwnPtr<SymbolFile>> read(Input const&, Core::CrashReportData::BinaryID const& expected_binary);

    bool has_binary(Core::CrashReportData::BinaryID const& binary) const
    {
        return binary.size == m_binary.size && binary.bytes == m_binary.bytes;
    }

    // The function whose extent contains the object address, as "name + offset".
    Optional<ByteString> describe(u64 address) const;

private:
    struct SymbolTable {
        ByteBuffer symbols;
        ByteBuffer strings;
    };

    SymbolFile() = default;

    Core::CrashReportData::BinaryID m_binary;
    // The full symbol table first, if the binary still has it, then the dynamic one.
    Vector<SymbolTable, 2> m_symbol_tables;
};

}
