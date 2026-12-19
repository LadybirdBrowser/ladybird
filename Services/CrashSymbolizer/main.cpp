/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/Hex.h>
#include <AK/OwnPtr.h>
#include <CrashSymbolizer/SymbolFile.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <LibSandbox/Sandbox.h>
#include <LibSandbox/Seccomp.h>
#include <signal.h>

// Names the frames of a crash report from the symbols of the files their binaries were loaded from. Each line of the
// standard input asks for one frame as "<build ID> <object address> <path>", in hex but for the path, and the line of
// the standard output with the same number names that frame, or is empty. The process that crashed recorded the paths,
// so the symbolizer may read only those files, and nothing it writes is trusted.

static constexpr size_t maximum_request_size = 64 * KiB;

struct Request {
    ByteString path;
    Core::CrashReportData::BinaryID binary;
    u64 address { 0 };
};

static Optional<Request> parse_request(StringView line)
{
    auto binary_end = line.find(' ');
    if (!binary_end.has_value())
        return {};
    auto address_end = line.find(' ', binary_end.value() + 1);
    if (!address_end.has_value())
        return {};

    Request request;
    auto binary = decode_hex(line.substring_view(0, binary_end.value()));
    if (binary.is_error() || binary.value().is_empty() || binary.value().size() > request.binary.bytes.size())
        return {};
    binary.value().bytes().copy_to(request.binary.bytes);
    request.binary.size = binary.value().size();

    auto address = line.substring_view(binary_end.value() + 1, address_end.value() - binary_end.value() - 1).to_number<u64>(TrimWhitespace::No, 16);
    if (!address.has_value())
        return {};
    request.address = address.value();

    request.path = line.substring_view(address_end.value() + 1);
    if (!request.path.starts_with('/'))
        return {};
    return request;
}

// The sandbox leaves the symbolizer no file system to reach, as the files it reads are open before it is entered.
static ErrorOr<void> enter_sandbox()
{
    TRY(Sandbox::restrict_filesystem({}));

    Sandbox::SeccompPolicy policy;
    policy.allow_file_descriptor_operations();
    policy.allow_common_runtime();
    TRY(policy.install());
    return {};
}

ErrorOr<int> ladybird_main(Main::Arguments)
{
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));

    auto standard_input = TRY(Core::File::standard_input());
    auto request_text = TRY(standard_input->read_until_eof());
    if (request_text.size() > maximum_request_size)
        return Error::from_string_literal("The request is too large");

    // An empty line is a request too, as each line of the output answers the request on the same line.
    auto lines = StringView { request_text.bytes() }.split_view('\n', SplitBehavior::KeepEmpty);
    if (!lines.is_empty() && lines.last().is_empty())
        lines.take_last();
    Vector<Optional<Request>> requests;
    for (auto line : lines)
        requests.append(parse_request(line));

    TRY(Sandbox::install_no_new_privileges());
    TRY(Sandbox::configure_runtime());

    // Nothing is read from the files before the sandbox is entered, so nothing in them can run outside of it.
    HashMap<ByteString, Optional<CrashSymbolizer::SymbolFile::Input>> inputs;
    for (auto const& request : requests) {
        if (!request.has_value() || inputs.contains(request->path))
            continue;
        auto input = CrashSymbolizer::SymbolFile::open_input(request->path);
        if (input.is_error())
            inputs.set(request->path, {});
        else
            inputs.set(request->path, input.release_value());
    }

    TRY(enter_sandbox());

    auto output = TRY(Core::File::standard_output());
    HashMap<ByteString, OwnPtr<CrashSymbolizer::SymbolFile>> symbol_files;
    for (auto const& request : requests) {
        Optional<ByteString> description;
        auto const* input = request.has_value() ? &inputs.find(request->path)->value : nullptr;
        if (input && input->has_value()) {
            // A file is only read for the first build ID asked of it, as that is the only one it can have.
            auto& symbol_file = symbol_files.ensure(request->path, [&]() -> OwnPtr<CrashSymbolizer::SymbolFile> {
                auto result = CrashSymbolizer::SymbolFile::read(input->value(), request->binary);
                if (result.is_error())
                    return nullptr;
                return result.release_value();
            });
            if (symbol_file && symbol_file->has_binary(request->binary))
                description = symbol_file->describe(request->address);
        }
        // Each frame is reported as soon as it is named, so that the frames named before a timeout are kept.
        auto line = ByteString::formatted("{}\n", description.value_or({}));
        TRY(output->write_until_depleted(line.bytes()));
    }
    return 0;
}
