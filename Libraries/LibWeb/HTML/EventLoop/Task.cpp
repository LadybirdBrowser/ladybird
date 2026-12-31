/*
 * Copyright (c) 2021-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Diagnostics.h>
#include <AK/IDAllocator.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(Task);

static IDAllocator& unique_task_source_allocator()
{
    // NB: Free what this thread kept when it exits.
#ifdef AK_COMPILER_CLANG
    AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local IDAllocator allocator { static_cast<int>(Task::Source::UniqueTaskSourceStart) })
#else
    static thread_local IDAllocator allocator { static_cast<int>(Task::Source::UniqueTaskSourceStart) };
#endif
    return allocator;
}

TaskID Task::allocate_id()
{
    static thread_local u64 next_task_id = 1;
    return next_task_id++;
}

GC::Ref<Task> Task::create(Source source, GC::Ptr<DOM::Document const> document, GC::Ref<GC::Function<void()>> steps, Priority priority, GC::Ptr<GC::Function<void()>> discard_steps)
{
    return GC::Heap::the().allocate<Task>(source, document, move(steps), priority, discard_steps);
}

GC::Ref<Task> Task::create_following_element(Source source, DOM::Element& element, GC::Ref<GC::Function<void()>> steps, Retention retention)
{
    auto task = GC::Heap::the().allocate<Task>(source, nullptr, move(steps), Priority::Normal, nullptr);
    task->m_element = element;
    task->m_follows_an_element = true;
    task->m_retention = retention;
    return task;
}

Task::Task(Source source, GC::Ptr<DOM::Document const> document, GC::Ref<GC::Function<void()>> steps, Priority priority, GC::Ptr<GC::Function<void()>> discard_steps)
    : m_id(allocate_id())
    , m_source(source)
    , m_priority(priority)
    , m_steps(steps)
    , m_discard_steps(discard_steps)
    , m_document(document)
{
}

Task::~Task() = default;

void Task::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_steps);
    visitor.visit(m_discard_steps);
    visitor.visit(m_document);
    if (m_follows_an_element && (!is_kept_while_unrunnable() || is_runnable_with_document(document())))
        visitor.visit(m_element.ptr());
}

void Task::execute()
{
    auto scope_guard = SVG::ScopedSVGImageDocument::create_if_needed(document(), SVG::ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage);

    m_steps->function()();
}

void Task::discard()
{
    if (auto discard_steps = m_discard_steps) {
        m_discard_steps = nullptr;
        discard_steps->function()();
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-task-runnable
bool Task::is_runnable_with_document(DOM::Document const* document)
{
    // A task is runnable if its document is either null or fully active.
    // AD-HOC: Decoded SVG documents are not generally active but are made active while executing their tasks.
    return !document || document->is_fully_active() || (document->is_decoded_svg() && !document->has_been_destroyed());
}

bool Task::is_permanently_unrunnable() const
{
    auto const* document = this->document();
    return document && document->has_been_destroyed() && !is_kept_while_unrunnable();
}

DOM::Document const* Task::document() const
{
    if (!m_follows_an_element)
        return m_document.ptr();
    if (!m_element)
        return nullptr;
    auto& node_document = m_element->document();
    // Decoded SVG images share a window, which execute() points at the image whose task runs.
    if (m_retention == Retention::KeptUntilNodeDocumentIsFullyActive || node_document.is_decoded_svg())
        return &node_document;
    auto* window = as_if<Window>(*node_document.relevant_global_event_target());
    return window ? &window->associated_document() : nullptr;
}

UniqueTaskSource::UniqueTaskSource()
    : source(static_cast<Task::Source>(unique_task_source_allocator().allocate()))
{
}

UniqueTaskSource::~UniqueTaskSource()
{
    unique_task_source_allocator().deallocate(static_cast<int>(source));
}

NonnullRefPtr<ParallelQueue> ParallelQueue::create()
{
    return adopt_ref(*new (nothrow) ParallelQueue);
}

TaskID ParallelQueue::enqueue(GC::Ref<GC::Function<void()>> algorithm)
{
    auto& event_loop = HTML::current_event_loop();
    auto task = HTML::Task::create(m_task_source.source, nullptr, algorithm);
    event_loop.task_queue().add(task);
    return task->id();
}

}

namespace Web::DOM::RustFFI {

static_assert(to_underlying(TaskSource::DOMManipulation) == to_underlying(HTML::Task::Source::DOMManipulation));
static_assert(to_underlying(TaskSource::UserInteraction) == to_underlying(HTML::Task::Source::UserInteraction));
static_assert(to_underlying(TaskSource::Networking) == to_underlying(HTML::Task::Source::Networking));
static_assert(to_underlying(TaskSource::NavigationAndTraversal) == to_underlying(HTML::Task::Source::NavigationAndTraversal));
static_assert(to_underlying(TaskSource::Embed) == to_underlying(HTML::Task::Source::Embed));

static_assert(to_underlying(TaskRetention::DroppedWithDocument) == to_underlying(HTML::Task::Retention::DroppedWithDocument));
static_assert(to_underlying(TaskRetention::KeptUntilRunnable) == to_underlying(HTML::Task::Retention::KeptUntilRunnable));
static_assert(to_underlying(TaskRetention::KeptUntilNodeDocumentIsFullyActive) == to_underlying(HTML::Task::Retention::KeptUntilNodeDocumentIsFullyActive));

namespace {

class OwnedNodeTaskSteps {
    AK_MAKE_NONCOPYABLE(OwnedNodeTaskSteps);

public:
    GC_HOLDS_NO_CELL_EDGES;

    explicit OwnedNodeTaskSteps(void* steps)
        : m_steps(steps)
    {
    }

    OwnedNodeTaskSteps(OwnedNodeTaskSteps&& other)
        : m_steps(exchange(other.m_steps, nullptr))
    {
    }

    ~OwnedNodeTaskSteps()
    {
        if (m_steps)
            rust_html_drop_node_task_steps(m_steps);
    }

    void run(Node& node, Node* other = nullptr) { rust_html_run_node_task_steps(&node, other, exchange(m_steps, nullptr)); }

private:
    void* m_steps { nullptr };
};

}

u64 web_html_queue_a_global_task(Node* node, Node* other, TaskSource task_source, void* steps, void* discard_steps)
{
    auto create_steps = [&](void* steps) {
        return GC::create_function(GC::Heap::the(), GC::captures(*node, GC::Ptr { other }, OwnedNodeTaskSteps { steps }), [](Node& node, GC::Ptr<Node>& other, OwnedNodeTaskSteps& steps) {
            steps.run(node, other.ptr());
        });
    };
    auto task_id = HTML::queue_global_task(static_cast<HTML::Task::Source>(task_source), HTML::relevant_settings_object(*node), create_steps(steps), HTML::Task::Priority::Normal, discard_steps ? create_steps(discard_steps).ptr() : nullptr);
    return task_id.value();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-task
void web_html_queue_a_task_without_a_document(Node* node, TaskSource task_source, void* steps)
{
    HTML::queue_a_task(static_cast<HTML::Task::Source>(task_source), nullptr, nullptr, GC::create_function(GC::Heap::the(), GC::captures(*node, OwnedNodeTaskSteps { steps }), [](Node& node, OwnedNodeTaskSteps& steps) {
        steps.run(node);
    }));
}

void web_html_defer_steps_of_document(Node* document, void* steps)
{
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(*document, OwnedNodeTaskSteps { steps }), [](Node& document, OwnedNodeTaskSteps& steps) {
        auto scope_guard = SVG::ScopedSVGImageDocument::create_if_needed(document.document(), SVG::ScopedSVGImageDocument::FrameRequests::Suppress);
        steps.run(document);
    }));
}

int web_html_allocate_unique_task_source()
{
    return HTML::unique_task_source_allocator().allocate();
}

void web_html_deallocate_unique_task_source(int task_source)
{
    HTML::unique_task_source_allocator().deallocate(task_source);
}

// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
void web_html_queue_a_media_element_task(Node* element, TaskRetention retention, void* steps)
{
    HTML::queue_a_media_element_task(as<HTML::HTMLMediaElement>(*element), GC::create_function(GC::Heap::the(), GC::captures(OwnedNodeTaskSteps { steps }), [](OwnedNodeTaskSteps& steps, HTML::HTMLMediaElement& element) {
        steps.run(element);
    }),
        static_cast<HTML::Task::Retention>(retention));
}

}
