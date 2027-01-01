/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/IDAllocator.h>
#include <AK/Math.h>
#include <AK/Mutex.h>
#include <AK/MutexProtected.h>
#include <AK/RWLock.h>
#include <AK/Singleton.h>
#include <AK/TemporaryChange.h>
#include <AK/ThreadID.h>
#include <AK/Time.h>
#include <AK/kmalloc.h>
#include <LibCore/Event.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/Notifier.h>
#include <LibCore/SocketAddress.h>
#include <LibCore/System.h>
#include <LibCore/ThreadEventQueue.h>
#include <UI/Qt/EventLoopImplementationQt.h>
#include <UI/Qt/EventLoopImplementationQtEventTarget.h>

#include <QAbstractEventDispatcher>
#include <QCoreApplication>
#include <QEvent>
#include <QEventLoop>
#include <QSocketNotifier>
#include <QThread>
#include <QTimer>
#if defined(AK_OS_WINDOWS)
#    include <AK/Atomic.h>
#    include <AK/Windows.h>
#    include <LibCore/Process.h>
#    include <QPointer>
#    include <QWinEventNotifier>
#endif

template<>
constexpr bool AllocatedWithSystemAllocator<QEventLoop> = true;

template<>
constexpr bool AllocatedWithSystemAllocator<QSocketNotifier> = true;

template<>
constexpr bool AllocatedWithSystemAllocator<QObject> = true;

#if defined(AK_OS_WINDOWS)
namespace Ladybird {

class PipeNotifier;

}

template<>
constexpr bool AllocatedWithSystemAllocator<Ladybird::PipeNotifier> = true;
#endif

namespace Ladybird {

static void qt_notifier_activated(Core::Notifier&);

#if defined(AK_OS_WINDOWS)

// QSocketNotifier watches only a socket on Windows. A pipe is watched by a zero-byte overlapped read of it, which ends
// once there is something to read or the pipe is broken, and signals the event this waits on.
class PipeNotifier final : public QWinEventNotifier {
public:
    explicit PipeNotifier(Core::Notifier& notifier)
        : QWinEventNotifier(CreateEvent(nullptr, FALSE, FALSE, nullptr))
        , m_pipe(reinterpret_cast<::HANDLE>(notifier.native_handle()))
    {
        VERIFY(handle());
        QObject::connect(this, &QWinEventNotifier::activated, this, [self = QPointer<PipeNotifier>(this), weak_notifier = notifier.make_weak_ptr()] {
            if (auto notifier = weak_notifier.strong_ref())
                qt_notifier_activated(static_cast<Core::Notifier&>(*notifier));
            // The reader may have unregistered this, and so deleted it, from within the activation.
            if (self)
                self->read_until_readable();
        });
        read_until_readable();
    }

    ~PipeNotifier()
    {
        setEnabled(false);
        cancel_read();
        CloseHandle(handle());
    }

private:
    void read_until_readable()
    {
        static u8 s_zero_byte_buffer;
        m_read = {};
        m_read.hEvent = handle();
        m_read_is_pending = false;
        if (ReadFile(m_pipe, &s_zero_byte_buffer, 0, nullptr, &m_read))
            return;
        if (GetLastError() == ERROR_IO_PENDING) {
            m_read_is_pending = true;
            return;
        }
        // A read that fails at once, as one does at the end of the pipe, does not set the event, but the reader must
        // still be activated to see it.
        SetEvent(handle());
    }

    void cancel_read()
    {
        if (!m_read_is_pending || HasOverlappedIoCompleted(&m_read))
            return;
        CancelIoEx(m_pipe, &m_read);
        // The read must have stopped writing to m_read before it can be freed.
        while (!HasOverlappedIoCompleted(&m_read))
            WaitForSingleObject(handle(), INFINITE);
    }

    ::HANDLE m_pipe { nullptr };
    OVERLAPPED m_read {};
    bool m_read_is_pending { false };
};

#endif

struct ThreadData;
static thread_local OwnPtr<ThreadData> s_this_thread_data;
static HashMap<AK::ThreadID, ThreadData*> s_thread_data;
static RWLock s_thread_data_lock;
#if defined(AK_OS_WINDOWS)
static MutexProtected<HashMap<pid_t, QWinEventNotifier*>> s_processes;
#endif

struct ThreadData {
    AK_ALLOC_WITH_KMALLOC;

    static ThreadData& the()
    {
        if (!s_this_thread_data) {
            s_this_thread_data = make<ThreadData>();
            RWLockLocker<RWLock::Mode::Write> locker(s_thread_data_lock);
            s_thread_data.set(AK::ThreadID::current(), s_this_thread_data.ptr());
        }
        return *s_this_thread_data;
    }

    static ThreadData* for_thread(AK::ThreadID thread_id)
    {
        RWLockLocker<RWLock::Mode::Read> locker(s_thread_data_lock);
        return s_thread_data.get(thread_id).value_or(nullptr);
    }

    ~ThreadData()
    {
        Core::ThreadEventQueue::destroy_current();
        RWLockLocker<RWLock::Mode::Write> locker(s_thread_data_lock);
        s_thread_data.remove(AK::ThreadID::current());
    }

    Mutex mutex;
    HashMap<Core::Notifier*, NonnullOwnPtr<QObject>> notifiers;
};

class QtEventLoopManagerEvent final : public QEvent {
public:
    AK_ALLOC_WITH_KMALLOC;

    static QEvent::Type process_event_queue_event_type()
    {
        static auto const type = static_cast<QEvent::Type>(QEvent::registerEventType());
        return type;
    }

    QtEventLoopManagerEvent(QEvent::Type type)
        : QEvent(type)
    {
    }
};

class SignalHandlers : public RefCounted<SignalHandlers> {
    AK_MAKE_NONCOPYABLE(SignalHandlers);
    AK_MAKE_NONMOVABLE(SignalHandlers);

public:
    SignalHandlers(int signal_number, void (*handle_signal)(int));
    ~SignalHandlers();

    void dispatch();
    int add(Function<void(int)>&& handler);
    bool remove(int handler_id);

    bool is_empty() const
    {
        if (m_calling_handlers) {
            for (auto const& handler : m_handlers_pending) {
                if (handler.value)
                    return false; // an add is pending
            }
        }
        return m_handlers.is_empty();
    }

    bool have(int handler_id) const
    {
        if (m_calling_handlers) {
            auto it = m_handlers_pending.find(handler_id);
            if (it != m_handlers_pending.end()) {
                if (!it->value)
                    return false; // a deletion is pending
            }
        }
        return m_handlers.contains(handler_id);
    }

    int m_signal_number;
    void (*m_original_handler)(int);
    HashMap<int, Function<void(int)>> m_handlers;
    HashMap<int, Function<void(int)>> m_handlers_pending;
    bool m_calling_handlers { false };
};

SignalHandlers::SignalHandlers(int signal_number, void (*handle_signal)(int))
    : m_signal_number(signal_number)
    , m_original_handler(signal(signal_number, handle_signal))
{
}

SignalHandlers::~SignalHandlers()
{
    (void)::signal(m_signal_number, m_original_handler);
}

struct SignalHandlersInfo {
    AK_ALLOC_WITH_KMALLOC;

    HashMap<int, NonnullRefPtr<SignalHandlers>> signal_handlers;
    int next_signal_id { 0 };
};

static Singleton<SignalHandlersInfo> s_signals;
static SignalHandlersInfo* signals_info()
{
    return s_signals.ptr();
}

void SignalHandlers::dispatch()
{
    TemporaryChange change(m_calling_handlers, true);
    for (auto& handler : m_handlers)
        handler.value(m_signal_number);
    if (!m_handlers_pending.is_empty()) {
        // Apply pending adds/removes
        for (auto& handler : m_handlers_pending) {
            if (handler.value) {
                auto result = m_handlers.set(handler.key, move(handler.value));
                VERIFY(result == AK::HashSetResult::InsertedNewEntry);
            } else {
                m_handlers.remove(handler.key);
            }
        }
        m_handlers_pending.clear();
    }
}

int SignalHandlers::add(Function<void(int)>&& handler)
{
    int id = ++signals_info()->next_signal_id; // TODO: worry about wrapping and duplicates?
    if (m_calling_handlers)
        m_handlers_pending.set(id, move(handler));
    else
        m_handlers.set(id, move(handler));
    return id;
}

bool SignalHandlers::remove(int handler_id)
{
    VERIFY(handler_id != 0);
    if (m_calling_handlers) {
        auto it = m_handlers.find(handler_id);
        if (it != m_handlers.end()) {
            // Mark pending remove
            m_handlers_pending.set(handler_id, {});
            return true;
        }
        it = m_handlers_pending.find(handler_id);
        if (it != m_handlers_pending.end()) {
            if (!it->value)
                return false; // already was marked as deleted
            it->value = nullptr;
            return true;
        }
        return false;
    }
    return m_handlers.remove(handler_id);
}

static void dispatch_signal(int signal_number)
{
    auto& info = *signals_info();
    auto handlers = info.signal_handlers.find(signal_number);
    if (handlers != info.signal_handlers.end()) {
        // Make sure we bump the ref count while dispatching the handlers!
        // This allows a handler to unregister/register while the handlers
        // are being called!
        auto handler = handlers->value;
        handler->dispatch();
    }
}

#if defined(AK_OS_WINDOWS)
static Array<Atomic<u32>, NSIG> s_pending_signal_counts;

static void dispatch_pending_signals()
{
    for (int signal_number = 1; signal_number < NSIG; ++signal_number) {
        auto pending_count = s_pending_signal_counts[signal_number].exchange(0, AK::MemoryOrder::memory_order_acq_rel);
        for (u32 i = 0; i < pending_count; ++i)
            dispatch_signal(signal_number);
    }
    if (auto* event_dispatcher = QAbstractEventDispatcher::instance())
        event_dispatcher->wakeUp();
}
#endif

EventLoopImplementationQt::EventLoopImplementationQt()
    : m_event_loop(make<QEventLoop>())
    , m_event_dispatcher(QAbstractEventDispatcher::instance())
{
    VERIFY(m_event_dispatcher);
}

EventLoopImplementationQt::~EventLoopImplementationQt() = default;

int EventLoopImplementationQt::exec()
{
    if (auto exit_code = exit_code_if_requested(); exit_code.has_value())
        return exit_code.release_value();

    if (is_main_loop())
        return QCoreApplication::exec();

    for (;;) {
        pump(PumpMode::WaitForEvents);
        if (auto exit_code = exit_code_if_requested(); exit_code.has_value())
            return exit_code.release_value();
    }
}

void EventLoopImplementationQt::run_between_pumps(Function<void()>)
{
    // Qt owns the outermost loop.
    VERIFY_NOT_REACHED();
}

size_t EventLoopImplementationQt::pump(PumpMode mode)
{
    auto result = Core::ThreadEventQueue::current().process();
    auto qt_mode = mode == PumpMode::WaitForEvents ? QEventLoop::WaitForMoreEvents : QEventLoop::AllEvents;
    if (is_main_loop())
        QCoreApplication::processEvents(qt_mode);
    else
        m_event_loop->processEvents(qt_mode);
    result += Core::ThreadEventQueue::current().process();
    return result;
}

void EventLoopImplementationQt::quit(int code)
{
    request_exit(code);
    if (!is_main_loop())
        return;

    auto* application = QCoreApplication::instance();
    VERIFY(application);
    if (QThread::currentThread() == application->thread()) {
        QCoreApplication::exit(code);
        return;
    }

    QMetaObject::invokeMethod(application, [code] { QCoreApplication::exit(code); }, Qt::QueuedConnection);
}

void EventLoopImplementationQt::wake()
{
    if (!is_main_loop())
        m_event_dispatcher->wakeUp();
}

bool EventLoopImplementationQt::was_exit_requested() const
{
    if (Core::EventLoopImplementation::was_exit_requested())
        return true;
    return is_main_loop() && QCoreApplication::closingDown();
}

void EventLoopImplementationQt::set_main_loop()
{
    m_main_loop = true;

    auto& event_loop_manager = static_cast<EventLoopManagerQt&>(Core::EventLoopManager::the());
    event_loop_manager.set_main_loop_signal_notifiers({});
}

static void qt_timer_fired(Core::EventReceiver& object, u64 timer_generation)
{
    Core::TimerEvent event { timer_generation };
    object.dispatch_event(event);
}

intptr_t EventLoopManagerQt::register_timer(Core::EventReceiver& object, AK::Duration interval, bool should_reload)
{
    auto timer = new QTimer;
    timer->setTimerType(Qt::PreciseTimer);
    timer->setInterval(AK::clamp_to<int>(interval.to_ceiled_milliseconds()));
    timer->setSingleShot(!should_reload);
    auto weak_object = object.make_weak_ptr();
    QObject::connect(timer, &QTimer::timeout, [weak_object = move(weak_object), timer_generation = object.timer_generation()] {
        auto object = weak_object.strong_ref();
        if (!object)
            return;
        qt_timer_fired(*object, timer_generation);
    });
    timer->start();
    return bit_cast<intptr_t>(timer);
}

void EventLoopManagerQt::unregister_timer(intptr_t timer_id)
{
    auto* timer = bit_cast<QTimer*>(timer_id);
    delete timer;
}

static void qt_notifier_activated(Core::Notifier& notifier)
{
    Core::NotifierActivationEvent event;
    notifier.dispatch_event(event);
}

static NonnullOwnPtr<QObject> make_socket_notifier(Core::Notifier& notifier)
{
    QSocketNotifier::Type type;
    switch (notifier.type()) {
    case Core::Notifier::Type::Read:
        type = QSocketNotifier::Read;
        break;
    case Core::Notifier::Type::Write:
        type = QSocketNotifier::Write;
        break;
    default:
        TODO();
    }

    auto socket_notifier = make<QSocketNotifier>(static_cast<qintptr>(notifier.native_handle()), type);
    QObject::connect(socket_notifier, &QSocketNotifier::activated, [weak_notifier = notifier.make_weak_ptr()] {
        if (auto notifier = weak_notifier.strong_ref())
            qt_notifier_activated(static_cast<Core::Notifier&>(*notifier));
    });
    return socket_notifier;
}

void EventLoopManagerQt::register_notifier(Core::Notifier& notifier)
{
    NonnullOwnPtr<QObject> qt_notifier = [&]() -> NonnullOwnPtr<QObject> {
#if defined(AK_OS_WINDOWS)
        switch (notifier.kind()) {
        case Core::Notifier::Kind::Socket:
            return make_socket_notifier(notifier);
        case Core::Notifier::Kind::Pipe:
            VERIFY(notifier.type() == Core::Notifier::Type::Read);
            return make<PipeNotifier>(notifier);
        case Core::Notifier::Kind::WaitableObject:
            TODO();
        }
        VERIFY_NOT_REACHED();
#else
        return make_socket_notifier(notifier);
#endif
    }();

    {
        auto& thread_data = ThreadData::the();
        MutexLocker locker(thread_data.mutex);
        thread_data.notifiers.set(&notifier, move(qt_notifier));
    }
    notifier.set_owner_thread(AK::ThreadID::current());
}

void EventLoopManagerQt::unregister_notifier(Core::Notifier& notifier)
{
    auto* thread_data = ThreadData::for_thread(notifier.owner_thread());
    if (!thread_data)
        return;
    MutexLocker locker(thread_data->mutex);
    auto deleted_notifier = thread_data->notifiers.take(&notifier).release_value();
    if (QThread::currentThread() != deleted_notifier->thread()) {
        auto* deleted_notifier_ptr = deleted_notifier.ptr();
        QMetaObject::invokeMethod(deleted_notifier_ptr, [deleted_notifier = move(deleted_notifier)] { }, Qt::QueuedConnection);
    }
}

void EventLoopManagerQt::handle_signal(int signal_number)
{
    auto& that = static_cast<EventLoopManagerQt&>(Core::EventLoopManager::the());
#if defined(AK_OS_WINDOWS)
    (void)signal(signal_number, handle_signal);
    s_pending_signal_counts[signal_number].fetch_add(1, AK::MemoryOrder::memory_order_release);
    SetEvent(that.m_signal_event.native());
#else
    // https://gcc.gnu.org/bugzilla/show_bug.cgi?id=66425
    // Apparently warn_unused_result ignoring (void) casts is a feature
    [[maybe_unused]] auto _ = ::send(that.m_signal_sockets[1].native(), reinterpret_cast<char const*>(&signal_number), sizeof(signal_number), 0);
#endif
}

int EventLoopManagerQt::register_signal(int signal_number, Function<void(int)> handler)
{
    VERIFY(signal_number != 0);
    auto& info = *signals_info();
    auto handlers = info.signal_handlers.find(signal_number);
    if (handlers == info.signal_handlers.end()) {
        auto signal_handlers = adopt_ref(*new SignalHandlers(signal_number, EventLoopManagerQt::handle_signal));
        auto handler_id = signal_handlers->add(move(handler));
        info.signal_handlers.set(signal_number, move(signal_handlers));
        return handler_id;
    } else {
        return handlers->value->add(move(handler));
    }
}

void EventLoopManagerQt::unregister_signal(int handler_id)
{
    VERIFY(handler_id != 0);
    int remove_signal_number = 0;
    auto& info = *signals_info();
    for (auto& h : info.signal_handlers) {
        auto& handlers = *h.value;
        if (handlers.remove(handler_id)) {
            if (handlers.is_empty())
                remove_signal_number = handlers.m_signal_number;
            break;
        }
    }
    if (remove_signal_number != 0)
        info.signal_handlers.remove(remove_signal_number);
}

#if defined(AK_OS_WINDOWS)

ErrorOr<void> EventLoopManagerQt::register_process(Core::Process const& process, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler)
{
    HANDLE process_handle = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), process.handle().native(), GetCurrentProcess(), &process_handle, SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, 0))
        return Error::from_windows_error();

    auto pid = process.pid();
    s_processes.with_locked([&](auto& processes) {
        if (processes.contains(pid)) {
            CloseHandle(process_handle);
            return;
        }

        auto* notifier = new QWinEventNotifier(process_handle);
        QObject::connect(notifier, &QWinEventNotifier::activated, notifier, [notifier, process_id = pid, exit_handler = move(exit_handler), process_handle = process_handle](HANDLE terminated_process_handle) {
            if (process_handle != terminated_process_handle)
                return;

            s_processes.with_locked([&](auto& processes) {
                auto maybe_process = processes.take(process_id);
                if (maybe_process.has_value())
                    VERIFY(maybe_process.value() == notifier);
            });

            Optional<int> exit_code;
            if (DWORD code = 0; GetExitCodeProcess(process_handle, &code))
                exit_code = static_cast<int>(code);
            notifier->setEnabled(false);
            CloseHandle(process_handle);
            notifier->deleteLater();
            exit_handler(process_id, exit_code);
        });

        processes.set(pid, notifier);
    });
    return {};
}

void EventLoopManagerQt::unregister_process(pid_t pid)
{
    auto maybe_process = s_processes.with_locked([&](auto& processes) {
        return processes.take(pid);
    });
    if (!maybe_process.has_value())
        return;

    auto* process = maybe_process.release_value();
    HANDLE process_handle = process->handle();

    if (QThread::currentThread() != process->thread()) {
        QMetaObject::invokeMethod(process, [process, process_handle] {
            process->setEnabled(false);
            CloseHandle(process_handle);
            delete process; }, Qt::QueuedConnection);
        return;
    }

    process->setEnabled(false);
    CloseHandle(process_handle);
    delete process;
}

#endif

void EventLoopManagerQt::did_post_event()
{
    QCoreApplication::postEvent(m_main_thread_event_target.ptr(), new QtEventLoopManagerEvent(QtEventLoopManagerEvent::process_event_queue_event_type()));
}

bool EventLoopManagerQt::event_target_received_event(Badge<EventLoopImplementationQtEventTarget>, QEvent* event)
{
    if (event->type() == QtEventLoopManagerEvent::process_event_queue_event_type()) {
        Core::ThreadEventQueue::current().process();
        return true;
    }
    return false;
}

EventLoopManagerQt::EventLoopManagerQt()
    : m_main_thread_event_target(make<EventLoopImplementationQtEventTarget>())
#if defined(AK_OS_WINDOWS)
    , m_signal_event(Core::Handle::adopt(CreateEventW(nullptr, FALSE, FALSE, nullptr)))
#endif
{
#if defined(AK_OS_WINDOWS)
    VERIFY(m_signal_event.is_valid());
#endif
}

void EventLoopManagerQt::set_main_loop_signal_notifiers(Badge<EventLoopImplementationQt>)
{
#if defined(AK_OS_WINDOWS)
    delete m_signal_event_notifier;
    m_signal_event_notifier = new QWinEventNotifier(m_signal_event.native());
    QObject::connect(m_signal_event_notifier, &QWinEventNotifier::activated, &dispatch_pending_signals);
#else
#    if defined(AK_OS_LINUX)
    constexpr auto socket_type = SOCK_STREAM | SOCK_CLOEXEC;
#    else
    constexpr auto socket_type = SOCK_STREAM;
#    endif
    m_signal_sockets = MUST(Core::System::socketpair(AF_LOCAL, socket_type, 0));
    m_signal_socket_notifier = new QSocketNotifier(static_cast<qintptr>(m_signal_sockets[0].native()), QSocketNotifier::Read);
    QObject::connect(m_signal_socket_notifier, &QSocketNotifier::activated, [this] {
        int signal_number = {};
        ssize_t nread;
        do {
            errno = 0;
            nread = ::recv(this->m_signal_sockets[0].native(), reinterpret_cast<char*>(&signal_number), sizeof(signal_number), 0);
            if (nread >= 0)
                break;
        } while (errno == EINTR);
        VERIFY(nread == sizeof(signal_number));
        dispatch_signal(signal_number);
    });
    m_signal_socket_notifier->setEnabled(true);
#endif
}

EventLoopManagerQt::~EventLoopManagerQt()
{
#if defined(AK_OS_WINDOWS)
    delete m_signal_event_notifier;
#else
    delete m_signal_socket_notifier;
#endif
}

NonnullOwnPtr<Core::EventLoopImplementation> EventLoopManagerQt::make_implementation()
{
    return adopt_own(*new EventLoopImplementationQt);
}

}
