/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/EntriesAPI/FileSystemFileEntry.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::EntriesAPI {

GC_DEFINE_ALLOCATOR(FileSystemFileEntry);

GC::Ref<FileSystemFileEntry> FileSystemFileEntry::create(GC::Ref<FileAPI::File> file)
{
    return GC::Heap::the().allocate<FileSystemFileEntry>(file);
}

FileSystemFileEntry::FileSystemFileEntry(GC::Ref<FileAPI::File> file)
    : FileSystemEntry(EntryType::File, file->name().to_utf8().to_byte_string())
    , m_file(file)
{
}

void FileSystemFileEntry::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_file);
}

// https://wicg.github.io/entries-api/#dom-filesystemfileentry-file
void FileSystemFileEntry::file(GC::Ref<WebIDL::CallbackType> success_callback, GC::Ptr<WebIDL::CallbackType>)
{
    // 1. In parallel, run these steps:
    //    1. Let item be the result of evaluating a path with this's root and full path.
    //    2. If item is failure, queue a task to invoke errorCallback (if given) with « a newly created "NotFoundError"
    //       DOMException » and "report", and abort these steps.
    //    3. If item is a directory, queue a task to invoke errorCallback (if given) with « a newly created
    //       "TypeMismatchError" DOMException » and "report", and abort these steps.
    // NB: The entry holds the contents of the dropped file it represents, so item is always that file.

    //    4. Queue a task to invoke successCallback with « a new File object representing item » and "report".
    auto& settings = success_callback->callback_context;
    HTML::queue_global_task(HTML::Task::Source::FileReading, settings->global_object(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }, success_callback), [](auto& self, auto& success_callback) {
        auto& realm = success_callback->callback_context->realm();
        auto file = FileAPI::File::create(self->m_file->raw_bytes(), self->m_file->name(), self->m_file->type(), self->m_file->last_modified());
        (void)WebIDL::invoke_callback(*success_callback, {}, WebIDL::ExceptionBehavior::Report, { { JS::Value { Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, file) } } });
    }));
}

}
