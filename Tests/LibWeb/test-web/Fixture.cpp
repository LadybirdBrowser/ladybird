/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Fixture.h"
#include "Application.h"

#include <AK/ByteBuffer.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <fcntl.h>
#include <stdlib.h>

namespace TestWeb {

static ByteString s_fixtures_path;

// Key function for Fixture
Fixture::~Fixture() = default;

Optional<Fixture&> Fixture::lookup(StringView name)
{
    for (auto const& fixture : all()) {
        if (fixture->name() == name)
            return *fixture;
    }
    return {};
}

Vector<NonnullOwnPtr<Fixture>>& Fixture::all()
{
    static Vector<NonnullOwnPtr<Fixture>> fixtures;
    return fixtures;
}

class HttpEchoServerFixture final : public Fixture {
public:
    virtual ErrorOr<void> setup(WebView::WebContentOptions&) override;
    virtual void teardown_impl() override;
    virtual StringView name() const override { return "HttpEchoServer"sv; }
    virtual bool is_running() const override { return m_process.has_value(); }

private:
    ByteString m_script_path { "http-test-server.py" };
    Optional<Core::Process> m_process;
    Core::Handle m_stdin;
    OwnPtr<Core::File> m_stdout_file;
};

ErrorOr<void> HttpEchoServerFixture::setup(WebView::WebContentOptions& web_content_options)
{
    auto const script_path = LexicalPath::join(s_fixtures_path, m_script_path);
    // Path where http-test-server.py writes the AIA test root CA. Must match the certificate trusted by
    // TestWeb::Application::create_platform_options.
    auto const ca_cert_path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("ladybird-aia-test-ca-{}.pem", Core::System::getpid())).string();

    auto const downloads_directory = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("ladybird-test-web-downloads-{}", Core::System::getpid())).string();

    auto const arguments = Vector { script_path.string(), "--directory", Application::the().test_root_path, "--ca-cert-output", ca_cert_path, "--downloads-directory", downloads_directory, "--exit-when-stdin-closes" };

    auto const log_path = LexicalPath::join(Application::the().results_directory, "http-test-server.log"sv).string();

    auto stdin_pipe = TRY(Core::System::pipe2(O_CLOEXEC, Core::System::PipeReadEnd::ReadExternally));
    auto stdout_pipe = TRY(Core::System::pipe2(O_CLOEXEC));
    auto stderr_file = TRY(Core::File::open(ByteString::formatted("{}.stderr", log_path), Core::File::OpenMode::Write));

    auto const process_options = Core::ProcessSpawnOptions {
        .executable = Application::the().python_executable_path,
        .search_for_executable_in_path = true,
        .arguments = arguments,
        .standard_input = Core::StandardStream::handle(stdin_pipe[0]),
        .standard_output = Core::StandardStream::handle(stdout_pipe[1]),
        .standard_error = Core::StandardStream::handle(stderr_file->handle()),
    };

    TRY(Core::Directory::create(downloads_directory, Core::Directory::CreateDirectories::Yes));
    Application::the().downloads_directory = downloads_directory;

    auto process = Core::Process::spawn(process_options);
    if (process.is_error()) {
        Application::the().downloads_directory = {};
        (void)FileSystem::remove(downloads_directory, FileSystem::RecursionMode::Allowed);
        return process.release_error();
    }
    m_process = process.release_value();

    stdin_pipe[0].close();
    m_stdin = move(stdin_pipe[1]);
    stdout_pipe[1].close();

    m_stdout_file = MUST(Core::File::adopt_handle(move(stdout_pipe[0]), Core::File::OpenMode::Read));

    StringBuilder first_line;
    while (true) {
        char byte = 0;
        auto read = TRY(m_stdout_file->read_some({ &byte, 1 }));
        if (read.is_empty() || byte == '\n')
            break;
        first_line.append(byte);
    }
    auto const raw_output = first_line.to_byte_string();

    // The first line holds the HTTP port, followed by the HTTPS port if the server could set one up.
    auto const ports = raw_output.split_view(' ');
    if (auto const maybe_port = ports.is_empty() ? Optional<u16> {} : ports[0].to_number<u16>(); maybe_port.has_value())
        web_content_options.echo_server_port = maybe_port.value();
    else
        warnln("Failed to read echo server port from buffer: '{}'", raw_output);

    if (ports.size() > 1) {
        if (auto const maybe_port = ports[1].to_number<u16>(); maybe_port.has_value())
            web_content_options.https_echo_server_port = maybe_port.value();
        else
            warnln("Failed to read HTTPS echo server port from buffer: '{}'", raw_output);
    }

    return {};
}

void HttpEchoServerFixture::teardown_impl()
{
    VERIFY(m_process.has_value());

    // Close the server's stdin to signal it to exit.
    m_stdin.close();
    if (auto termination_or_error = m_process->wait_for_termination(); termination_or_error.is_error())
        warnln("Failed to wait for HTTP echo server to exit, error: {}", termination_or_error.error());

    m_process = {};
    m_stdout_file = nullptr;
    auto const ca_cert_path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("ladybird-aia-test-ca-{}.pem", Core::System::getpid())).string();
    (void)FileSystem::remove(ca_cert_path, FileSystem::RecursionMode::Disallowed);
    if (auto downloads_directory = exchange(Application::the().downloads_directory, {}); downloads_directory.has_value())
        (void)FileSystem::remove(*downloads_directory, FileSystem::RecursionMode::Allowed);
}

// The native messaging hosts that the test extension in Extensions/native-messaging asks for, in the two directories
// that the browser looks for a host in.
class NativeMessagingHostFixture final : public Fixture {
public:
    virtual ErrorOr<void> setup(WebView::WebContentOptions&) override;
    virtual void teardown_impl() override;
    virtual StringView name() const override { return "NativeMessagingHost"sv; }
    virtual bool is_running() const override { return Application::the().native_messaging_host_directory.has_value(); }
};

#if !defined(AK_OS_WINDOWS)
static ByteString quoted_for_shell(StringView text)
{
    return ByteString::formatted("'{}'", text.replace("'"sv, "'\\''"sv, ReplaceMode::All));
}
#endif

ErrorOr<void> NativeMessagingHostFixture::setup(WebView::WebContentOptions&)
{
#if defined(AK_OS_WINDOWS)
    // FIXME: Make a host that Windows can start.
    return {};
#else
    // The directory has a program that the browser starts, so it is one that only this user can write to.
    auto directory_template = LexicalPath::join(Core::StandardPaths::tempfile_directory(), "ladybird-test-web-native-messaging-XXXXXX"sv).string();
    auto directory_buffer = TRY(ByteBuffer::copy(directory_template.bytes()));
    TRY(directory_buffer.try_append('\0'));
    if (!mkdtemp(reinterpret_cast<char*>(directory_buffer.data())))
        return Error::from_syscall("mkdtemp"sv, errno);
    ByteString directory { reinterpret_cast<char const*>(directory_buffer.data()) };
    Application::the().native_messaging_host_directory = directory;

    auto script_path = LexicalPath::absolute_path(TRY(Core::System::getcwd()), LexicalPath::join(s_fixtures_path, "native-messaging-host.py"sv).string());
    auto host_path = LexicalPath::join(directory, "test-host"sv).string();
    auto host = TRY(Core::File::open(host_path, Core::File::OpenMode::Write, 0755));
    TRY(host->write_until_depleted(ByteString::formatted("#!/bin/sh\nexec {} {} \"$@\"\n", quoted_for_shell(Application::the().python_executable_path), quoted_for_shell(script_path))));

    auto write_manifest = [&](StringView subdirectory, StringView name, StringView path, StringView allowed_extension) -> ErrorOr<void> {
        auto manifest_directory = LexicalPath::join(directory, subdirectory).string();
        TRY(Core::Directory::create(manifest_directory, Core::Directory::CreateDirectories::Yes));
        JsonArray allowed_extensions;
        allowed_extensions.must_append(allowed_extension);
        JsonObject manifest;
        manifest.set("name"sv, name);
        manifest.set("description"sv, "A native messaging host for tests"sv);
        manifest.set("path"sv, path);
        manifest.set("type"sv, "stdio"sv);
        manifest.set("allowed_extensions"sv, move(allowed_extensions));
        auto file = TRY(Core::File::open(LexicalPath::join(manifest_directory, ByteString::formatted("{}.json", name)).string(), Core::File::OpenMode::Write));
        return file->write_until_depleted(manifest.serialized());
    };
    static constexpr auto extension_id = "native-messaging@extensions.tests.ladybird.org"sv;
    TRY(write_manifest("first"sv, "org.ladybird.test_host"sv, host_path, extension_id));
    TRY(write_manifest("first"sv, "org.ladybird.missing_host"sv, LexicalPath::join(directory, "missing-host"sv).string(), extension_id));
    TRY(write_manifest("first"sv, "org.ladybird.other_host"sv, host_path, "other@extensions.tests.ladybird.org"sv));
    TRY(write_manifest("second"sv, "org.ladybird.test_host"sv, host_path, extension_id));
    TRY(write_manifest("second"sv, "org.ladybird.second_host"sv, host_path, extension_id));
    TRY(write_manifest("second"sv, "org.ladybird.Capital_Host"sv, host_path, extension_id));
    return {};
#endif
}

void NativeMessagingHostFixture::teardown_impl()
{
    if (auto directory = exchange(Application::the().native_messaging_host_directory, {}); directory.has_value())
        (void)FileSystem::remove(*directory, FileSystem::RecursionMode::Allowed);
}

void Fixture::initialize_fixtures()
{
    s_fixtures_path = LexicalPath::join(Application::the().test_root_path, "Fixtures"sv).string();

    auto& registry = all();
    registry.append(make<HttpEchoServerFixture>());
    registry.append(make<NativeMessagingHostFixture>());
}

}
