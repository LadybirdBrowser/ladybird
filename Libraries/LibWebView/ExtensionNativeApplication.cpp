/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <AK/Queue.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Notifier.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibThreading/Thread.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionNativeApplication.h>
#include <LibWebView/ProcessManager.h>
#include <fcntl.h>

#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
#    include <unistd.h>
#endif

namespace WebView {

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging#closing_the_native_app
static constexpr auto exit_grace_period = AK::Duration::from_seconds(3);

static constexpr size_t max_queued_input_size = 128 * MiB;

static bool is_transient(Error const& error)
{
    return error.is_errno() && (error.code() == EINTR || error.code() == EAGAIN);
}

// The end of the pipe that the application reads its messages from. A thread of its own writes to it, so that an
// application that does not read keeps only that thread waiting.
class ExtensionNativeApplication::Input final : public AtomicRefCounted<Input> {
public:
    static ErrorOr<NonnullRefPtr<Input>> create(NonnullOwnPtr<Core::File> file)
    {
        auto input = adopt_ref(*new Input(move(file)));
        auto thread = Threading::Thread::construct("Native messaging"sv, [input, event_loop = Core::EventLoop::current_weak()] {
            input->write_messages(*event_loop);
            return 0;
        });
        TRY(thread->try_start());
        thread->detach();
        return input;
    }

    // Called on the event loop that made the input, once a message could not be written.
    Function<void()> on_failure;

    // Returns whether the queue has room for the message. An input that is closed drops it, as the application reads
    // no more, and what the application wrote before is still to be read.
    bool enqueue(ByteBuffer message)
    {
        MutexLocker locker(m_mutex);
        if (m_is_closed)
            return true;
        if (m_queued_size + message.size() > max_queued_input_size)
            return false;
        m_queued_size += message.size();
        m_messages.enqueue(move(message));
        m_condition.signal();
        return true;
    }

    // The application reaches the end of its input once it has read the messages that are queued.
    void close()
    {
        MutexLocker locker(m_mutex);
        m_is_closed = true;
        m_condition.signal();
    }

private:
    explicit Input(NonnullOwnPtr<Core::File> file)
        : m_file(move(file))
    {
    }

    void write_messages(Core::WeakEventLoopReference& event_loop)
    {
        // A write to an application that is gone fails, where SIGPIPE would end the browser. macOS sends the signal to
        // the process and not to the thread that writes, so there the pipe is told to send none.
#if defined(AK_OS_MACOS)
        (void)fcntl(m_file->fd(), F_SETNOSIGPIPE, 1);
#elif !defined(AK_OS_WINDOWS)
        sigset_t signals;
        sigemptyset(&signals);
        sigaddset(&signals, SIGPIPE);
        pthread_sigmask(SIG_BLOCK, &signals, nullptr);
#endif

        while (true) {
            ByteBuffer message;
            {
                MutexLocker locker(m_mutex);
                m_condition.wait_while([&] { return m_messages.is_empty() && !m_is_closed; });
                if (m_messages.is_empty())
                    break;
                message = m_messages.dequeue();
            }
            // FIXME: Nothing ends a write that waits for a process that keeps the input open and does not read it.
            auto result = m_file->write_until_depleted(message);
            MutexLocker locker(m_mutex);
            m_queued_size -= message.size();
            if (result.is_error()) {
                m_is_closed = true;
                event_loop.deferred_invoke([input = NonnullRefPtr { *this }] {
                    if (input->on_failure)
                        input->on_failure();
                });
                break;
            }
        }
        m_file = nullptr;
    }

    Mutex m_mutex;
    ConditionVariable m_condition { m_mutex };
    Queue<ByteBuffer> m_messages;
    size_t m_queued_size { 0 };
    bool m_is_closed { false };
    OwnPtr<Core::File> m_file;
};

// The process of an application. The browser keeps track of it until it exits, which is when its PID no longer names
// it, and which the end of its output does not tell of.
class ExtensionNativeApplication::Child final : public RefCounted<Child> {
public:
    static ErrorOr<NonnullRefPtr<Child>> create(Core::Process process, String extension_id, NonnullRefPtr<Input> input)
    {
        auto child = adopt_ref(*new Child(move(process), move(extension_id), move(input)));
        auto watch = Application::process_manager().watch_for_exit(child->m_process, [child] { child->did_exit(); });

        // A process that cannot be watched would count as running until the browser exits, so it is ended.
        if (watch.is_error()) {
            child->m_input->close();
            (void)child->m_process.terminate(Core::Process::TerminationMode::Forceful);
            return watch.release_error();
        }
        child->m_input->on_failure = [&child = *child] { child.end(); };
        running().append(child);
        return child;
    }

    ~Child() { m_input->on_failure = nullptr; }

    static Vector<NonnullRefPtr<Child>>& running()
    {
        static NeverDestroyed<Vector<NonnullRefPtr<Child>>> running;
        return *running;
    }

    Core::Process const& process() const { return m_process; }
    String const& extension_id() const { return m_extension_id; }
    Input& input() { return m_input; }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging#closing_the_native_app
    // The application has a while to exit once its input ends. One that still runs by then is ended.
    void end()
    {
        m_input->close();
        if (m_has_exited || m_exit_timer)
            return;
        m_exit_timer = Core::Timer::create_single_shot(exit_grace_period, [this] {
            (void)m_process.terminate(Core::Process::TerminationMode::Forceful);
        });
        m_exit_timer->start();
    }

private:
    Child(Core::Process process, String extension_id, NonnullRefPtr<Input> input)
        : m_process(move(process))
        , m_extension_id(move(extension_id))
        , m_input(move(input))
    {
    }

    // The input stays open, as a process that the application started may go on with it.
    void did_exit()
    {
        m_has_exited = true;
        if (m_exit_timer)
            m_exit_timer->stop();
        running().remove_first_matching([&](auto const& child) { return child.ptr() == this; });
    }

    Core::Process m_process;
    String m_extension_id;
    NonnullRefPtr<Input> m_input;
    RefPtr<Core::Timer> m_exit_timer;
    bool m_has_exited { false };
};

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging#app_side
ErrorOr<NonnullOwnPtr<ExtensionNativeApplication>> ExtensionNativeApplication::launch(ByteString const& executable_path, ByteString const& manifest_path, String const& extension_id)
{
    auto input_pipe = TRY(Core::System::pipe2(O_CLOEXEC, Core::System::PipeReadEnd::ReadExternally));
    auto output_pipe = TRY(Core::System::pipe2(O_CLOEXEC));
    auto output = TRY(Core::File::adopt_handle(move(output_pipe[0]), Core::File::OpenMode::Read));
    auto input = TRY(Input::create(TRY(Core::File::adopt_handle(move(input_pipe[1]), Core::File::OpenMode::Write))));

    Array arguments { manifest_path, extension_id.to_byte_string() };
    Core::ProcessSpawnOptions options {
        .executable = executable_path,
        .arguments = arguments,
        .standard_input = Core::StandardStream::handle(input_pipe[0]),
        .standard_output = Core::StandardStream::handle(output_pipe[1]),
    };
    auto process = Core::Process::spawn(options);
    if (process.is_error()) {
        input->close();
        return process.release_error();
    }
    auto child = TRY(Child::create(process.release_value(), extension_id, move(input)));
    return adopt_own(*new ExtensionNativeApplication(move(child), move(output)));
}

ExtensionNativeApplication::ExtensionNativeApplication(NonnullRefPtr<Child> child, NonnullOwnPtr<Core::File> output)
    : m_child(move(child))
    , m_output(move(output))
{
    m_notifier = Core::Notifier::construct(Core::Notifier::Kind::Pipe, m_output->handle(), Core::Notifier::Type::Read);
    m_notifier->on_activation = [this] { read_available_output(); };
}

ExtensionNativeApplication::~ExtensionNativeApplication()
{
    if (m_notifier)
        m_notifier->close();
    m_child->end();
}

size_t ExtensionNativeApplication::running_count(StringView extension_id)
{
    size_t count = 0;
    for (auto const& child : Child::running()) {
        if (child->extension_id() == extension_id)
            ++count;
    }
    return count;
}

// The browser exits, and first gives each application the while that it has to exit. No event loop runs by then, so
// nothing else reaps a process that is still in the list.
// FIXME: On Windows, the applications are ended at once.
void ExtensionNativeApplication::end_all_for_exit()
{
    auto children = move(Child::running());
    for (auto const& child : children)
        child->input().close();
#if !defined(AK_OS_WINDOWS)
    auto deadline = MonotonicTime::now() + exit_grace_period;
    while (true) {
        children.remove_all_matching([](auto const& child) {
            auto result = Core::System::waitpid(child->process().pid(), WNOHANG);
            return result.is_error() || result.value().pid != 0;
        });
        if (children.is_empty() || MonotonicTime::now() >= deadline)
            break;
        usleep(10'000);
    }
#endif
    for (auto const& child : children)
        (void)child->process().terminate(Core::Process::TerminationMode::Forceful);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging#app_side
// Each message is JSON in UTF-8, after its length in bytes as a 32-bit integer in the byte order of the machine.
bool ExtensionNativeApplication::post_message(StringView message_json)
{
    if (message_json.length() > NumericLimits<u32>::max())
        return false;
    auto size = static_cast<u32>(message_json.length());
    auto message = ByteBuffer::create_uninitialized(sizeof(size) + size);
    if (message.is_error())
        return false;
    message.value().overwrite(0, &size, sizeof(size));
    message.value().overwrite(sizeof(size), message_json.characters_without_null_termination(), size);
    return m_child->input().enqueue(message.release_value());
}

void ExtensionNativeApplication::read_available_output()
{
    Array<u8, 16 * KiB> buffer;
    auto result = m_output->read_some(buffer);
    if (result.is_error()) {
        if (!is_transient(result.error()))
            close(communication_error);
        return;
    }
    // The application has exited, which is no error.
    if (result.value().is_empty()) {
        close({});
        return;
    }
    if (m_unread_output.try_append(result.value()).is_error()) {
        close(communication_error);
        return;
    }
    while (take_message()) { }
}

// Takes the first message out of what was read, if all of it was. Returns whether there may be another.
bool ExtensionNativeApplication::take_message()
{
    u32 size = 0;
    if (m_unread_output.size() < sizeof(size))
        return false;
    __builtin_memcpy(&size, m_unread_output.data(), sizeof(size));
    if (size > max_received_message_size) {
        close(communication_error);
        return false;
    }
    if (m_unread_output.size() - sizeof(size) < size)
        return false;

    auto message = String::from_utf8(StringView { m_unread_output.bytes().slice(sizeof(size), size) });
    if (message.is_error() || Extension::message_response_error(message.value()).has_value()) {
        close(communication_error);
        return false;
    }
    m_unread_output = MUST(m_unread_output.slice(sizeof(size) + size, m_unread_output.size() - sizeof(size) - size));
    if (on_message)
        on_message(message.release_value());
    return true;
}

void ExtensionNativeApplication::close(Optional<StringView> error)
{
    m_notifier->close();
    m_notifier = nullptr;

    // The callback may destroy this application.
    if (auto callback = move(on_close))
        callback(error);
}

}
