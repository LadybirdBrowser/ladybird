/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The timers of a Window or a WorkerGlobalScope, https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timers,
//! and the timeouts that other specifications wait on, which a WorkletGlobalScope has as well.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::{HashMap, HashSet};

use ak::Utf16String;
use ak::time::{Duration, MonotonicTime};
use libgc_api::visitor::EdgeStores;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Object, Realm, Trace, Utf16View, Value, Visitor, Vm,
};
use libsnapshot_rust::{Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_core::DocumentReadyState;

use crate::bindings::WebIdlResult;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, relevant_settings_object, settings_object_of_realm,
};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::promise::{OnceSteps, WaitingSteps, pending_steps, run_pending_steps};
use crate::bindings::realm_data::realm_data;
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::content_security_policy::blocking_algorithms::{
    policies_block_string_compilation, world_allows_compilation,
};
use crate::dom::document::CppDocument;
use crate::fetch::infrastructure::http::requests::ParserMetadata;
use crate::fetch::request::RequestPriority;
use crate::html::environments::with_settings_prepared_to_run_a_callback;
use crate::html::exception_reporting::script_filename;
use crate::html::fetching::base_url_of_script;
use crate::html::microtask_queue::{active_script, timer_nesting_level_of_currently_running_task};
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::{create_a_classic_script, javascript_state_of};
use crate::html::visibility_state::VisibilityState;
use crate::html::window_environment_settings_object::time_origin;
use crate::html::window_or_worker_global_scope::TimerHandler;
use crate::page::media_elements::document_is_playing_audio;
use crate::platform::timer::CppTimer;
use crate::snapshot::scripts::ReferenceToClassicScript;
use crate::snapshot::timers::{SavedTimer, SavedTimers};
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedType, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    /// Queues a global task on the timer task source with the global object of the settings object, whose timer
    /// nesting level is the given one, that calls the steps with the cell. The cell lives until then.
    fn web_bindings_queue_a_timer_task(
        global_settings_object: *mut c_void,
        timer_nesting_level: u32,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// What the timers of the Window read of its associated Document.
fn document_state_of(window: &CppWindow) -> DocumentState {
    let vm = Vm::of_this_thread();
    let document = window.associated_document();
    let mut state = DocumentState {
        destroyed: document.has_been_destroyed(),
        loaded: dom_bindings::document_ready_state(on_main_thread(vm), document.cell()) == DocumentReadyState::Complete,
        ..DocumentState::default()
    };

    // NB: A document takes its visibility state from its navigable when that activates it. Until then, for example while
    //     it is still being populated, the state is the default, hidden. So only a fully active document counts as
    //     hidden here.
    if !document.is_fully_active() || document.visibility_state() != VisibilityState::Hidden {
        return state;
    }
    state.hidden = true;

    // NB: A document playing audio is doing what the user asked of it, as a music player is, so it keeps its timers,
    //     as it does in other browsers. The background page of an extension keeps its timers as well: it is never
    //     shown, and the extension does its work there, which pages and the popup of the extension may be waiting for.
    if document_is_playing_audio(vm, &document) || document.page().is_background_page_of_extension() {
        return state;
    }
    state.throttled = true;

    // NB: The grid is aligned to the time origin of the page's local root document, the same grid for every frame of
    //     the page, so all of their timers run in one wake-up rather than each frame's in its own.
    let root_window = document
        .navigable()
        .and_then(|navigable| navigable.local_root().active_window());
    state.wake_up_grid_origin = time_origin(root_window.as_ref().unwrap_or(window));
    state
}

/// The unsafe shared current time, https://w3c.github.io/hr-time/#dfn-unsafe-shared-current-time, in milliseconds.
pub(crate) fn unsafe_shared_current_time() -> f64 {
    MonotonicTime::now().to_seconds_f64() * 1000.0
}

/// A delay for a platform timer: whole milliseconds, never negative, and no more than it can hold.
fn timer_delay_from(milliseconds: f64) -> i32 {
    milliseconds.max(0.0).ceil().min(f64::from(i32::MAX)) as i32
}

/// How a hidden document treats a timer: it leaves an immediate one alone, holds a delayed one back until the next of
/// the wake-ups it lets its timers run at, and holds a chained one — a timer the page re-armed from a timer callback,
/// or a timeout another specification waits on — back to a much rarer wake-up once it has been hidden for a while.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimerThrottlingClass {
    Immediate,
    Delayed,
    Chained,
}

impl TimerThrottlingClass {
    /// The class of a timer that a task of the timer nesting level sets with the timeout.
    // NB: A hidden document leaves a timer with no delay alone — the page's own yield points, which other browsers
    //     keep prompt too — and holds every other one back, a timer past nesting level 5 the hardest: a page
    //     re-arming timers from their own callbacks is just what a hidden page shouldn't stay busy with (see
    //     throttled_timer_delay()).
    fn of_new_timer(nesting_level: u32, timeout: i32) -> Self {
        if nesting_level > 5 {
            Self::Chained
        } else if timeout == 0 {
            Self::Immediate
        } else {
            Self::Delayed
        }
    }
}

/// What the timers of a Window read of its associated Document. A global that is not a Window has none, and reads
/// the default.
#[derive(Default)]
struct DocumentState {
    destroyed: bool,
    loaded: bool,
    /// Whether the document is fully active and hidden. A document takes its visibility state from its navigable when
    /// that activates it; until then — while it's still being populated, e.g. — the state is the default, hidden.
    hidden: bool,
    /// Whether the document holds its timers back right now: it's hidden, it isn't playing audio, and it isn't the
    /// background page of an extension.
    throttled: bool,
    wake_up_grid_origin: f64,
}

/// The arguments of a timer whose handler is a Function, which the timer initialization steps keep in the task that
/// invokes the handler, and pass again when they run for a repeating timer.
pub(crate) struct TimerArguments {
    values: Box<[StoredValue]>,
}

// SAFETY: Visits every argument.
unsafe impl Trace for TimerArguments {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.values.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The arguments are made before the cell, and nothing changes them.
        unsafe { EdgeStores::assume_immutable() }
    }
}

static TIMER_ARGUMENTS_CLASS: EmbedderClass<TimerArguments> = EmbedderClass::new("HTMLTimerArguments");

impl EmbedderValue for TimerArguments {
    const CLASS: &'static EmbedderClass<Self> = &TIMER_ARGUMENTS_CLASS;
}

pub(crate) type TimerArgumentsRef = Gc<EmbedderCell<TimerArguments>>;

impl TimerArguments {
    pub(crate) fn create(vm: &Vm, values: &[StoredValue]) -> TimerArgumentsRef {
        TIMER_ARGUMENTS_CLASS.allocate(vm, |_| TimerArguments {
            values: values.iter().copied().collect(),
        })
    }
}

/// The handler of the task of the timer initialization steps, once step 1 has made a string of one that is no Function.
#[derive(Clone, Trace, Snapshot)]
pub(crate) enum TaskHandler {
    Function(CallbackFunction),
    String(Utf16String),
}

/// What step 9 of the timer initialization steps runs the task with.
#[derive(Trace, SnapshotInParts)]
struct TimerTask {
    #[snapshot(in_part = SavedTimer::handler)]
    handler: TaskHandler,
    #[snapshot(in_part = SavedTimer::timeout)]
    timeout: i32,
    #[snapshot(in_part = SavedTimer::arguments)]
    arguments: Option<TimerArgumentsRef>,
    /// The realm of the script of a wrapper world other than the main one that set a timer whose handler is a string,
    /// which runs in that realm, or None.
    #[snapshot(refused = "a timer of an extension")]
    world_realm: Option<Gc<Realm>>,
    #[snapshot(in_part = SavedTimer::repeat)]
    repeat: bool,
    #[snapshot(in_part = SavedTimer::id)]
    id: i32,
    #[snapshot(in_part = SavedTimer::initiating_script)]
    initiating_script: Option<CppCell>,
}

static TIMER_TASK_CLASS: EmbedderClass<TimerTask> = EmbedderClass::new("HTMLTimerTask");

impl EmbedderValue for TimerTask {
    const CLASS: &'static EmbedderClass<Self> = &TIMER_TASK_CLASS;
}

type TimerTaskRef = Gc<EmbedderCell<TimerTask>>;

/// What a timer runs when it fires.
#[derive(Clone, Trace)]
enum CompletionStep {
    /// Step 13 of the timer initialization steps, which queues the task with the timer nesting level.
    QueueTimerTask { task: TimerTaskRef, nesting_level: u32 },
    /// A part of the wait of run steps after a timeout for another specification, with what is left of the wait after
    /// it, and the steps to run once nothing is.
    WaitPart { remaining: u64, steps: OnceSteps },
}

impl SnapshotInParts for CompletionStep {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        match self {
            Self::QueueTimerTask { task, nesting_level: _ } => task.refuse_what_files_lack(writer),
            Self::WaitPart { .. } => writer.refuse("a timeout that is not one of setTimeout() or setInterval()"),
        }
    }
}

/// A timer of the map of active timers, on a platform timer.
#[derive(Trace, SnapshotInParts)]
struct Timer {
    #[snapshot(made_again = "with the window")]
    timers: GlobalTimersRef,
    #[snapshot(in_part = SavedTimer::id)]
    key: i32,
    #[snapshot(in_part = SavedTimer::repeat)]
    repeating: bool,
    #[snapshot(made_again = "with the timer")]
    platform_timer: GcRefCell<Option<CppTimer>>,
    #[snapshot(in_parts)]
    completion_step: GcRefCell<CompletionStep>,
    #[gc(untraced)]
    #[snapshot(made_again = "from the nesting level and the timeout")]
    throttling_class: Cell<TimerThrottlingClass>,
    /// When the timer would fire if nothing held it back: a moment on the monotonic clock, in milliseconds.
    #[snapshot(in_part = SavedTimer::milliseconds_left)]
    deadline: Cell<f64>,
    /// The interval of the platform timer, in milliseconds.
    #[snapshot(made_again = "from what is left until the deadline")]
    interval: Cell<i32>,
    #[gc(untraced)]
    #[snapshot(made_again = "from what is left until the deadline")]
    earliest_firing: Cell<MonotonicTime>,
    /// Whether the platform timer runs, or the timer came due while its page was frozen and waits for it to go on.
    #[snapshot(made_again = "every timer without a queued firing is active")]
    active: Cell<bool>,
    #[snapshot(waits_for = "the task of a timer")]
    has_queued_firing: Cell<bool>,
}

static TIMER_CLASS: EmbedderClass<Timer> = EmbedderClass::new("HTMLTimer");

impl EmbedderValue for Timer {
    const CLASS: &'static EmbedderClass<Self> = &TIMER_CLASS;
}

type TimerRef = Gc<EmbedderCell<Timer>>;

/// What a global object keeps of its timers.
#[derive(Trace, SnapshotInParts)]
pub(crate) struct GlobalTimers {
    /// The relevant realm of the global, whose global object it is.
    #[snapshot(made_again = "with the window")]
    realm: Gc<Realm>,
    #[snapshot(made_again = "with the window")]
    window: Option<CppWindow>,
    #[snapshot(in_part = SavedTimers::next_timer_id)]
    next_timer_id: Cell<i32>,
    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#map-of-active-timers
    #[snapshot(in_parts)]
    timers: GcRefCell<HashMap<i32, TimerRef>>,
    /// The keys of the timers of run steps after a timeout for other specifications.
    #[gc(untraced)]
    #[snapshot(made_again = "each is among the timers, which refuse it")]
    internal_timer_ids: RefCell<HashSet<i32>>,
    /// Never after the earliest deadline of the timers that wait on the platform timer.
    #[snapshot(made_again = "with the timers")]
    earliest_timer_deadline: Cell<f64>,
    /// The interval between the wake-ups a hidden document holds its delayed timers back to; a test can shorten it.
    #[snapshot(made_again = "only a test changes it")]
    hidden_document_timer_wake_up_interval: Cell<f64>,
    /// The rarer wake-ups a hidden document holds its chained timers back to once it has been hidden for the grace
    /// period — a minute for a document that had finished loading when it hid, five for one that was still loading,
    /// which are the values of other browsers; a test can shorten all three.
    #[snapshot(made_again = "only a test changes it")]
    intensive_timer_wake_up_interval: Cell<f64>,
    #[snapshot(made_again = "only a test changes it")]
    intensive_timer_throttling_grace_period_once_loaded: Cell<f64>,
    #[snapshot(made_again = "only a test changes it")]
    intensive_timer_throttling_grace_period_while_loading: Cell<f64>,
    #[snapshot(made_again = "as the loaded page is hidden")]
    intensive_timer_throttling_grace_timer: GcRefCell<Option<CppTimer>>,
    #[snapshot(made_again = "as the loaded page is hidden")]
    chained_timers_intensively_throttled: Cell<bool>,
    /// When a chained timer last ran while the document was hidden (see throttled_timer_delay()).
    #[snapshot(made_again = "as the loaded page is hidden")]
    last_chained_timer_wake_up: Cell<Option<f64>>,
}

static GLOBAL_TIMERS_CLASS: EmbedderClass<GlobalTimers> = EmbedderClass::new("HTMLGlobalTimers");

impl EmbedderValue for GlobalTimers {
    const CLASS: &'static EmbedderClass<Self> = &GLOBAL_TIMERS_CLASS;
}

pub(crate) type GlobalTimersRef = Gc<EmbedderCell<GlobalTimers>>;

/// The global object of the relevant realm of the global object, which is that of the global in the main world.
fn principal_global(global: Gc<Object>) -> Gc<Object> {
    relevant_settings_object(global).global_object()
}

/// The timers of the global object, the global object of the relevant realm of its global.
pub(crate) fn timers_of(vm: &Vm, global: Gc<Object>) -> GlobalTimersRef {
    let data = realm_data(vm, global.shape().realm());
    if let Some(timers) = data.timers.get() {
        return timers;
    }
    let timers = GLOBAL_TIMERS_CLASS.allocate(vm, |_| GlobalTimers {
        realm: global.shape().realm(),
        window: window_from_global_object(global),
        next_timer_id: Cell::new(1),
        timers: GcRefCell::new(HashMap::new()),
        internal_timer_ids: RefCell::new(HashSet::new()),
        earliest_timer_deadline: Cell::new(f64::MAX),
        hidden_document_timer_wake_up_interval: Cell::new(1000.0),
        intensive_timer_wake_up_interval: Cell::new(60_000.0),
        intensive_timer_throttling_grace_period_once_loaded: Cell::new(60_000.0),
        intensive_timer_throttling_grace_period_while_loading: Cell::new(300_000.0),
        intensive_timer_throttling_grace_timer: GcRefCell::new(None),
        chained_timers_intensively_throttled: Cell::new(false),
        last_chained_timer_wake_up: Cell::new(None),
    });
    data.timers.set(Some(timers));
    timers
}

/// The timers of the global object of the realm, if it armed any.
fn timers_if_any(vm: &Vm, realm: Gc<Realm>) -> Option<GlobalTimersRef> {
    realm_data(vm, realm).timers.get()
}

/// The timers of the global object of the realm whose settings object is the given one, if it armed any.
pub(crate) fn timers_of_settings_object_if_any(
    vm: &Vm,
    settings_object: &CppEnvironmentSettingsObject,
) -> Option<GlobalTimersRef> {
    timers_if_any(vm, settings_object.realm())
}

/// The timers of the global object, of any realm, if its global armed any.
pub(crate) fn timers_of_global_if_any(vm: &Vm, global: Gc<Object>) -> Option<GlobalTimersRef> {
    timers_if_any(vm, principal_global(global).shape().realm())
}

/// The timers of the global object, of any realm.
pub(crate) fn timers_of_global(vm: &Vm, global: Gc<Object>) -> GlobalTimersRef {
    timers_of(vm, principal_global(global))
}

/// The timers of the Window, if it armed any.
pub(crate) fn timers_of_window_if_any(vm: &Vm, window: &CppWindow) -> Option<GlobalTimersRef> {
    timers_if_any(vm, window.realm())
}

/// The timer initialization steps of setTimeout() and setInterval(),
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
pub(crate) fn run_timer_initialization_steps(
    vm: &Vm,
    timers: GlobalTimersRef,
    handler: TimerHandler,
    timeout: i32,
    arguments: Option<TimerArgumentsRef>,
    world_realm: Option<Gc<Realm>>,
    repeat: bool,
) -> WebIdlResult<i32> {
    // 1. If handler is not a Function and previousId was not given:
    // INTEROP: The policies of the page do not govern the strings that script of a wrapper world other than the main
    //          one compiles. The string of a handler of such a world is a script of its realm, so the world skips the
    //          steps that check them, and only takes the data of a TrustedScript.
    // FIXME: An extension world should get the content script policy of its extension.
    let handler = match handler {
        TimerHandler::Function(callback) => TaskHandler::Function(callback),
        _ if world_realm.is_some_and(|realm| world_allows_compilation(vm, realm, false) == Some(false)) => {
            return Ok(0);
        }
        TimerHandler::DOMString(string) if world_realm.is_some() => TaskHandler::String(string),
        TimerHandler::TrustedScript(script) if world_realm.is_some() => TaskHandler::String(script.data().clone()),
        handler => {
            // 1. Let globalName be "Window" if global is a Window object; "WorkerGlobalScope" otherwise.
            // 2. Let methodName be "setInterval" if repeat is true; "setTimeout" otherwise.
            // 3. Let sink be a concatenation of globalName, U+0020 SPACE, and methodName.
            let sink = match (timers.window.is_some(), repeat) {
                (true, true) => "Window setInterval",
                (true, false) => "Window setTimeout",
                (false, true) => "WorkerGlobalScope setInterval",
                (false, false) => "WorkerGlobalScope setTimeout",
            };

            // 4. Set handler to the result of invoking the get trusted type compliant string algorithm with
            //    TrustedScript, global, handler, sink, and "script".
            let input = match handler {
                TimerHandler::DOMString(string) => TrustedTypeOrString::String(string),
                TimerHandler::TrustedScript(script) => {
                    TrustedTypeOrString::TrustedType(TrustedType::TrustedScript(script))
                }
                TimerHandler::Function(_) => unreachable!("a Function handler is taken above"),
            };
            let source = get_trusted_type_compliant_string(
                vm,
                TrustedTypeName::TrustedScript,
                timers.realm.global_object(),
                &input,
                &Utf16String::from_utf8(sink),
                &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
            )?;

            // 5. Perform EnsureCSPDoesNotBlockStringCompilation(global's relevant realm, « », handler, handler, timer,
            //    « », handler). If this throws an exception, catch it and return 0.
            // NB: For a timer, EnsureCSPDoesNotBlockStringCompilation skips the steps that check Trusted Types, and
            //     throws if it returns "Blocked".
            if policies_block_string_compilation(
                &relevant_settings_object(timers.realm.global_object()),
                Utf16View::of_string(&source),
            ) {
                return Ok(0);
            }
            TaskHandler::String(source)
        }
    };
    Ok(timers.initialize_timer(vm, handler, timeout, arguments, world_realm, repeat, None))
}

/// Queues the steps with the captures as a task of the timer initialization steps, with the timer nesting level.
fn queue_a_timer_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    global: Gc<Object>,
    timer_nesting_level: u32,
    captures: C,
    steps: fn(&Vm, C),
) {
    let cell = pending_steps(vm, captures, steps);
    // SAFETY: The settings object and the cell are live.
    unsafe {
        web_bindings_queue_a_timer_task(
            relevant_settings_object(global).as_ptr(),
            timer_nesting_level,
            cell,
            run_pending_steps,
        );
    }
}

impl GlobalTimers {
    pub(crate) fn next_timer_id(&self) -> i32 {
        self.next_timer_id.get()
    }

    /// For a page that is loaded from a file.
    pub(crate) fn set_next_timer_id(&self, id: i32) {
        self.next_timer_id.set(id);
    }

    fn allocate_timer_id(&self) -> i32 {
        // NB: Timer IDs count up from 1, wrapping at the largest i32 and skipping any still in use, since pages clear
        //     "every timer" by counting down from the ID of a new one.
        loop {
            let id = self.next_timer_id.get();
            self.next_timer_id.set(if id == i32::MAX { 1 } else { id + 1 });
            if !self.timers.borrow().contains_key(&id) && !self.internal_timer_ids.borrow().contains(&id) {
                return id;
            }
        }
    }

    fn document_state(&self) -> DocumentState {
        self.window
            .as_ref()
            .map_or_else(DocumentState::default, document_state_of)
    }

    fn page_is_frozen(&self) -> bool {
        self.window
            .as_ref()
            .and_then(CppWindow::associated_document_if_any)
            .is_some_and(|document| document.page().is_frozen())
    }

    /// The number of timers of the map of active timers.
    pub(crate) fn active_timer_count(&self) -> usize {
        self.timers.borrow().len()
    }

    pub(crate) fn active_timer_ids(&self) -> Vec<i32> {
        self.timers.borrow().keys().copied().collect()
    }

    pub(crate) fn set_hidden_document_timer_wake_up_interval(&self, milliseconds: f64) {
        assert!(milliseconds > 0.0);
        self.hidden_document_timer_wake_up_interval.set(milliseconds);
    }

    pub(crate) fn set_hidden_document_intensive_timer_throttling(
        &self,
        wake_up_interval: f64,
        grace_period_once_loaded: f64,
        grace_period_while_loading: f64,
    ) {
        assert!(wake_up_interval > 0.0 && grace_period_once_loaded >= 0.0 && grace_period_while_loading >= 0.0);
        self.intensive_timer_wake_up_interval.set(wake_up_interval);
        self.intensive_timer_throttling_grace_period_once_loaded
            .set(grace_period_once_loaded);
        self.intensive_timer_throttling_grace_period_while_loading
            .set(grace_period_while_loading);
    }
}

trait GlobalTimersSteps {
    #[expect(clippy::too_many_arguments, reason = "the algorithm has these arguments")]
    fn initialize_timer(
        self,
        vm: &Vm,
        handler: TaskHandler,
        timeout: i32,
        arguments: Option<TimerArgumentsRef>,
        world_realm: Option<Gc<Realm>>,
        repeat: bool,
        previous_id: Option<i32>,
    ) -> i32;
    fn run_steps_after_a_timeout_impl(
        self,
        vm: &Vm,
        timeout: i32,
        throttling_class: TimerThrottlingClass,
        completion_step: CompletionStep,
        timer_key: Option<i32>,
        repeat: bool,
    );
    fn run_internal_timer(self, vm: &Vm, timer_key: i32, timeout: u64, steps: OnceSteps);
}

impl GlobalTimersSteps for GlobalTimersRef {
    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
    // NB: This runs from step 2, with the handler that step 1 left.
    fn initialize_timer(
        self,
        vm: &Vm,
        handler: TaskHandler,
        timeout: i32,
        arguments: Option<TimerArgumentsRef>,
        world_realm: Option<Gc<Realm>>,
        repeat: bool,
        previous_id: Option<i32>,
    ) -> i32 {
        // 2. Let thisArg be global if that is a WorkerGlobalScope object; otherwise let thisArg be the WindowProxy that
        //    corresponds to global.
        // NB: invoke_timer_handler() finds it.

        // 3. If previousId was given, let id be previousId; otherwise, let id be an implementation-defined integer that
        //    is greater than zero and does not already exist in global's map of setTimeout and setInterval IDs.
        let id = previous_id.unwrap_or_else(|| self.allocate_timer_id());

        // 4. If the surrounding agent's event loop's currently running task is a task that was created by this
        //    algorithm, then let nesting level be the task's timer nesting level. Otherwise, let nesting level be 0.
        // NB: Only a task created by this algorithm, or a microtask run in such a task's checkpoint, carries a nonzero
        //     timer nesting level — so reading the level of whatever task is running covers both cases.
        let mut nesting_level = timer_nesting_level_of_currently_running_task(vm);

        // 5. If timeout is less than 0, then set timeout to 0.
        let mut timeout = timeout;
        if timeout < 0 {
            timeout = 0;
        }

        // 6. If nesting level is greater than 5, and timeout is less than 4, then set timeout to 4.
        if nesting_level > 5 && timeout < 4 {
            timeout = 4;
        }

        let throttling_class = TimerThrottlingClass::of_new_timer(nesting_level, timeout);

        // 7. Let initiating script be the active script.
        // SAFETY: The active script is a live HTML::Script.
        let initiating_script = active_script(vm).map(|script| unsafe { CppCell::from_raw(script.as_ptr()) });

        // FIXME: 8. Let uniqueHandle be null.

        // 9. Let task be a task that runs the following substeps:
        // NB: run_timer_task() runs them.
        let task = TIMER_TASK_CLASS.allocate(vm, |_| TimerTask {
            handler,
            timeout,
            arguments,
            world_realm,
            repeat,
            id,
            initiating_script,
        });

        // 11. Increment nesting level by one.
        nesting_level += 1;

        // 12. Set task's timer nesting level to nesting level.
        // 13. Let completionStep be an algorithm step which queues a global task on the timer task source given global
        //     to run task.
        // NB: The task the event loop runs is the one completionStep queues — so that's what carries step 12's
        //     nesting level, and a fresh one is queued per firing.
        let completion_step = CompletionStep::QueueTimerTask { task, nesting_level };

        // 14. Set uniqueHandle to the result of running steps after a timeout given global, "setTimeout/setInterval",
        //     timeout, and completionStep.
        //     FIXME: run_steps_after_a_timeout() needs to be updated to return a unique internal value that can be
        //            used here.
        self.run_steps_after_a_timeout_impl(vm, timeout, throttling_class, completion_step, Some(id), repeat);

        // FIXME: 15. Set global's map of setTimeout and setInterval IDs[id] to uniqueHandle.

        // 16. Return id.
        id
    }

    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#run-steps-after-a-timeout
    fn run_steps_after_a_timeout_impl(
        self,
        vm: &Vm,
        timeout: i32,
        throttling_class: TimerThrottlingClass,
        completion_step: CompletionStep,
        timer_key: Option<i32>,
        repeat: bool,
    ) {
        // 1. Assert: if timerKey is given, then the caller of this algorithm is the timer initialization steps. (Other
        //    specifications must not pass timerKey.)
        // Note: This is enforced by the caller.

        // NB: Step 5.1 has a Window's timer wait until its associated Document has been fully active for a further
        //     milliseconds milliseconds. A destroyed document is never fully active again — so a timer set on its
        //     window can never fire, and there's nothing to arm: an armed one would only wake the event loop every
        //     period to queue a task that can't run. Other browsers refuse such a timer outright or make the call a
        //     no-op.
        let document = self.document_state();
        if document.destroyed {
            return;
        }

        // NB: A hidden document holds a delayed timer back past its deadline to its next wake-up (see
        //     throttled_timer_delay()), so the delay the timer is armed with can differ from the one it was asked for.
        let now = unsafe_shared_current_time();
        let deadline = now + f64::from(timeout);
        let throttled_delay = self.throttled_timer_delay(throttling_class, deadline, now, &document);
        if throttling_class != TimerThrottlingClass::Immediate || repeat {
            self.earliest_timer_deadline
                .set(self.earliest_timer_deadline.get().min(deadline));
        }

        // NB: We deviate from the spec here slightly by reusing existing timers if a timer_key is provided.
        let existing_timer = timer_key.and_then(|key| self.timers.borrow().get(&key).copied());
        if let Some(timer) = existing_timer {
            *timer.completion_step.borrow_mut(vm) = completion_step.clone();
            timer.throttling_class.set(throttling_class);
            timer.deadline.set(deadline);
            // NB: A throttled delay runs from now to the wake-up, so the timer restarts on it; unthrottled, a
            //     repeating timer keeps the schedule it's on (see below).
            match throttled_delay {
                Some(delay) => timer.restart(delay),
                None => timer.set_interval(timeout),
            }
        }

        // 2. If timerKey is not given, then set it to a new unique non-numeric value.
        let timer_key = timer_key.unwrap_or_else(|| self.allocate_timer_id());

        // FIXME: 3. Let startTime be the current high resolution time given global.

        // NB: For repeating timers (setInterval), a repeating platform timer reduces drift. The next firing is based on
        //     when the timer was supposed to fire, not when the callback completed. The task still runs the timer
        //     initialization steps to update nesting levels and potentially clamp the interval.
        let timer = existing_timer.unwrap_or_else(|| {
            Timer::create(
                vm,
                self,
                timer_key,
                throttled_delay.unwrap_or(timeout),
                completion_step,
                repeat,
                throttling_class,
                deadline,
            )
        });

        // FIXME: 4. Set global's map of active timers[timerKey] to startTime plus milliseconds.
        self.timers.borrow_mut(vm).insert(timer_key, timer);

        // FIXME: 5. Run the following steps in parallel:
        // FIXME:    1. If global is a Window object, wait until global's associated Document has been fully active for a
        //              further milliseconds milliseconds (not necessarily consecutively).
        //              Otherwise, global is a WorkerGlobalScope object; wait until milliseconds milliseconds have passed
        //              with the worker not suspended (not necessarily consecutively).
        // FIXME:    2. Wait until any invocations of this algorithm that had the same global and orderingIdentifier, that
        //              started before this one, and whose milliseconds is equal to or less than this one's, have
        //              completed.
        // FIXME:    3. Optionally, wait a further implementation-defined length of time.
        // FIXME:    4. Perform completionSteps.
        // FIXME:    5. If timerKey is a non-numeric value, remove global's map of active timers[timerKey].

        // NB: Don't restart an already-active repeating timer. It's already firing on schedule and restarting it would
        //     cause drift (next fire = now + interval instead of previous fire + interval).
        if existing_timer.is_none() {
            // OPTIMIZATION: A timer with no delay has nothing to wait for. Unless a timer that expired before this one
            //               started still waits for the platform event loop, it needs no pass through that loop, so its
            //               task comes before the tasks queued after this. One that does not repeat needs no clock at
            //               all.
            let can_fire_now =
                throttling_class == TimerThrottlingClass::Immediate && !self.has_expired_timer_yet_to_fire(deadline);
            if !can_fire_now || repeat {
                timer.start();
            }
            if can_fire_now {
                timer.run_completion_step(vm);
            }
        }
    }

    fn run_internal_timer(self, vm: &Vm, timer_key: i32, timeout: u64, steps: OnceSteps) {
        // AD-HOC: A timer waits at most i32::MAX milliseconds, so a longer timeout waits in parts under the same timer
        //         key.
        let part = timeout.min(i32::MAX as u64);
        let remaining = timeout - part;
        // NB: A timeout another specification waits on — an idle callback's, an AbortSignal's — isn't one of the
        //     page's own yield points, so a hidden document holds it back like a chained timer, however short it is.
        self.run_steps_after_a_timeout_impl(
            vm,
            part as i32,
            TimerThrottlingClass::Chained,
            CompletionStep::WaitPart { remaining, steps },
            Some(timer_key),
            false,
        );
    }
}

impl GlobalTimers {
    /// Runs the steps after the timeout, and returns the key of the timer, which cancel_timeout_steps() takes.
    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#run-steps-after-a-timeout
    // AD-HOC: The timeout algorithm only defines Window and WorkerGlobalScope globals. Worklet globals also need
    //         internal timeouts for JavaScript engine jobs, even though they don't expose the setTimeout/setInterval
    //         API.
    pub(crate) fn run_steps_after_a_timeout(this: GlobalTimersRef, vm: &Vm, timeout: u64, steps: OnceSteps) -> i32 {
        let timer_key = this.allocate_timer_id();
        this.internal_timer_ids.borrow_mut().insert(timer_key);
        this.run_internal_timer(vm, timer_key, timeout, steps);
        timer_key
    }

    /// Stops the timer of run_steps_after_a_timeout() with the key, so that its steps do not run.
    pub(crate) fn cancel_timeout_steps(&self, vm: &Vm, timer_key: i32) {
        let timer = self.timers.borrow_mut(vm).remove(&timer_key);
        if let Some(timer) = timer {
            timer.stop();
        }
        self.internal_timer_ids.borrow_mut().remove(&timer_key);
    }

    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-cleartimeout
    pub(crate) fn clear_timeout(&self, vm: &Vm, id: i32) {
        // The clearTimeout(id) and clearInterval(id) method steps are to remove this's map of setTimeout and
        // setInterval IDs[id].
        if self.internal_timer_ids.borrow().contains(&id) {
            return;
        }
        self.cancel_timeout_steps(vm, id);
    }

    pub(crate) fn clear_map_of_active_timers(&self, vm: &Vm) {
        for timer in self.timers.borrow().values() {
            timer.stop();
        }
        self.timers.borrow_mut(vm).clear();
        self.internal_timer_ids.borrow_mut().clear();
    }

    /// Whether a timer that expired before `now` still waits for the platform event loop to fire it.
    // NB: An expired timer's firing comes from the platform event loop, and its task goes ahead of those of the timers
    //     that started after it expired. The earliest timer deadline never comes after the real earliest deadline, so
    //     this only looks through the timers after that deadline has passed.
    fn has_expired_timer_yet_to_fire(&self, now: f64) -> bool {
        if now < self.earliest_timer_deadline.get() {
            return false;
        }
        let mut earliest = f64::MAX;
        for timer in self.timers.borrow().values() {
            if timer.active.get() && !timer.has_queued_firing.get() {
                earliest = earliest.min(timer.deadline.get());
            }
        }
        self.earliest_timer_deadline.set(earliest);
        now >= earliest
    }

    /// A hidden document runs a delayed timer only at a wake-up. The wake-ups are one wake-up interval apart, on a grid
    /// aligned to the time origin of the page's local root document, and the timer runs at the first wake-up at or
    /// after its deadline. Once the document has been hidden for the grace period, a chained timer runs only at an
    /// intensive wake-up, an intensive interval apart on the same grid — though the next ordinary wake-up will do when
    /// no chained timer has run for an intensive interval, so a page that wakes rarely isn't made to wait a whole one
    /// for a single wake-up. That's the rule of other browsers too. Returns the delay that takes the timer to its
    /// wake-up, or nothing when the timer runs at its deadline as usual: the document does not hold its timers back,
    /// the timer has no delay, or the global is not a Window.
    fn throttled_timer_delay(
        &self,
        throttling_class: TimerThrottlingClass,
        deadline: f64,
        now: f64,
        document: &DocumentState,
    ) -> Option<i32> {
        if throttling_class == TimerThrottlingClass::Immediate || !document.throttled {
            return None;
        }

        let grid_origin = document.wake_up_grid_origin;
        let wake_up_at_or_after =
            |time: f64, interval: f64| grid_origin + ((time - grid_origin) / interval).ceil() * interval;

        let due = now.max(deadline);
        let interval = self.hidden_document_timer_wake_up_interval.get();
        let mut wake_up = wake_up_at_or_after(due, interval);
        if throttling_class == TimerThrottlingClass::Chained && self.chained_timers_intensively_throttled.get() {
            let intensive_interval = self.intensive_timer_wake_up_interval.get();
            let ordinary_wake_up_from = self
                .last_chained_timer_wake_up
                .get()
                .map_or(due, |last_wake_up| due.max(last_wake_up + intensive_interval));
            wake_up =
                wake_up_at_or_after(due, intensive_interval).min(wake_up_at_or_after(ordinary_wake_up_from, interval));
        }
        Some(timer_delay_from(wake_up - now))
    }

    /// Re-arms every timer still on the clock for the wake-up it's due at now (see throttled_timer_delay()).
    fn realign_timers(&self) {
        let document = self.document_state();
        let now = unsafe_shared_current_time();
        let timers = self.timers.borrow();
        // NB: A timer that has fired and has its task queued is done with the clock.
        let mut timers_on_the_clock: Vec<_> = timers.iter().filter(|(_, timer)| timer.active.get()).collect();
        // NB: Timers that are overdue all restart without a delay, and then fire in the order they restart in.
        timers_on_the_clock.sort_by(|(key, timer), (other_key, other_timer)| {
            let order = timer.deadline.get().total_cmp(&other_timer.deadline.get());
            order.then(key.cmp(other_key))
        });
        for (_, timer) in timers_on_the_clock {
            let delay = self
                .throttled_timer_delay(timer.throttling_class.get(), timer.deadline.get(), now, &document)
                .unwrap_or_else(|| timer_delay_from(timer.deadline.get() - now));
            timer.restart(delay);
        }
    }

    /// The page visibility change steps for timers: every timer still on the clock is re-armed for the document's new
    /// visibility — a hidden document's delayed timers wait for their wake-up, and a visible document's fire at their
    /// own deadlines, right away if those have passed. And the grace period before a hidden document's chained timers
    /// move to the intensive tier starts over whenever the document hides, playing audio or not, and is off while it's
    /// visible. Which grace period applies is decided as the document hides — the shorter one if it had finished
    /// loading by then, the longer one if it was still loading — so a document that finishes loading while hidden keeps
    /// the longer one, as in other browsers.
    fn document_visibility_state_changed(this: GlobalTimersRef, vm: &Vm) {
        this.chained_timers_intensively_throttled.set(false);
        let document = this.document_state();
        if document.hidden {
            let grace_period = if document.loaded {
                this.intensive_timer_throttling_grace_period_once_loaded.get()
            } else {
                this.intensive_timer_throttling_grace_period_while_loading.get()
            };
            let mut grace_timer = this.intensive_timer_throttling_grace_timer.borrow_mut(vm);
            let grace_timer =
                grace_timer.get_or_insert_with(|| CppTimer::create_restartable(ThrottleChainedTimers { timers: this }));
            grace_timer.restart(Duration::from_milliseconds(i64::from(timer_delay_from(grace_period))));
        } else if let Some(grace_timer) = this.intensive_timer_throttling_grace_timer.borrow().as_ref() {
            grace_timer.stop();
        }
        this.realign_timers();
    }
}

impl Timer {
    #[expect(clippy::too_many_arguments, reason = "a timer starts out with all of these")]
    fn create(
        vm: &Vm,
        timers: GlobalTimersRef,
        key: i32,
        milliseconds: i32,
        completion_step: CompletionStep,
        repeating: bool,
        throttling_class: TimerThrottlingClass,
        deadline: f64,
    ) -> TimerRef {
        let timer = TIMER_CLASS.allocate(vm, |_| Timer {
            timers,
            key,
            repeating,
            platform_timer: GcRefCell::new(None),
            completion_step: GcRefCell::new(completion_step),
            throttling_class: Cell::new(throttling_class),
            deadline: Cell::new(deadline),
            interval: Cell::new(milliseconds),
            earliest_firing: Cell::new(MonotonicTime::now() + Duration::from_milliseconds(i64::from(milliseconds))),
            active: Cell::new(false),
            has_queued_firing: Cell::new(false),
        });
        let platform_timer = if repeating {
            CppTimer::create_repeating(ActiveTimer { timer })
        } else {
            CppTimer::create_restartable(ActiveTimer { timer })
        };
        *timer.platform_timer.borrow_mut(vm) = Some(platform_timer);
        timer
    }

    fn platform_timer(&self) -> CppTimer {
        self.platform_timer
            .borrow()
            .clone()
            .expect("a timer has its platform timer once created")
    }

    fn start(&self) {
        self.platform_timer()
            .restart(Duration::from_milliseconds(i64::from(self.interval.get())));
        self.active.set(true);
    }

    fn stop(&self) {
        self.platform_timer().stop();
        self.active.set(false);
    }

    fn restart(&self, milliseconds: i32) {
        let delay = Duration::from_milliseconds(i64::from(milliseconds));
        self.earliest_firing.set(MonotonicTime::now() + delay);
        self.interval.set(milliseconds);
        self.platform_timer().restart(delay);
        self.active.set(true);
    }

    fn set_interval(&self, milliseconds: i32) {
        if self.interval.get() != milliseconds {
            self.restart(milliseconds);
        }
    }

    /// Claims a firing of the timer for a task to run. A repeating timer keeps to its schedule, so it can fire again
    /// before the task its last firing queued has run, and a firing posted before a restart can still arrive after it;
    /// neither queues a task. Running the task releases the claim.
    fn claim_firing(&self) -> bool {
        if self.has_queued_firing.get() {
            return false;
        }
        // NB: A firing that comes before the restarted schedule allows one was posted before the restart. Only a
        //     repeating timer drops it: it fires again anyway, while a single-shot timer whose one firing came early
        //     must still run.
        if self.repeating && MonotonicTime::now() < self.earliest_firing.get() {
            return false;
        }
        self.has_queued_firing.set(true);
        true
    }
}

trait TimerSteps {
    fn run_completion_step(self, vm: &Vm);
}

impl TimerSteps for TimerRef {
    /// Runs what the timer runs when it fires.
    fn run_completion_step(self, vm: &Vm) {
        let timers = self.timers;
        if timers.page_is_frozen() {
            // NB: The timer counts as one on the clock, so that realign_timers() starts it again as the page goes on.
            self.platform_timer().stop();
            self.active.set(true);
            timers
                .earliest_timer_deadline
                .set(timers.earliest_timer_deadline.get().min(self.deadline.get()));
            return;
        }
        // NB: The intensive tier paces chained timers by their wake-ups (see throttled_timer_delay()), so note when one
        //     runs while the document holds its timers back.
        if self.throttling_class.get() == TimerThrottlingClass::Chained && timers.document_state().throttled {
            timers
                .last_chained_timer_wake_up
                .set(Some(unsafe_shared_current_time()));
        }
        let completion_step = self.completion_step.borrow().clone();
        match completion_step {
            CompletionStep::QueueTimerTask { task, nesting_level } => {
                // NB: The spec arms a timer's next firing only once its task has run — so only a firing that timer
                //     claims queues one. Queueing the rest would run a burst of callbacks back to back, at a stale
                //     nesting level that keeps them from being clamped, and the burst grows the busier the event loop
                //     is.
                let Some(timer) = timers.timers.borrow().get(&task.id).copied() else {
                    return;
                };
                if !timer.claim_firing() {
                    return;
                }
                queue_a_timer_task(
                    vm,
                    timers.realm.global_object(),
                    nesting_level,
                    (timers, timer, task),
                    |vm, (timers, timer, task)| {
                        timer.has_queued_firing.set(false);
                        let settings = relevant_settings_object(timers.realm.global_object());
                        with_settings_prepared_to_run_a_callback(vm, &settings, || {
                            run_timer_task(vm, timers, &settings, task);
                        });
                    },
                );
            }
            CompletionStep::WaitPart { remaining, steps } => {
                timers.timers.borrow_mut(vm).remove(&self.key);
                if remaining > 0 {
                    timers.run_internal_timer(vm, self.key, remaining, steps);
                    return;
                }
                timers.internal_timer_ids.borrow_mut().remove(&self.key);
                steps.run(vm);
            }
        }
    }
}

fn platform_timer_fired(vm: &Vm, timer: TimerRef) {
    // NB: A single-shot platform timer stops as it fires.
    if !timer.repeating {
        timer.active.set(false);
    }
    timer.run_completion_step(vm);
}

/// Step 9 of the timer initialization steps: the task that the completion step queues a global task to run,
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
fn run_timer_task(vm: &Vm, timers: GlobalTimersRef, settings: &CppEnvironmentSettingsObject, task: TimerTaskRef) {
    let id = task.id;

    // FIXME: 1. Assert: uniqueHandle is a unique internal value, not null.

    // 2. If id does not exist in global's map of setTimeout and setInterval IDs, then abort these steps.
    if !timers.timers.borrow().contains_key(&id) {
        return;
    }

    // FIXME: 3. If global's map of setTimeout and setInterval IDs[id] does not equal uniqueHandle, then abort these steps.
    // FIXME: 4. Record timing info for timer handler given handler, global's relevant settings object, and repeat.

    match &task.handler {
        // 5. If handler is a Function, then invoke handler given arguments and "report", and with callback this value
        //    set to thisArg.
        TaskHandler::Function(callback) => {
            invoke_timer_handler(vm, timers.realm.global_object(), callback, task.arguments);
        }
        // 6. Otherwise:
        TaskHandler::String(source) => {
            // 1. Assert: handler is a string.

            // 2. Let settings object be global's relevant settings object.
            let settings_object = settings;

            // 3. Let fetch options be the default classic script fetch options.
            let mut options = ScriptFetchOptions::default();

            // 4. Let base URL be settings object's API base URL.
            let mut base_url = settings_object.api_base_url();

            // 5. If initiating script is not null, then:
            if let Some(initiating_script) = &task.initiating_script {
                // 1. Set fetch options to a script fetch options whose cryptographic nonce is initiating script's fetch
                //    options's cryptographic nonce, integrity metadata is the empty string, parser metadata is
                //    "not-parser-inserted", credentials mode is initiating script's fetch options's credentials mode,
                //    referrer policy is initiating script's fetch options's referrer policy, and fetch priority is
                //    "auto".
                let initiating_options = javascript_state_of(initiating_script.non_null()).fetch_options();
                options = ScriptFetchOptions {
                    cryptographic_nonce: initiating_options.cryptographic_nonce,
                    integrity_metadata: Utf16String::default(),
                    parser_metadata: ParserMetadata::NotParserInserted,
                    credentials_mode: initiating_options.credentials_mode,
                    referrer_policy: initiating_options.referrer_policy,
                    render_blocking: false,
                    fetch_priority: RequestPriority::Auto,
                };

                // 2. Set base URL to initiating script's base URL.
                base_url = base_url_of_script(initiating_script.non_null())
                    .expect("the initiating script of a timer has a base URL");

                // Spec Note: The effect of these steps ensures that the string compilation done by setTimeout() and
                //            setInterval() behaves equivalently to that done by eval(). That is, module script fetches
                //            via import() will behave the same in both contexts.
            }

            // 6. Let script be the result of creating a classic script given handler, settings object, base URL, and
            //    fetch options.
            // AD-HOC: The settings object of the realm of a wrapper world other than the main one is that of the
            //         principal realm, whose scripts are of the main world. The string of script of that world is
            //         a script of the realm of that world instead.
            let filename = match &task.initiating_script {
                Some(initiating_script) => script_filename(initiating_script.non_null()),
                None => Utf16String::from_utf8(base_url.as_str()),
            };
            let script = create_a_classic_script(
                vm,
                filename,
                source.clone(),
                settings_object,
                base_url,
                options,
                false,
                1,
                false,
                task.world_realm,
            );

            // 7. Run the classic script script.
            let _ = run_a_classic_script(vm, script.non_null(), false, None);
        }
    }

    // 7. If id does not exist in global's map of setTimeout and setInterval IDs, then abort these steps.
    if !timers.timers.borrow().contains_key(&id) {
        return;
    }

    // FIXME: 8. If global's map of setTimeout and setInterval IDs[id] does not equal uniqueHandle, then abort these steps.

    if task.repeat {
        // 9. If repeat is true, then perform the timer initialization steps again, given global, handler, timeout,
        //    arguments, true, and id.
        timers.initialize_timer(
            vm,
            task.handler.clone(),
            task.timeout,
            task.arguments,
            task.world_realm,
            true,
            Some(id),
        );
    } else {
        // 10. Otherwise, remove global's map of active timers[id].
        timers.timers.borrow_mut(vm).remove(&id);
    }
}

/// Step 5 of the task of the timer initialization steps: invokes the handler, a Function, given the arguments and
/// "report", and with callback this value set to thisArg.
fn invoke_timer_handler(
    vm: &Vm,
    global: Gc<Object>,
    callback: &CallbackFunction,
    arguments: Option<TimerArgumentsRef>,
) {
    // 2. Let thisArg be global if that is a WorkerGlobalScope object; otherwise let thisArg be the WindowProxy that
    //    corresponds to global.
    // NB: That is the this value of the global environment of the relevant realm of global. A handler of another world
    //     than the main one, such as that of a browser extension, gets the WindowProxy that script of its world sees,
    //     which is the this value of the global environment of its realm for global.
    let global_realm = global.shape().realm();
    let callback_realm = callback.callback_realm();
    let realm = if settings_object_of_realm(vm, callback_realm).realm() == global_realm {
        callback_realm
    } else {
        global_realm
    };
    let this_value = realm.global_environment().global_this_value();
    let values = arguments.as_ref().map_or(&[][..], |arguments| &arguments.values[..]);
    callback.invoke_and_report(vm, Value::from_object(this_value), values);
}

/// Clears the map of active timers of the global of the settings object, as its document is destroyed or its worker
/// closes.
pub(super) fn clear_map_of_active_timers(vm: &Vm, settings_object: &CppEnvironmentSettingsObject) {
    if let Some(timers) = timers_of_settings_object_if_any(vm, settings_object) {
        timers.clear_map_of_active_timers(vm);
    }
}

/// The page visibility change steps for the timers of the Window, as the visibility state of its associated Document
/// changes.
pub(super) fn document_visibility_state_changed(vm: &Vm, window: &CppWindow) {
    let timers = match timers_of_window_if_any(vm, window) {
        Some(timers) => timers,
        // NB: A document that hides starts its grace period whether or not it has used timers yet, so a Window that
        //     has none gets them as its document hides.
        None if document_state_of(window).hidden => timers_of(vm, window.realm().global_object()),
        None => return,
    };
    GlobalTimers::document_visibility_state_changed(timers, vm);
}

/// Re-arms the timers of the Window of the document as the document starts or stops playing audio, which a hidden
/// document that does keeps its timers for. The grace period keeps running either way.
pub(crate) fn document_audio_play_state_changed(vm: &Vm, document: &CppDocument) {
    realign_timers_of_document(vm, document);
}

/// Has the timers of the Window of the document that came due while its page was frozen fire, as the page goes on.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_page_of_document_resumed(document: &LentCppCell<cpp_class::Document>) {
    realign_timers_of_document(Vm::of_this_thread(), &CppDocument::from_lent(document));
}

fn realign_timers_of_document(vm: &Vm, document: &CppDocument) {
    let window = document
        .window()
        .filter(|window| window.associated_document().as_ptr() == document.as_ptr());
    if let Some(timers) = window.and_then(|window| timers_of_window_if_any(vm, &window)) {
        timers.realign_timers();
    }
}

/// Throttle chained timers of hidden pages.
#[derive(Clone, Copy, Trace)]
struct ThrottleChainedTimers {
    timers: GlobalTimersRef,
}

impl WaitingSteps for ThrottleChainedTimers {
    fn run(self, _: &Vm) {
        let Self { timers } = self;
        timers.chained_timers_intensively_throttled.set(true);
        timers.realign_timers();
    }
}

/// Run the completion steps of an active timer, https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#map-of-active-timers
#[derive(Clone, Copy, Trace)]
struct ActiveTimer {
    timer: TimerRef,
}

impl WaitingSteps for ActiveTimer {
    fn run(self, vm: &Vm) {
        platform_timer_fired(vm, self.timer);
    }
}

#[cfg_attr(
    ladybird_gc_lints,
    expect(
        gc_container_on_stack,
        reason = "nothing is collected while a page is saved or loaded"
    )
)]
impl Timer {
    fn saved(&self, now: f64) -> Option<SavedTimer> {
        let completion_step = self.completion_step.borrow();
        let CompletionStep::QueueTimerTask { task, nesting_level } = &*completion_step else {
            return None;
        };
        Some(SavedTimer {
            id: task.id,
            handler: task.handler.clone(),
            arguments: task.arguments.map(|arguments| arguments.values.to_vec()),
            timeout: task.timeout,
            repeat: task.repeat,
            initiating_script: task.initiating_script.clone().map(ReferenceToClassicScript),
            nesting_level: *nesting_level,
            milliseconds_left: self.deadline.get() - now,
        })
    }
}

#[cfg_attr(
    ladybird_gc_lints,
    expect(
        gc_container_on_stack,
        reason = "nothing is collected while a page is saved or loaded"
    )
)]
impl GlobalTimers {
    /// The timers of setTimeout() and setInterval() for the file of a page.
    pub(crate) fn saved_timers(&self) -> Vec<SavedTimer> {
        let now = unsafe_shared_current_time();
        let mut timers: Vec<_> = self
            .timers
            .borrow()
            .values()
            .filter_map(|timer| timer.saved(now))
            .collect();
        timers.sort_unstable_by_key(|timer| timer.id);
        timers
    }

    /// Has the timers of a loaded page wait for as long as was left when the page was saved.
    pub(crate) fn restore_timers(this: GlobalTimersRef, vm: &Vm, timers: Vec<SavedTimer>) -> Result<(), Refusal> {
        let now = unsafe_shared_current_time();
        for timer in timers {
            let can_be_there = timer.id > 0
                && timer.timeout >= 0
                && timer.nesting_level > 0
                && timer.milliseconds_left.is_finite()
                && !this.timers.borrow().contains_key(&timer.id);
            if !can_be_there {
                return Err(Refusal::damaged("no page has a timer like that"));
            }
            let arguments = timer.arguments.map(|values| TimerArguments::create(vm, &values));
            let task = TIMER_TASK_CLASS.allocate(vm, |_| TimerTask {
                handler: timer.handler,
                timeout: timer.timeout,
                arguments,
                world_realm: None,
                repeat: timer.repeat,
                id: timer.id,
                initiating_script: timer.initiating_script.map(|ReferenceToClassicScript(script)| script),
            });
            let deadline = now + timer.milliseconds_left;
            let restored = Timer::create(
                vm,
                this,
                timer.id,
                timer.timeout,
                CompletionStep::QueueTimerTask {
                    task,
                    nesting_level: timer.nesting_level,
                },
                timer.repeat,
                TimerThrottlingClass::of_new_timer(timer.nesting_level - 1, timer.timeout),
                deadline,
            );
            restored.active.set(true);
            this.timers.borrow_mut(vm).insert(timer.id, restored);
            this.earliest_timer_deadline
                .set(this.earliest_timer_deadline.get().min(deadline));
        }
        // NB: This starts them in the order of their deadlines, which those have that came due while the page was
        //     frozen.
        this.realign_timers();
        Ok(())
    }
}
