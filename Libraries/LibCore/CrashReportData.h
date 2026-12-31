/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/AssertionFailure.h>
#include <LibCore/Export.h>

namespace Core::CrashReportData {

constexpr u32 report_magic = 0x4c424354;
constexpr size_t maximum_frames = AK::maximum_assertion_backtrace_frames;

struct BinaryID {
    Array<u8, 32> bytes {};
    u32 size { 0 };
};

struct Image {
    FlatPtr start { 0 };
    FlatPtr end { 0 };
    FlatPtr relocation { 0 };
    BinaryID binary;
};

// Records are read by later launches, which may be other builds, so these values never change.
enum class FailureKind : u32 {
    None = 0,
    Verification = 1,
    Assertion = 2,
    RustPanic = 3,
    SandboxViolation = 4,
    MainReturnedError = 5,
    UnexpectedError = 6,
};

struct Assertion {
    FailureKind kind { FailureKind::None };
    u32 length { 0 };
    u32 truncated { 0 };
    Array<char, 2048> message {};
};

struct ReportHeader {
    u32 magic { report_magic };
    i32 signal { 0 };
    i32 code { 0 };
    BinaryID executable;
    Assertion assertion;
    u32 frame_count { 0 };
};

struct ReportFrame {
    BinaryID binary;
    u64 address { 0 };
    u32 description_length { 0 };
    Array<char, 2048> description {};
};

// The browser uses the space after the frames for its build description. The compositor uses it for the devices
// it initialized, so their names survive a crash before the browser hears from it.
constexpr u64 process_description_offset = sizeof(ReportHeader) + maximum_frames * sizeof(ReportFrame);

struct VulkanDescription {
    Array<char, 384> device {};
};

struct WebGLDescription {
    Array<char, 32> render_node {};
    Array<char, 512> renderer {};
};

struct CodeAddress {
    BinaryID binary;
    u64 address { 0 };
};

struct SignalContext {
    CodeAddress program_counter;
    CodeAddress return_address;
    u64 fault_address { 0 };
    u32 has_fault_address { 0 };
    u32 return_address_is_candidate { 0 };
};

// A later launch can recover a browser's record. Keep the header, frames and build description at fixed offsets.
constexpr u64 build_description_offset = process_description_offset;
constexpr size_t maximum_build_description_length = 16 * KiB;
constexpr u64 signal_context_offset = build_description_offset + sizeof(u32) + maximum_build_description_length;

// The files that a report names its binaries by. On Linux, a process records those of the binaries it has loaded when it
// lists them, not when it crashes. On Windows, it records the binaries that a stack is in as it writes the stack, and
// gives only their file names.
struct ModuleFile {
    BinaryID binary;
    Array<char, 256> path {};
#if defined(AK_OS_WINDOWS)
    // Symbol servers index a PDB by its name and GUID, and the binary itself by its name, timestamp and size.
    Array<char, 256> pdb_name {};
    u32 timestamp { 0 };
    u32 image_size { 0 };
#endif
};
constexpr size_t maximum_module_files = 512;
constexpr u64 module_file_count_offset = signal_context_offset + sizeof(SignalContext);
constexpr u64 module_files_offset = module_file_count_offset + sizeof(u64);
constexpr u64 record_size = module_files_offset + maximum_module_files * sizeof(ModuleFile);

// Bounded and allocation-free, suitable for a fatal assertion callback.
CORE_API Assertion sanitize_assertion(AK::AssertionFailureKind, char const* message);
// The sandbox's description of a system call it refused, e.g. "disallowed syscall fcntl (72), [...], args [...]".
CORE_API Assertion sanitize_sandbox_violation(char const* description);
CORE_API void describe_backtrace_frame(ReportFrame&, AK::AssertionBacktraceFrame const&);
CORE_API StringView sanitize_backtrace_symbol(StringView);

}
