/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The microtask queue of the event loop of an agent, https://html.spec.whatwg.org/multipage/webappapis.html#microtask-queue,
//! queueing a microtask, performing a microtask checkpoint, and the host hooks of the JavaScript specification for
//! promise jobs, https://html.spec.whatwg.org/multipage/webappapis.html#integration-with-the-javascript-job-queue.
//! The rest of the event loop stays in C++, whose callers reach these algorithms through the exports at the end of the
//! module.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;

use libjs_rust::api::{
    AgentRecord, CellHeader, EmbedderCell, EmbedderClass, EmbedderValue, ForeignCellSlot, FunctionObject, Gc,
    JobCallback, Object, OwnedExecutionContext, PromiseJob, Realm, RecordedCell, ScriptOrModule, ThrowCompletionOr,
    Trace, Value, Vm, call,
};
use libsnapshot_rust::SnapshotInParts;
use libweb_rust::bindings_hooks::MicrotaskHooks;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::realm_data::{host_realm_may_see_frames_of_realm, realm_data};
use crate::bindings::world::{on_main_thread, run_in_world_of_realm};
use crate::dom::mutation_observer::notify_mutation_observers;
use crate::html::async_wait_hooks::install_async_wait_hooks;
use crate::html::diagnostic_hooks::install_diagnostic_hooks;
use crate::html::environments::{
    agent_data, clean_up_after_running_a_callback, clean_up_after_running_script, incumbent_settings_object,
    prepare_to_run_a_callback, prepare_to_run_script, run_in_realm_of_world, set_up_agent_data,
};
use crate::html::exception_reporting::{OmitError, report_an_exception};
use crate::html::finalization_registry_cleanup::host_enqueue_finalization_registry_cleanup_job;
use crate::html::frozen_pages::realm_holds_microtasks;
use crate::html::host_hooks::{
    host_ensure_can_add_private_element, host_ensure_can_compile_strings, host_get_code_for_eval,
};
use crate::html::import_meta::{host_get_import_meta_properties, host_get_supported_import_attributes};
use crate::html::module_loading::host_load_imported_module;
use crate::html::promise_rejection_tracking::host_promise_rejection_tracker;
use crate::indexed_db::internal::algorithms::cleanup_indexed_database_transactions;
use crate::snapshot::job_callbacks::SavedJobCallback;
use crate::web_assembly::memory::{host_grow_shared_array_buffer, host_resize_array_buffer};

unsafe extern "C" {
    /// Runs the steps of a microtask that C++ queued, a GC::Function<void()>, in the decoded SVG document if it is not
    /// null, as a task runs its steps.
    fn web_html_run_microtask_steps(steps: *mut c_void, decoded_svg_document: *mut c_void);

    /// Step 4 of performing a microtask checkpoint: notifies about rejected promises given the global object of every
    /// environment settings object whose responsible event loop is the event loop.
    fn web_html_notify_about_rejected_promises(event_loop: *mut c_void);

    /// Flushes the rendering stats that the stats log keeps pending.
    fn web_html_flush_rendering_pending();

    /// The responsible document of the settings object if it is a decoded SVG document, and otherwise null.
    fn web_html_decoded_svg_responsible_document(settings_object: *mut c_void) -> *mut c_void;
}

/// What the microtask checkpoint reads and writes of the C++ event loop, HTML::MicrotaskCheckpointState, which shares
/// this layout.
#[repr(C)]
pub(crate) struct MicrotaskCheckpointState {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#performing-a-microtask-checkpoint
    performing_a_microtask_checkpoint: Cell<bool>,
    has_rejected_promises_to_notify_about: Cell<bool>,
    running_a_microtask: Cell<bool>,
    flushes_rendering_stats: Cell<bool>,
    execution_pause_depth: Cell<u32>,
    microtask_checkpoint_deferrals: Cell<u32>,
    script_forbidden_depth: Cell<u32>,
    microtasks_run: Cell<u64>,
    microtask_queue_size: Cell<u64>,
    microtasks_run_when_task_started: Cell<u64>,
    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-nesting-level
    timer_nesting_level: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#currently-running-task
    has_currently_running_task: Cell<bool>,
}

const _: () = assert!(size_of::<MicrotaskCheckpointState>() == 48);

/// A microtask, https://html.spec.whatwg.org/multipage/webappapis.html#microtask, by what its steps are.
#[derive(Trace)]
pub(crate) enum Microtask {
    PromiseJob(PromiseJobMicrotask),
    Callback(CallbackMicrotask),
    Steps(StepsMicrotask),
    CppSteps(CppStepsMicrotask),
    /// https://dom.spec.whatwg.org/#notify-mutation-observers
    NotifyMutationObservers,
}

impl Microtask {
    /// Whether the microtask runs script of a page that is frozen.
    fn waits_for_frozen_page(&self, vm: &Vm) -> bool {
        let realm = match self {
            Self::PromiseJob(job) => job.realm,
            Self::Callback(microtask) => microtask.callback.associated_realm(),
            Self::Steps(microtask) => microtask.realm,
            // NB: The steps of C++ code load images, which runs no script, or run the reactions of custom elements that
            //     something other than script changed, such as editing, which waits as well. The step that notifies the
            //     mutation observers passes over those of frozen pages itself.
            Self::CppSteps(_) | Self::NotifyMutationObservers => return false,
        };
        realm_holds_microtasks(vm, realm)
    }
}

/// The steps that HostEnqueuePromiseJob queues a microtask to perform.
#[derive(Trace)]
pub(crate) struct PromiseJobMicrotask {
    job: PromiseJob,
    /// The realm whose settings object is the job settings.
    realm: Gc<Realm>,
    /// The realm whose global object an exception of the job is reported for.
    reporting_realm: Gc<Realm>,
    script_or_module: ScriptOrModule,
    decoded_svg_document: Option<CppCell>,
}

/// The steps that queueMicrotask() queues a microtask to perform: invoking the callback with « » and "report".
#[derive(Trace)]
pub(crate) struct CallbackMicrotask {
    callback: CallbackFunction,
    decoded_svg_document: Option<CppCell>,
}

/// Steps of Rust code, a function that runs them, which run in the realm as callbacks do.
#[derive(Trace)]
pub(crate) struct StepsMicrotask {
    realm: Gc<Realm>,
    steps: Gc<Object>,
}

/// Steps of C++ code, a GC::Function<void()>.
#[derive(Trace)]
pub(crate) struct CppStepsMicrotask {
    steps: CppCell,
    decoded_svg_document: Option<CppCell>,
}

/// What the agent keeps of its event loop for the microtask queue.
pub(crate) struct EventLoopOfAgent {
    pub(crate) event_loop: CppCell,
    pub(crate) checkpoint_state: NonNull<MicrotaskCheckpointState>,
}

impl EventLoopOfAgent {
    fn checkpoint_state(&self) -> &MicrotaskCheckpointState {
        // SAFETY: The event loop keeps its state for as long as it lives, which the agent keeps it alive for, and only
        //         the agent's thread uses it.
        unsafe { self.checkpoint_state.as_ref() }
    }
}

// SAFETY: Visits the event loop. The state is a part of it.
unsafe impl Trace for EventLoopOfAgent {
    fn trace<'c>(&'c self, visitor: &mut libjs_rust::api::Visitor<'c>) {
        self.event_loop.trace(visitor);
    }
}

/// The responsible document of the realm's settings object if it is a decoded SVG document, which the microtasks that
/// script queues run in. Only the realm of a window of a decoded SVG image has one, which LibWeb is asked about once
/// per realm.
fn decoded_svg_document_of_realm(vm: &Vm, realm: Gc<Realm>) -> Option<CppCell> {
    let data = realm_data(vm, realm);
    if data.has_no_decoded_svg_documents.get() {
        return None;
    }
    let settings_object = settings_object_of_realm(vm, realm);
    // SAFETY: The settings object is live, and LibWeb returns its live responsible document or null.
    let document = unsafe { web_html_decoded_svg_responsible_document(settings_object.as_ptr()) };
    if document.is_null() {
        data.has_no_decoded_svg_documents.set(true);
        return None;
    }
    // SAFETY: As above.
    Some(unsafe { CppCell::from_raw(document) })
}

/// Has the next microtask checkpoint notify about rejected promises, after a promise was rejected without a handler.
pub(crate) fn did_reject_promise_without_handler(vm: &Vm) {
    let data = agent_data(vm);
    data.event_loop()
        .checkpoint_state()
        .has_rejected_promises_to_notify_about
        .set(true);
}

/// Runs the steps in the decoded SVG document if there is one, as a task with that document does.
pub(crate) fn run_in_decoded_svg_document(vm: &Vm, decoded_svg_document: Option<&CppCell>, steps: impl FnOnce()) {
    match decoded_svg_document {
        // SAFETY: The document is live.
        Some(document) => unsafe {
            libweb_rust::run_in_decoded_svg_document(on_main_thread(vm), document.non_null(), steps);
        },
        None => steps(),
    }
}

/// Enqueues the microtask on the microtask queue of the surrounding agent's event loop.
// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-microtask
fn queue_a_microtask(vm: &Vm, microtask: Microtask) {
    let data = agent_data(vm);
    let event_loop = data.event_loop();

    // 1. If event loop was not given, set event loop to the implied event loop.
    // FIXME: 2. If document was not given, set document to the implied document.
    // 3. Let microtask be a new task.
    // 4. Set microtask's steps to steps.
    // 5. Set microtask's source to the microtask task source.
    // 6. Set microtask's document to document.
    // FIXME: 7. Set microtask's script evaluation environment settings object set to an empty set.

    // 8. Enqueue microtask on event loop's microtask queue.
    data.microtask_queue.push_back(microtask);
    let state = event_loop.checkpoint_state();
    state.microtask_queue_size.set(state.microtask_queue_size.get() + 1);
}

/// Queues a microtask that calls the function in the realm, as a callback runs, which is how Rust code queues steps.
pub(crate) fn queue_a_microtask_to_call(vm: &Vm, realm: Gc<Realm>, steps: Gc<Object>) {
    queue_a_microtask(vm, Microtask::Steps(StepsMicrotask { realm, steps }));
}

/// Queues a microtask to notify mutation observers,
/// https://dom.spec.whatwg.org/#queue-a-mutation-observer-compound-microtask
pub(crate) fn queue_a_microtask_to_notify_mutation_observers(vm: &Vm) {
    queue_a_microtask(vm, Microtask::NotifyMutationObservers);
}

/// Puts the microtasks that were set aside for frozen pages back in front of those queued since.
pub(super) fn queue_held_microtasks(vm: &Vm) {
    let data = agent_data(vm);
    let mut held_microtasks = data.frozen_pages.held_microtasks.borrow_mut(vm);
    let mut microtask_queue = data.microtask_queue.borrow_mut(vm);
    let size = &data.event_loop().checkpoint_state().microtask_queue_size;
    while let Some(microtask) = held_microtasks.pop_back() {
        microtask_queue.push_front(microtask);
        size.set(size.get() + 1);
    }
}

/// The queueMicrotask(callback) method steps, given the realm of the global object that it is called on,
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-queuemicrotask
pub(crate) fn queue_microtask(vm: &Vm, global_realm: Gc<Realm>, callback: CallbackFunction) {
    // The queueMicrotask(callback) method must queue a microtask to invoke callback with « » and "report".
    // NB: The microtask's document is the global's associated Document if it is a Window, which only matters for a
    //     decoded SVG document.
    let decoded_svg_document = decoded_svg_document_of_realm(vm, global_realm);
    queue_a_microtask(
        vm,
        Microtask::Callback(CallbackMicrotask {
            callback,
            decoded_svg_document,
        }),
    );
}

fn run_microtask(vm: &Vm, microtask: Microtask) {
    match microtask {
        Microtask::PromiseJob(job) => {
            run_in_decoded_svg_document(vm, job.decoded_svg_document.as_ref(), || run_promise_job(vm, &job));
        }
        Microtask::Callback(microtask) => {
            run_in_decoded_svg_document(vm, microtask.decoded_svg_document.as_ref(), || {
                microtask.callback.invoke_and_report(vm, (), ());
            });
        }
        Microtask::Steps(microtask) => {
            // NB: The steps run with a temporary execution context of the realm, with callbacks enabled.
            let settings = settings_object_of_realm(vm, microtask.realm);
            prepare_to_run_script(vm, &settings);
            prepare_to_run_a_callback(vm, &settings);
            // NB: The steps cannot fail, but they can run into the abort of the script that they call.
            let result = call(vm, Value::from_object(microtask.steps), Value::UNDEFINED, &[]);
            assert!(result.is_ok() || vm.interrupt_requested());
            clean_up_after_running_a_callback(vm, &settings);
            clean_up_after_running_script(vm, &settings);
        }
        Microtask::CppSteps(microtask) => {
            let document = microtask
                .decoded_svg_document
                .as_ref()
                .map_or(core::ptr::null_mut(), CppCell::as_ptr);
            // SAFETY: The steps and the document are live.
            unsafe { web_html_run_microtask_steps(microtask.steps.as_ptr(), document) };
        }
        Microtask::NotifyMutationObservers => notify_mutation_observers(vm),
    }
}

/// The steps that HostEnqueuePromiseJob queues a microtask to perform.
// https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuepromisejob
fn run_promise_job(vm: &Vm, job: &PromiseJobMicrotask) {
    let job_settings = settings_object_of_realm(vm, job.realm);

    // 1. If job settings is not null, then prepare to run script with job settings.
    prepare_to_run_script(vm, &job_settings);

    // IMPLEMENTATION DEFINED: Additionally to preparing to run a script, we also prepare to run a callback here. This
    //                         matches WebIDL's callback invocation, and prevents a crash in host_make_job_callback()
    //                         when getting the incumbent settings object.
    prepare_to_run_a_callback(vm, &job_settings);

    // 2. Let result be job().
    let result = run_in_realm_of_world(vm, job.realm, &job_settings, || job.job.run(vm));

    // 3. If job settings is not null, then clean up after running script with job settings.
    // IMPLEMENTATION DEFINED: See comment above, we need to clean up the non-standard prepare_to_run_callback() call.
    clean_up_after_running_a_callback(vm, &job_settings);

    clean_up_after_running_script(vm, &job_settings);

    // 4. If result is an abrupt completion, then report the exception given by result.[[Value]].
    if let Err(error) = result {
        // NB: The script is not the running script anymore, so it is passed on for its muted errors.
        let script = match job.script_or_module {
            ScriptOrModule::Script(record) => record.host_defined(),
            ScriptOrModule::Module(record) => record.host_defined(),
            ScriptOrModule::Empty => None,
        };
        report_an_exception(
            vm,
            job.reporting_realm.global_object(),
            error.value(),
            None,
            OmitError::No,
            script,
        );
    }
}

/// Runs the steps where LibWeb forbids script, so that the process stops if one of them runs any.
pub(crate) fn while_script_is_forbidden<R>(steps: impl FnOnce() -> R) -> R {
    with_checkpoint_state(|state| enter(&state.script_forbidden_depth));
    let result = steps();
    with_checkpoint_state(|state| leave(&state.script_forbidden_depth));
    result
}

/// How many microtasks of any page wait to run, also those of frozen pages.
pub(crate) fn number_of_microtasks(vm: &Vm) -> usize {
    let data = agent_data(vm);
    data.microtask_queue.borrow().len() + data.frozen_pages.held_microtasks.borrow().len()
}

/// Stops the process if a script or a callback starts where LibWeb forbids script, as style does.
pub(crate) fn verify_script_is_allowed(vm: &Vm) {
    let data = agent_data(vm);
    let state = data.event_loop().checkpoint_state();
    assert_eq!(
        state.script_forbidden_depth.get(),
        0,
        "script runs where script is forbidden"
    );
}

// https://html.spec.whatwg.org/multipage/webappapis.html#perform-a-microtask-checkpoint
pub(crate) fn perform_a_microtask_checkpoint(vm: &Vm) {
    let data = agent_data(vm);
    let event_loop = data.event_loop();
    let state = event_loop.checkpoint_state();

    if state.execution_pause_depth.get() > 0 {
        return;
    }

    // NB: The checkpoint at the end of the task, or of taking finished frames in between tasks, takes what is queued
    //     meanwhile.
    if state.microtask_checkpoint_deferrals.get() > 0 || state.script_forbidden_depth.get() > 0 {
        return;
    }

    // 1. If the event loop's performing a microtask checkpoint is true, then return.
    if state.performing_a_microtask_checkpoint.get() {
        return;
    }

    // NB: This assertion is per requirement 9.5 of the ECMA-262 spec, see: https://tc39.es/ecma262/#sec-jobs
    // > At some future point in time, when there is no running context in the agent for which the job is scheduled and
    // > that agent's execution context stack is empty...
    assert_eq!(vm.execution_context_stack_size(), 0);
    assert!(vm.running_execution_context().is_none());

    // 2. Set the event loop's performing a microtask checkpoint to true.
    state.performing_a_microtask_checkpoint.set(true);

    // 3. While the event loop's microtask queue is not empty:
    // AD-HOC: The script these would run was aborted, and nothing in the agent runs anymore.
    while !vm.interrupt_requested() {
        // 1. Let oldestMicrotask be the result of dequeuing from the event loop's microtask queue.
        let Some(oldest_microtask) = data.microtask_queue.pop_front() else {
            break;
        };
        state.microtask_queue_size.set(state.microtask_queue_size.get() - 1);

        if oldest_microtask.waits_for_frozen_page(vm) {
            data.frozen_pages.hold(vm, oldest_microtask);
            continue;
        }

        // 2. Set the event loop's currently running task to oldestMicrotask.
        // NB: C++ finds the id of the microtask, and its timer nesting level, from the state.
        state.running_a_microtask.set(true);
        state.microtasks_run.set(state.microtasks_run.get() + 1);

        // 3. Run oldestMicrotask.
        run_microtask(vm, oldest_microtask);

        // 4. Set the event loop's currently running task back to null.
        state.running_a_microtask.set(false);
    }

    // 4. For each environment settings object settingsObject whose responsible event loop is this event loop, notify
    //    about rejected promises given settingsObject's global object.
    // OPTIMIZATION: This runs for every callback, and only a promise rejected since the last time gives it anything to
    //               do.
    if state.has_rejected_promises_to_notify_about.replace(false) {
        // SAFETY: The event loop is live.
        unsafe { web_html_notify_about_rejected_promises(event_loop.event_loop.as_ptr()) };
    }

    // 5. Cleanup Indexed Database transactions.
    cleanup_indexed_database_transactions(vm);

    // 6. Perform ClearKeptObjects().
    vm.clear_kept_objects();

    // 7. Set the event loop's performing a microtask checkpoint to false.
    state.performing_a_microtask_checkpoint.set(false);

    if state.flushes_rendering_stats.get() {
        // SAFETY: Called on the thread of the event loop.
        unsafe { web_html_flush_rendering_pending() };
    }

    // FIXME: 8. Record timing info for microtask checkpoint.
}

/// HostEnqueuePromiseJob(job, realm), https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuepromisejob
fn host_enqueue_promise_job(vm: &Vm, job: PromiseJob, realm: Option<Gc<Realm>>) {
    // AD-HOC: ECMA-262 requires the script or module that is active now to be the active one of the job too. But HTML's
    //         HostEnqueuePromiseJob doesn't do that: A job's callback only gets the script that was active when
    //         HostMakeJobCallback made it. So, this only picks the realm, and mutes the errors of an exception.
    let script_or_module = vm.get_active_script_or_module();

    let active_script_realm = active_script_realm(script_or_module);

    // 1. If realm is not null, then let job settings be the settings object for realm. Otherwise, let job settings be
    //    null.
    // NB: The microtask finds the settings object for the realm when it runs.
    // AD-HOC: The spec leaves a job with a null realm without job settings, since no author code would run. But such a
    //         job can still run a getter for "then" or a resolving function of a Promise subclass. So, it gets the
    //         realm of the active script, or the current realm if there is none.
    let explicit_or_current_realm = realm.or_else(|| vm.current_realm());
    let realm = realm
        .or(active_script_realm)
        .or(explicit_or_current_realm)
        .expect("a promise job is enqueued in a realm");

    // AD-HOC: The spec leaves open which global object an exception of a job with a null realm is reported for, so it is
    //         that of the current realm. See: https://github.com/whatwg/html/issues/10526
    let reporting_realm = explicit_or_current_realm.unwrap_or(realm);

    // 2. Queue a microtask to perform the following steps:
    // This instance of "queue a microtask" uses the "implied document". The best fit for "implied document" here is
    // "If the task is being queued by or for a script, then return the script's settings object's responsible
    // document." Do note that "implied document" from the spec is handwavy and the spec authors are trying to get rid
    // of it: https://github.com/whatwg/html/issues/4980
    // NB: A script's settings object is the settings object of its record's realm.
    let decoded_svg_document =
        active_script_realm.and_then(|script_realm| decoded_svg_document_of_realm(vm, script_realm));
    queue_a_microtask(
        vm,
        Microtask::PromiseJob(PromiseJobMicrotask {
            job,
            realm,
            reporting_realm,
            script_or_module,
            decoded_svg_document,
        }),
    );
}

/// Whether the microtask queue of the surrounding agent's event loop is empty, which an async function asks before it
/// resumes right after an await.
fn host_promise_job_queue_is_empty(vm: &Vm) -> bool {
    let data = agent_data(vm);
    // NB: An async function of a frozen page comes after what waits for that page.
    data.microtask_queue.borrow().is_empty() && data.frozen_pages.held_microtasks.borrow().is_empty()
}

/// The realm of the active script, https://html.spec.whatwg.org/multipage/webappapis.html#active-script, given
/// GetActiveScriptOrModule(), which is that of its settings object, or None if there is no active script.
fn active_script_realm(record: ScriptOrModule) -> Option<Gc<Realm>> {
    // 1. Let record be GetActiveScriptOrModule().
    // 2. If record is null, return null.
    // 3. Return record.[[HostDefined]].
    match record {
        ScriptOrModule::Empty => None,
        ScriptOrModule::Script(script) => script.host_defined().map(|_| script.realm()),
        ScriptOrModule::Module(module) => module.host_defined().map(|_| module.realm()),
    }
}

/// The active script, https://html.spec.whatwg.org/multipage/webappapis.html#active-script, as the cell of its
/// HTML::Script, or None if there is none.
pub(crate) fn active_script(vm: &Vm) -> Option<NonNull<c_void>> {
    // 1. Let record be GetActiveScriptOrModule().
    let record = vm.get_active_script_or_module();
    // 2. If record is null, return null.
    // 3. Return record.[[HostDefined]].
    match record {
        ScriptOrModule::Empty => None,
        ScriptOrModule::Script(script) => script.host_defined(),
        ScriptOrModule::Module(module) => module.host_defined(),
    }
}

/// The timer nesting level of the surrounding agent's event loop's currently running task, or 0 if it has none,
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-nesting-level
pub(crate) fn timer_nesting_level_of_currently_running_task(vm: &Vm) -> u32 {
    let data = agent_data(vm);
    let state = data.event_loop().checkpoint_state();
    // AD-HOC: The spec gives a microtask no timer nesting level, so a timer it schedules starts over at 0 — even in the
    //         checkpoint that ends a deeply-nested timer callback. A page that re-arms a 0ms timer from a promise
    //         reaction then never reaches the 4ms clamp, and spins. Instead, a microtask carries the nesting level of
    //         the task whose checkpoint runs it, just as the timer callback itself would have.
    if state.running_a_microtask.get() {
        return state.timer_nesting_level.get();
    }
    if state.has_currently_running_task.get()
        && state.microtasks_run_when_task_started.get() == state.microtasks_run.get()
    {
        return state.timer_nesting_level.get();
    }
    0
}

/// The [[HostDefined]] field of a JobCallback Record that HostMakeJobCallback makes.
#[derive(Trace, SnapshotInParts)]
pub(crate) struct JobCallbackHostDefined {
    /// [[IncumbentSettings]]
    #[snapshot(made_again = "the page has only one window")]
    incumbent_settings: CppEnvironmentSettingsObject,
    /// The script or module of [[ActiveScriptContext]], or Empty if that is null. The execution context itself is only
    /// made when the callback is called, since most of these callbacks outlive it by far.
    #[snapshot(in_part = SavedJobCallback::active_script)]
    active_script_or_module: RecordedCell<ScriptOrModule>,
}

static JOB_CALLBACK_HOST_DEFINED_CLASS: EmbedderClass<JobCallbackHostDefined> =
    EmbedderClass::new("JobCallbackHostDefined");

impl EmbedderValue for JobCallbackHostDefined {
    const CLASS: &'static EmbedderClass<Self> = &JOB_CALLBACK_HOST_DEFINED_CLASS;
}

impl JobCallbackHostDefined {
    pub(crate) fn create(
        vm: &Vm,
        incumbent_settings: CppEnvironmentSettingsObject,
        active_script_or_module: ScriptOrModule,
    ) -> Gc<EmbedderCell<Self>> {
        JOB_CALLBACK_HOST_DEFINED_CLASS.allocate(vm, |_| Self {
            incumbent_settings,
            active_script_or_module: RecordedCell::new(active_script_or_module),
        })
    }

    pub(crate) fn incumbent_settings(&self) -> &CppEnvironmentSettingsObject {
        &self.incumbent_settings
    }

    pub(crate) fn active_script_or_module(&self) -> ScriptOrModule {
        self.active_script_or_module.get()
    }

    /// For the callback of a loaded page, which was made before its script was there.
    pub(crate) fn restore_active_script_or_module(&self, active_script_or_module: ScriptOrModule) {
        self.active_script_or_module.set(active_script_or_module);
    }
}

pub(crate) fn host_defined_of_job_callback(cell: Gc<CellHeader>) -> Option<Gc<EmbedderCell<JobCallbackHostDefined>>> {
    // SAFETY: The cell is live.
    unsafe { JOB_CALLBACK_HOST_DEFINED_CLASS.downcast(cell.as_non_null().cast()) }
}

/// HostMakeJobCallback(callable), https://html.spec.whatwg.org/multipage/webappapis.html#hostmakejobcallback
fn host_make_job_callback(vm: &Vm, callable: Gc<FunctionObject>) -> Gc<JobCallback> {
    // 1. Let incumbent settings be the incumbent settings object.
    let incumbent_settings = incumbent_settings_object(vm);

    // 2. Let active script be the active script.
    let record = vm.get_active_script_or_module();

    // 3. Let script execution context be null.
    // 4. If active script is not null, set script execution context to a new JavaScript execution context, with its
    //    Function field set to null, its Realm field set to active script's settings object's realm, and its
    //    ScriptOrModule set to active script's record.
    // NB: We keep the ScriptOrModule field of the execution context, which host_call_job_callback() makes.
    let active_script_or_module = match active_script_realm(record) {
        Some(_) => record,
        None => ScriptOrModule::Empty,
    };

    // 5. Return the JobCallback Record { [[Callback]]: callable, [[HostDefined]]: { [[IncumbentSettings]]: incumbent
    //    settings, [[ActiveScriptContext]]: script execution context } }.
    let host_defined = JobCallbackHostDefined::create(vm, incumbent_settings, active_script_or_module);
    let custom_data = ForeignCellSlot::empty();
    // SAFETY: The host defined data is a live cell of the heap.
    unsafe { custom_data.set(Some(host_defined.as_non_null().cast())) };
    JobCallback::create(vm, callable, custom_data)
}

/// HostCallJobCallback(callback, V, argumentsList), https://html.spec.whatwg.org/multipage/webappapis.html#hostcalljobcallback
fn host_call_job_callback(
    vm: &Vm,
    callback: Gc<JobCallback>,
    this_value: Value,
    arguments_list: &[Value],
) -> ThrowCompletionOr<Value> {
    let custom_data = callback
        .custom_data()
        .expect("HostMakeJobCallback gives a callback host defined data");
    // SAFETY: Only HostMakeJobCallback makes the job callbacks, whose custom data is a live JobCallbackHostDefined.
    let host_defined = unsafe { JOB_CALLBACK_HOST_DEFINED_CLASS.downcast(custom_data) }
        .expect("the host defined data of a job callback is a JobCallbackHostDefined");

    // 1. Let incumbent settings be callback.[[HostDefined]].[[IncumbentSettings]].
    let incumbent_settings = &host_defined.incumbent_settings;

    // 2. Let script execution context be callback.[[HostDefined]].[[ActiveScriptContext]].
    let active_script_or_module = host_defined.active_script_or_module();
    let script_execution_context = active_script_realm(active_script_or_module).map(|realm| {
        let context = OwnedExecutionContext::create(0, 0, 0);
        context.set_realm(Some(realm));
        context.set_script_or_module(active_script_or_module);
        context
    });

    // 3. Prepare to run a callback with incumbent settings.
    prepare_to_run_a_callback(vm, incumbent_settings);

    // 4. If script execution context is not null, then push script execution context onto the JavaScript execution
    //    context stack.
    if let Some(context) = &script_execution_context {
        vm.push_execution_context(context.as_non_null());
    }

    // 5. Let result be Call(callback.[[Callback]], V, argumentsList).
    let function = callback.callback().upcast::<Object>();
    let result = run_in_world_of_realm(vm, function.shape().realm(), || {
        call(vm, Value::from_object(function), this_value, arguments_list)
    });

    // 6. If script execution context is not null, then pop script execution context from the JavaScript execution
    //    context stack.
    if let Some(context) = &script_execution_context {
        assert_eq!(vm.running_execution_context(), Some(context.as_non_null()));
        vm.pop_execution_context();
    }

    // 7. Clean up after running a callback with incumbent settings.
    clean_up_after_running_a_callback(vm, incumbent_settings);

    // 8. Return result.
    result
}

/// Sets the agent up with its event loop and [[CanBlock]], and has its VM call the host hooks of this module and of
/// import_meta, for C++. With a weak reference to the event loop of the agent's thread, which the hooks then own, the
/// VM schedules its asynchronous atomic waits on it as well.
///
/// # Safety
///
/// `async_wait_event_loop` must be null or the reference that install_async_wait_hooks() takes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_initialize_agent(
    event_loop: &LentCppCell<cpp_class::EventLoop>,
    checkpoint_state: NonNull<MicrotaskCheckpointState>,
    async_wait_event_loop: Option<NonNull<c_void>>,
    can_block: bool,
) {
    let vm = event_loop.vm();
    vm.set_agent(AgentRecord { can_block });
    set_up_agent_data(
        vm,
        EventLoopOfAgent {
            event_loop: CppCell::from_lent(event_loop),
            checkpoint_state,
        },
    );
    vm.set_host_enqueue_promise_job(host_enqueue_promise_job);
    // NB: The microtask checkpoint does.
    vm.set_embedder_clears_kept_objects();
    vm.set_host_promise_job_queue_is_empty(|vm, _| host_promise_job_queue_is_empty(vm));
    vm.set_host_make_job_callback(host_make_job_callback);
    vm.set_host_call_job_callback(host_call_job_callback);
    vm.set_host_promise_rejection_tracker(host_promise_rejection_tracker);
    vm.set_host_get_import_meta_properties(host_get_import_meta_properties);
    vm.set_host_get_supported_import_attributes(host_get_supported_import_attributes);
    vm.set_host_enqueue_finalization_registry_cleanup_job(host_enqueue_finalization_registry_cleanup_job);
    vm.set_host_load_imported_module(host_load_imported_module);
    vm.set_host_ensure_can_add_private_element(host_ensure_can_add_private_element);
    vm.set_host_ensure_can_compile_strings(host_ensure_can_compile_strings);
    vm.set_host_get_code_for_eval(host_get_code_for_eval);
    vm.set_host_resize_array_buffer(host_resize_array_buffer);
    vm.set_host_grow_shared_array_buffer(host_grow_shared_array_buffer);
    vm.set_host_console_will_print(crate::webdriver::bidi::console_steps);
    vm.set_host_realm_may_see_frames_of_realm(Some(host_realm_may_see_frames_of_realm));
    install_diagnostic_hooks(vm);
    #[cfg(web_idl_bindings)]
    crate::bindings::interface::install_direct_indexed_getter(vm);
    #[cfg(web_idl_bindings)]
    crate::bindings::host_member::install_host_members(vm);
    if let Some(async_wait_event_loop) = async_wait_event_loop {
        // SAFETY: Guaranteed by the caller.
        unsafe { install_async_wait_hooks(vm, async_wait_event_loop) };
    }
}

/// Queues a microtask whose steps are the GC::Function<void()>, with the document if it is a decoded SVG document, for
/// C++. https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-microtask
#[unsafe(no_mangle)]
pub extern "C" fn web_html_queue_a_microtask(
    steps: &LentCppCell<cpp_class::Cell>,
    decoded_svg_document: Option<&LentCppCell<cpp_class::Document>>,
) {
    let vm = Vm::of_this_thread();
    queue_a_microtask(
        vm,
        Microtask::CppSteps(CppStepsMicrotask {
            steps: CppCell::from_lent(steps),
            decoded_svg_document: decoded_svg_document.map(CppCell::from_lent),
        }),
    );
}

pub(crate) const HOOKS: MicrotaskHooks = MicrotaskHooks {
    perform_a_checkpoint: ScriptHook::new(|| perform_a_microtask_checkpoint(Vm::of_this_thread())),
    perform_a_checkpoint_if_no_script_runs: ScriptHook::new(|| {
        let vm = Vm::of_this_thread();
        if vm.execution_context_stack_size() == 0 {
            perform_a_microtask_checkpoint(vm);
        }
    }),
    perform_a_checkpoint_outside_of_script: ScriptHook::new(|| {
        let vm = Vm::of_this_thread();
        // OPTIMIZATION: Mostly, there is nothing to run.
        if agent_data(vm)
            .event_loop()
            .checkpoint_state()
            .microtask_queue_size
            .get()
            == 0
        {
            return;
        }
        vm.save_execution_context_stack();
        vm.clear_execution_context_stack();
        perform_a_microtask_checkpoint(vm);
        vm.restore_execution_context_stack();
    }),
    defer_checkpoints: || with_checkpoint_state(|state| enter(&state.microtask_checkpoint_deferrals)),
    resume_checkpoints: || with_checkpoint_state(|state| leave(&state.microtask_checkpoint_deferrals)),
    forbid_script: || with_checkpoint_state(|state| enter(&state.script_forbidden_depth)),
    allow_script: || with_checkpoint_state(|state| leave(&state.script_forbidden_depth)),
};

fn with_checkpoint_state(change: impl FnOnce(&MicrotaskCheckpointState)) {
    change(agent_data(Vm::of_this_thread()).event_loop().checkpoint_state());
}

fn enter(depth: &Cell<u32>) {
    depth.set(depth.get() + 1);
}

fn leave(depth: &Cell<u32>) {
    depth.set(depth.get().checked_sub(1).expect("each call ends one before it"));
}

/// perform_a_microtask_checkpoint(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_perform_a_microtask_checkpoint() {
    let vm = Vm::of_this_thread();
    perform_a_microtask_checkpoint(vm);
}

/// Steps 3 and 4 of spinning the event loop, https://html.spec.whatwg.org/multipage/webappapis.html#spin-the-event-loop:
/// sets the JavaScript execution context stack aside as the old stack, and empties it.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_aside_the_javascript_execution_context_stack() {
    let vm = Vm::of_this_thread();
    vm.save_execution_context_stack();
    vm.clear_execution_context_stack();
}

/// Replaces the JavaScript execution context stack with the old stack that the last unmatched call of
/// web_html_set_aside_the_javascript_execution_context_stack() set aside.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_restore_the_javascript_execution_context_stack() {
    Vm::of_this_thread().restore_execution_context_stack();
}

/// Whether the JavaScript execution context stack of the agent is empty.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_javascript_execution_context_stack_is_empty() -> bool {
    Vm::of_this_thread().execution_context_stack_size() == 0
}
