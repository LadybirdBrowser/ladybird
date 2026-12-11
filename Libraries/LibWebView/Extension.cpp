/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibCore/MimeData.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/Parser.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <RustFFI.h>

namespace WebView {

static StringView string_view_of(FFI::FfiBytes bytes)
{
    return { reinterpret_cast<char const*>(bytes.data), bytes.length };
}

static String string_of(FFI::FfiBytes bytes)
{
    return MUST(String::from_utf8(string_view_of(bytes)));
}

static FFI::FfiBytes bytes_of(StringView string)
{
    return { reinterpret_cast<u8 const*>(string.characters_without_null_termination()), string.length() };
}

NonnullRefPtr<Extension> Extension::create(Badge<ExtensionRegistry>, FFI::FfiExtension* ffi_extension)
{
    return adopt_ref(*new Extension(ffi_extension));
}

Extension::Extension(FFI::FfiExtension* extension)
    : m_extension(extension)
{
    auto info = FFI::web_extensions_extension_info(m_extension);
    m_id = string_of(info.id);
    m_uuid = string_of(info.uuid);
    // NB: The UUID is lowercase hexadecimal digits and dashes, and the scheme is one of liburl_rust's, so the base URL
    //     parses as it is.
    m_base_url = URL::Parser::basic_parse(string_view_of(info.base_url)).release_value();
    m_name = string_of(info.name);
    m_version = string_of(info.version);
    m_root_path = ByteString { string_view_of(info.root) };
    m_content_security_policy = string_of(info.content_security_policy);
    if (info.has_background)
        m_background_page_url_path = string_of(info.background_page_url_path);
    m_background_is_persistent = info.background_is_persistent;
    m_has_browser_action = info.has_browser_action;
    // NB: The path is one that the manifest parser made, so it parses as it is.
    if (m_background_page_url_path.has_value())
        m_background_page_url = URL::Parser::basic_parse(ByteString::formatted("{}://{}{}", m_base_url.scheme(), m_uuid, *m_background_page_url_path));

    FFI::web_extensions_extension_api_bootstrap(m_extension, bytes_of(BROWSER_NAME ""sv), bytes_of(BROWSER_VERSION ""sv), &m_api_bootstrap_json, [](void* context, FFI::FfiBytes json) {
        *static_cast<String*>(context) = string_of(json);
    });

    FFI::web_extensions_extension_for_each_warning(m_extension, &m_id, [](void* context, FFI::FfiBytes warning) {
        warnln("Extension {}: {}", *static_cast<String const*>(context), string_view_of(warning));
    });
}

Extension::~Extension()
{
    if (m_extension)
        FFI::web_extensions_extension_destroy(m_extension);
}

// Owns a reader of a file of an extension, which the FFI gave. Any thread may read the file, since the reader touches
// nothing but the file and the bytes it returns.
class FileReader {
    AK_MAKE_NONCOPYABLE(FileReader);

public:
    explicit FileReader(FFI::FfiFileReader* reader)
        : m_reader(reader)
    {
    }

    FileReader(FileReader&& other)
        : m_reader(exchange(other.m_reader, nullptr))
    {
    }

    FileReader& operator=(FileReader&& other)
    {
        if (this != &other) {
            destroy();
            m_reader = exchange(other.m_reader, nullptr);
        }
        return *this;
    }

    ~FileReader() { destroy(); }

    Optional<ByteBuffer> read(size_t maximum_size) const
    {
        Optional<ByteBuffer> contents;
        FFI::web_extensions_file_reader_read(m_reader, maximum_size, &contents, [](void* context, FFI::FfiBytes bytes) {
            auto data = ByteBuffer::copy(bytes.data, bytes.length);
            if (!data.is_error())
                *static_cast<Optional<ByteBuffer>*>(context) = data.release_value();
        });
        return contents;
    }

private:
    void destroy()
    {
        if (m_reader)
            FFI::web_extensions_file_reader_destroy(exchange(m_reader, nullptr));
    }

    FFI::FfiFileReader* m_reader { nullptr };
};

// A resource that the FFI found: a file to read, or contents that the browser makes. The headers lack Content-Length
// until the contents are read.
struct LocatedResource {
    Optional<FileReader> file_reader;
    ByteBuffer contents;
    Vector<HTTP::Header> response_headers;
};

static Optional<LocatedResource> locate_resource(FFI::FfiExtension const* ffi_extension, String const& content_security_policy, StringView url_path, ExtensionResourceAccess access)
{
    if (!ffi_extension)
        return {};

    struct Context {
        String const& content_security_policy;
        Optional<LocatedResource> resource;
    } context { content_security_policy, {} };
    auto ffi_access = access == ExtensionResourceAccess::All ? FFI::ResourceAccess::All : FFI::ResourceAccess::WebAccessibleOnly;
    FFI::web_extensions_extension_locate_resource(ffi_extension, bytes_of(url_path), ffi_access, &context, [](void* context_pointer, FFI::FfiFileReader* file_reader, FFI::FfiBytes contents, FFI::FfiBytes relative_path) {
        auto& context = *static_cast<Context*>(context_pointer);
        LocatedResource resource;
        if (file_reader) {
            resource.file_reader = FileReader { file_reader };
        } else {
            auto data = ByteBuffer::copy(contents.data, contents.length);
            if (data.is_error())
                return;
            resource.contents = data.release_value();
        }
        auto mime_type = Core::guess_mime_type_based_on_filename(string_view_of(relative_path));
        resource.response_headers.append({ "Content-Type"sv, mime_type });
        // The extension's pages, and the workers they start, run under its Content Security Policy.
        resource.response_headers.append({ "Content-Security-Policy"sv, context.content_security_policy.to_byte_string() });
        context.resource = move(resource);
    });
    return move(context.resource);
}

static ExtensionResource resource_with_contents(Vector<HTTP::Header> response_headers, ByteBuffer contents)
{
    response_headers.insert(1, { "Content-Length"sv, ByteString::number(contents.size()) });
    return ExtensionResource { move(contents), move(response_headers) };
}

void Extension::read_resource_in_background(StringView url_path, ExtensionResourceAccess access, Function<void(Optional<ExtensionResource>)> on_complete) const
{
    auto located = locate_resource(m_extension, m_content_security_policy, url_path, access);
    if (!located.has_value() || !located->file_reader.has_value()) {
        Optional<ExtensionResource> resource;
        if (located.has_value())
            resource = resource_with_contents(move(located->response_headers), move(located->contents));
        Core::deferred_invoke([resource = move(resource), on_complete = move(on_complete)] mutable {
            on_complete(move(resource));
        });
        return;
    }

    // NB: The Hub reads the file off its main thread, and answers on the loop that asked.
    Threading::ThreadPool::the().submit([file_reader = located->file_reader.release_value(), response_headers = move(located->response_headers), event_loop = Core::EventLoop::current_weak(), on_complete = move(on_complete)] mutable {
        auto contents = file_reader.read(maximum_resource_size);
        event_loop->deferred_invoke([contents = move(contents), response_headers = move(response_headers), on_complete = move(on_complete)] mutable {
            if (!contents.has_value()) {
                on_complete({});
                return;
            }
            on_complete(resource_with_contents(move(response_headers), contents.release_value()));
        });
    });
}

ErrorOr<URL::URL, String> Extension::popup_url() const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    struct Context {
        Optional<String> path;
        Optional<String> error;
    } context;
    auto on_path = [](void* context, FFI::FfiBytes path) { static_cast<Context*>(context)->path = string_of(path); };
    auto on_error = [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); };
    if (!FFI::web_extensions_extension_popup_url_path(m_extension, &context, on_path, on_error))
        return context.error.value_or("The extension has no popup"_string);
    // NB: The path starts with "/" and names a file of the extension, which this checks again on the URL it makes.
    auto url = URL::Parser::basic_parse(*context.path, m_base_url);
    if (!url.has_value() || !url->origin().is_same_origin(m_base_url.origin()))
        return "The path of the extension's popup is not a path inside the extension"_string;
    return url.release_value();
}

void Extension::set_background_page(OwnPtr<ExtensionBackgroundPage> background_page)
{
    m_background_page = move(background_page);
}

Optional<String> Extension::check_api_request(StringView namespace_name, StringView function_name, size_t arguments_length)
{
    Optional<String> error;
    auto on_error = [](void* context, FFI::FfiBytes message) { *static_cast<Optional<String>*>(context) = string_of(message); };
    FFI::web_extensions_check_api_request(bytes_of(namespace_name), bytes_of(function_name), arguments_length, &error, on_error);
    return error;
}

ExtensionAPIAnswer Extension::handle_api_request(StringView namespace_name, StringView function_name, StringView arguments_json) const
{
    // NB: A page of the extension can still send requests after the extension is unloaded.
    if (!m_extension)
        return { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    FFI::web_extensions_extension_handle_api_request(m_extension, bytes_of(namespace_name), bytes_of(function_name), bytes_of(arguments_json), &answer, [](void* context, FFI::FfiAnswerKind kind, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        switch (kind) {
        case FFI::FfiAnswerKind::Result:
            answer.kind = ExtensionAPIAnswer::Kind::Result;
            break;
        case FFI::FfiAnswerKind::Error:
            answer.kind = ExtensionAPIAnswer::Kind::Error;
            break;
        case FFI::FfiAnswerKind::SendMessage:
            answer.kind = ExtensionAPIAnswer::Kind::SendMessage;
            break;
        case FFI::FfiAnswerKind::StorageChanged:
            answer.kind = ExtensionAPIAnswer::Kind::StorageChanged;
            break;
        }
        answer.value = string_of(string);
    });
    return answer;
}

Optional<String> Extension::message_response_error(StringView json)
{
    Optional<String> error;
    FFI::web_extensions_message_response_error(bytes_of(json), &error, [](void* context, FFI::FfiBytes message) { *static_cast<Optional<String>*>(context) = string_of(message); });
    return error;
}

void Extension::did_unload(Badge<ExtensionRegistry>)
{
    m_background_page = nullptr;
    if (m_extension)
        FFI::web_extensions_extension_destroy(exchange(m_extension, nullptr));
}

}
