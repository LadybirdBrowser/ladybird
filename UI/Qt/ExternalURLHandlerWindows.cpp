/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibThreading/Thread.h>
#include <LibThreading/ThreadPool.h>
#include <UI/Qt/ExternalURLHandler.h>
#include <UI/Qt/WindowsAssociations.h>

#include <AK/Windows.h>
#include <objbase.h>
#include <shellapi.h>

namespace Ladybird {

static constexpr StringView ladybird_prog_id = LADYBIRD_WINDOWS_PROG_ID ""sv;

template<typename Callback>
static decltype(auto) with_com(Callback callback)
{
    auto did_initialize_com = SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE));
    ScopeGuard uninitialize_com = [&] {
        if (did_initialize_com)
            CoUninitialize();
    };
    return callback();
}

static ErrorOr<Vector<wchar_t>> system_directory()
{
    Vector<wchar_t> path;
    TRY(path.try_resize(MAX_PATH));
    auto length = GetSystemDirectoryW(path.data(), static_cast<UINT>(path.size()));
    if (length == 0)
        return Error::from_windows_error();
    if (length >= path.size())
        return Error::from_string_literal("The path of the system directory is too long");
    return path;
}

static constexpr ASSOCF association_flags = ASSOCF_INIT_IGNOREUNKNOWN;

struct Association {
    // Everything that Windows can start an application by. A packaged application has no command, for example.
    static constexpr Array invocation_strings { ASSOCSTR_COMMAND, ASSOCSTR_DELEGATEEXECUTE, ASSOCSTR_DROPTARGET, ASSOCSTR_DDECOMMAND, ASSOCSTR_DDEIFEXEC, ASSOCSTR_DDEAPPLICATION, ASSOCSTR_DDETOPIC };
    using Invocation = Array<Optional<ByteString>, invocation_strings.size()>;

    static Invocation invocation_of(ASSOCF flags, StringView association)
    {
        Invocation invocation;
        for (size_t i = 0; i < invocation.size(); ++i)
            invocation[i] = query_association(flags, invocation_strings[i], association);
        return invocation;
    }

    ByteString prog_id;
    Optional<ByteString> application_name;
    Optional<ByteString> executable;
    Invocation invocation;

    bool operator==(Association const&) const = default;
};

// Any class can be named by a scheme, such as the one of text files, but only those marked like this one take URLs.
static bool is_registered_as_url_scheme(StringView scheme)
{
    auto wide_scheme = to_wide_string(scheme);
    if (wide_scheme.is_error())
        return false;
    return RegGetValueW(HKEY_CLASSES_ROOT, wide_scheme.value().data(), L"URL Protocol", RRF_RT_ANY, nullptr, nullptr, nullptr) == ERROR_SUCCESS;
}

static Optional<Association> association_of(StringView scheme)
{
    if (!is_registered_as_url_scheme(scheme))
        return {};

    static constexpr ASSOCF flags = association_flags | ASSOCF_IS_PROTOCOL;
    auto invocation = Association::invocation_of(flags, scheme);
    auto prog_id = query_association(flags, ASSOCSTR_PROGID, scheme);
    if (!prog_id.has_value() || prog_id->is_empty()) {
        // An application can register for a scheme without a ProgID. The class is then the scheme itself, but only if
        // that class starts the same application as the one Windows describes for the scheme.
        if (!any_of(invocation, [](auto const& string) { return string.has_value(); }) || invocation != Association::invocation_of(association_flags, scheme))
            return {};
        prog_id = ByteString { scheme };
    }

    return Association {
        .prog_id = prog_id.release_value(),
        .application_name = query_association(flags, ASSOCSTR_FRIENDLYAPPNAME, scheme),
        .executable = query_association(flags, ASSOCSTR_EXECUTABLE, scheme),
        .invocation = move(invocation),
    };
}

decltype(&ShellExecuteExW) trial_shell_execute = nullptr;

static ErrorOr<void> open_url_with_class(StringView prog_id, StringView url)
{
    auto wide_prog_id = TRY(to_wide_string(prog_id));
    auto wide_url = TRY(to_wide_string(url));
    // A new process gets its working directory from here, rather than keep the browser's own directory in use.
    auto directory = TRY(system_directory());

    SHELLEXECUTEINFOW execute_info {};
    execute_info.cbSize = sizeof(execute_info);
    execute_info.fMask = SEE_MASK_CLASSNAME | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    execute_info.lpVerb = L"open";
    execute_info.lpFile = wide_url.data();
    execute_info.lpDirectory = directory.data();
    execute_info.nShow = SW_SHOWNORMAL;
    execute_info.lpClass = wide_prog_id.data();
    if (!(trial_shell_execute ? trial_shell_execute(&execute_info) : ShellExecuteExW(&execute_info)))
        return Error::from_windows_error();
    return {};
}

struct PendingLaunch : public AtomicRefCounted<PendingLaunch> {
    explicit PendingLaunch(WebView::ExternalURLHandler::LaunchCallback callback)
        : on_end(move(callback))
    {
    }

    WebView::ExternalURLHandler::LaunchCallback on_end;
};

class WindowsExternalURLHandler final : public WebView::ExternalURLHandler {
public:
    WindowsExternalURLHandler(String application_name, bool is_ladybird, ByteString scheme, Association association)
        : WebView::ExternalURLHandler(move(application_name), is_ladybird)
        , m_scheme(move(scheme))
        , m_association(move(association))
    {
    }

    virtual void launch(URL::URL const& url, LaunchCallback callback) const override
    {
        auto escaped_url = WebView::escape_url_for_external_command(url);
        if (!escaped_url.has_value()) {
            callback(false);
            return;
        }

        auto pending_launch = adopt_ref(*new PendingLaunch(move(callback)));
        // Starting an application can take as long as that application likes, so it doesn't hold up the thread pool.
        auto thread = Threading::Thread::construct("URL launcher"sv, [scheme = m_scheme, association = m_association, url = escaped_url.release_value(), pending_launch, loop = Core::EventLoop::current_weak()]() mutable -> intptr_t {
            auto result = with_com([&]() -> ErrorOr<void> {
                // The user agreed to the application that was registered when the scheme was looked up, and to no other.
                if (association_of(scheme) != association)
                    return Error::from_string_literal("Another application is registered by now");
                return open_url_with_class(association.prog_id, url);
            });
            if (result.is_error())
                warnln("Unable to launch external URL with {}: {}", association.prog_id, result.error());
            loop->deferred_invoke([pending_launch = move(pending_launch), success = !result.is_error()] { pending_launch->on_end(success); });
            return 0;
        });
        if (auto result = thread->try_start(); result.is_error()) {
            warnln("Unable to start a thread for an external URL: {}", result.error());
            pending_launch->on_end(false);
            return;
        }
        thread->detach();
    }

private:
    ByteString m_scheme;
    Association m_association;
};

static RefPtr<WebView::ExternalURLHandler> find_handler(ByteString scheme)
{
    auto association = association_of(scheme);
    if (!association.has_value())
        return nullptr;

    auto is_ladybird = association->prog_id.equals_ignoring_ascii_case(ladybird_prog_id);
    if (!is_ladybird && association->executable.has_value()) {
        auto own_executable = Core::System::current_executable_path();
        is_ladybird = !own_executable.is_error() && are_same_file(*association->executable, own_executable.value());
    }

    auto application_name = association->application_name.has_value() && !association->application_name->is_empty()
        ? String::from_utf8_with_replacement_character(*association->application_name)
        : "another application"_string;
    return adopt_ref(*new WindowsExternalURLHandler(move(application_name), is_ladybird, move(scheme), association.release_value()));
}

void resolve_external_url_handler(URL::URL const& url, WebView::ExternalURLHandlerCallback callback)
{
    Threading::ThreadPool::the().submit([scheme = url.scheme().to_byte_string(), callback = move(callback), loop = Core::EventLoop::current_weak()]() mutable {
        auto handler = with_com([&] { return find_handler(move(scheme)); });
        loop->deferred_invoke([callback = move(callback), handler = move(handler)]() mutable {
            callback(move(handler));
        });
    });
}

}
