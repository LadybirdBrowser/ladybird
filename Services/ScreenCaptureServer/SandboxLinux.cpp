/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibSandbox/Sandbox.h>
#include <LibSandbox/Seccomp.h>
#include <ScreenCaptureServer/Sandbox.h>

#include <link.h>

namespace ScreenCaptureServer {

// PipeWire looks each of its modules up by path again whenever it sets up a context, though the modules that it loaded
// before this stay loaded, and they need not lie within the build.
static ErrorOr<void> add_pipewire_module_directories(Vector<Sandbox::PathRule>& paths)
{
    Vector<ByteString> directories;
    dl_iterate_phdr([](dl_phdr_info* info, size_t, void* data) {
        auto& directories = *static_cast<Vector<ByteString>*>(data);
        StringView name { info->dlpi_name, strlen(info->dlpi_name) };
        if (name.starts_with('/') && LexicalPath::basename(name).starts_with("libpipewire-module-"sv)) {
            auto directory = LexicalPath::dirname(name);
            if (!directories.contains_slow(directory))
                directories.append(move(directory));
        }
        return 0;
    },
        &directories);
    for (auto const& directory : directories)
        TRY(Sandbox::add_path_if_exists(paths, directory, Sandbox::PathRule::Access::ReadOnly));
    return {};
}

ErrorOr<void> apply_sandbox(StringView)
{
    TRY(Sandbox::install_no_new_privileges());
    TRY(Sandbox::configure_runtime());

    auto executable_path = TRY(Core::System::current_executable_path());
    auto build_root = LexicalPath::dirname(LexicalPath::dirname(executable_path));

    Vector<Sandbox::PathRule> paths;
    // cpptrace opens loaded ELF objects when symbolizing in-process stack traces.
    TRY(Sandbox::add_path_if_exists(paths, executable_path, Sandbox::PathRule::Access::ReadOnly));
    TRY(Sandbox::add_path_if_exists(paths, LexicalPath::join(build_root, "lib"sv).string(), Sandbox::PathRule::Access::ReadOnly));
    TRY(Sandbox::add_loaded_library_directories(paths, build_root));
    TRY(add_pipewire_module_directories(paths));
    TRY(Sandbox::add_path_if_exists(paths, "/proc/self"sv, Sandbox::PathRule::Access::ReadOnly));
    // PipeWire's library reads its configuration whenever it is set up, which is once the sandbox is on.
    for (auto directory : { "/usr/share/pipewire"sv, "/usr/local/share/pipewire"sv, "/etc/pipewire"sv })
        TRY(Sandbox::add_path_if_exists(paths, directory, Sandbox::PathRule::Access::ReadOnly));
    TRY(Sandbox::add_path_if_exists(paths, LexicalPath::join(Core::StandardPaths::config_directory(), "pipewire"sv).string(), Sandbox::PathRule::Access::ReadOnly));
    TRY(Sandbox::restrict_filesystem(paths.span()));

    // No socket is connected here: Hub hands over the connection to PipeWire that the desktop's portal opened for each
    // source, and the frames come in memory that the desktop shares.
    Sandbox::SeccompPolicy policy;
    policy.allow_readonly_file_opens();
    policy.allow_filesystem_metadata_queries();
    policy.allow_file_descriptor_operations();
    policy.allow_ipc();
    policy.allow_epoll();
    // The connection to the renderer is a socket pair that the server makes.
    policy.allow_socket_pairs();
    // PipeWire names its threads by writing to /proc, and carries on when it can't.
    policy.refuse_writable_file_opens();
    // If /etc/passwd lacks the user, glibc may load an NSS module. PipeWire can continue without the username.
    policy.refuse_executable_mappings();
    policy.allow_common_runtime();
    TRY(policy.install());

    return {};
}

}
