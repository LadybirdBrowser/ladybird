/*
 * Copyright (c) 2026, Niccolo Antonelli-Dziri <niccolo.antonelli-dziri@protonmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Permissions, https://w3c.github.io/permissions/#permissions-interface

use core::cell::RefCell;
use libjs_rust::api::ref_cell_for_trace;

use ak::Utf16String;
use libjs_rust::api::{CellRoot, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Throw, Trace, Value, Visitor, Vm};

#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FromJs;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{Wrappable, with_temporary_execution_context, wrap};
use crate::bindings::promise::{TaskSource, exception_value, queue_a_global_task};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::{PermissionState, PermissionStatus};
use crate::permissions_api::permission_store::{
    PermissionStoreEntry, get_permission_store_entry, permission_key_generation_algorithm, set_permission_store_entry,
    state_for,
};
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

/// Whether the requester has said which device it wants, where the feature has devices: the user is offered a choice of
/// them otherwise.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceIsNamed {
    No,
    Yes,
}

// https://w3c.github.io/permissions/#dom-permissiondescriptor
#[derive(Clone)]
pub(crate) struct PermissionDescriptor {
    pub(crate) name: Utf16String,
}

impl PermissionName {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Geolocation => "geolocation",
            Self::Microphone => "microphone",
            Self::Notifications => "notifications",
        }
    }

    pub(crate) fn from_name(name: &Utf16String) -> Option<Self> {
        [Self::Camera, Self::Geolocation, Self::Microphone, Self::Notifications]
            .into_iter()
            .find(|permission| *name == permission.as_str())
    }
}

fn policy_controlled_feature_for(name: PermissionName) -> Option<PolicyControlledFeature> {
    match name {
        PermissionName::Camera => Some(PolicyControlledFeature::Camera),
        PermissionName::Geolocation => Some(PolicyControlledFeature::Geolocation),
        PermissionName::Microphone => Some(PolicyControlledFeature::Microphone),
        // Notifications is a powerful feature, but not a policy-controlled one.
        PermissionName::Notifications => None,
    }
}

// https://w3c.github.io/permissions/#dfn-permission-state
pub(crate) fn permission_state(name: PermissionName, settings: &CppEnvironmentSettingsObject) -> PermissionState {
    // 1. If settings wasn't passed, set it to the current settings object.
    // NB: Every caller passes it.

    // 2. If settings is a non-secure context, return "denied".
    if !settings.is_secure_context() {
        return PermissionState::Denied;
    }

    // 3. Let feature be descriptor's name.
    let feature = name;

    // 4. If there exists a policy-controlled feature for feature and settings' relevant global object has an associated Document run the following step:
    if let Some(policy_controlled_feature) = policy_controlled_feature_for(feature)
        && let Some(window) = window_from_global_object(settings.global_object())
    {
        // 1. Let document be settings' relevant global object's associated Document.
        let document = window.associated_document();

        // 2. If document is not allowed to use feature, return "denied".
        if !document.is_allowed_to_use_feature(policy_controlled_feature) {
            return PermissionState::Denied;
        }
    }

    // 5. Let key be the result of generating a permission key for descriptor with settings's top-level origin and settings's origin.
    let key = permission_key_generation_algorithm(settings);

    // 6. Let entry be the result of getting a permission store entry with descriptor and key.
    // 7. If entry is not null, return a PermissionState enum value from entry's state.
    if let Some(entry) = get_permission_store_entry(feature, &key) {
        return entry.state;
    }

    // 8. Return the PermissionState enum value that represents the permission state of feature, taking into account any permission state constraints for descriptor's name.
    state_for(feature, &key, settings)
}

/// Steps that run once with the state that requesting permission to use settled on.
trait DecisionSteps: Trace {
    fn run(&self, vm: &Vm, state: PermissionState);
}

struct CapturedDecisionSteps<C> {
    captures: C,
    steps: fn(&Vm, C, PermissionState),
}

// SAFETY: The steps are a plain function, which holds no cells.
unsafe impl<C: Trace> Trace for CapturedDecisionSteps<C> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.captures.trace(visitor);
    }
}

impl<C: Trace + Clone + 'static> DecisionSteps for CapturedDecisionSteps<C> {
    fn run(&self, vm: &Vm, state: PermissionState) {
        (self.steps)(vm, self.captures.clone(), state);
    }
}

/// A permission request that the user has yet to answer.
struct PendingDecision {
    name: PermissionName,
    settings: CppEnvironmentSettingsObject,
    steps: RefCell<Option<Box<dyn DecisionSteps>>>,
}

// SAFETY: The settings object and the steps that have not run are all the cells this reaches.
unsafe impl Trace for PendingDecision {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.settings.trace(visitor);
        // SAFETY: Nothing takes the steps while a collection traces them.
        if let Some(steps) = unsafe { ref_cell_for_trace(&self.steps) } {
            steps.trace(visitor);
        }
    }
}

static PENDING_DECISION_CLASS: EmbedderClass<PendingDecision> = EmbedderClass::new("PendingDecision");

impl EmbedderValue for PendingDecision {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_DECISION_CLASS;
}

// Steps 6 and 7 of https://w3c.github.io/permissions/#dfn-request-permission-to-use
fn store_permission_decision(
    vm: &Vm,
    name: PermissionName,
    settings: &CppEnvironmentSettingsObject,
    current_state: PermissionState,
) {
    // 6. Let key be the result of generating a permission key for descriptor with settings's top-level origin and settings's origin.
    let entry = PermissionStoreEntry {
        name,
        permission_key: permission_key_generation_algorithm(settings),
        state: current_state,
    };

    // AD-HOC: Our permission state is backed by PermissionStore, so update it before returning to make the new current
    //         state observable to callers that continue synchronously.
    set_permission_store_entry(entry.clone());

    // 7. Queue a task on the current settings object's responsible event loop to set a permission store entry with descriptor, key, and current state.
    queue_a_global_task(
        vm,
        settings.global_object(),
        TaskSource::Permissions,
        entry,
        |_, entry| set_permission_store_entry(entry),
    );
}

fn did_answer_permission_request(pending: &PendingDecision, answer: PermissionState) {
    let vm = Vm::of_this_thread();

    // 4. If the user gives express permission to use the powerful feature, set current state to "granted"; otherwise to "denied".
    //    The user's interaction may provide new information about the user's intent for the origin.
    // AD-HOC: A prompt the user dismisses or ignores leaves the permission at "prompt", rather than storing "denied";
    //         only the calling algorithm sees "denied" then, so the site may ask again.
    let current_state = match answer {
        PermissionState::Granted => PermissionState::Granted,
        PermissionState::Denied | PermissionState::Prompt => PermissionState::Denied,
    };

    // 5. Let settings be the current settings object.
    // NB: The user's answer arrives outside any script, so the requester's settings object was captured instead.
    let settings = &pending.settings;

    // 6. Let key be the result of generating a permission key for descriptor with settings's top-level origin and settings's origin.
    // 7. Queue a task on the current settings object's responsible event loop to set a permission store entry with descriptor, key, and current state.
    // NB: The UI process stores the user's answer, and sends the snapshot that reflects it ahead of the answer itself.
    //     It can't key an answer for an opaque top-level origin (a file: page's), so that answer is kept here, for
    //     as long as the origin lives.
    if answer != PermissionState::Prompt && permission_key_generation_algorithm(settings).is_opaque() {
        store_permission_decision(vm, pending.name, settings, current_state);
    }

    // 8. Return current state.
    // NB: The cell keeps what the steps capture alive while they run, and lets go of it once they have.
    pending
        .steps
        .borrow()
        .as_ref()
        .expect("a permission request settles once")
        .run(vm, current_state);
    pending.steps.take();
}

// https://w3c.github.io/permissions/#dfn-request-permission-to-use
// NB: Asks the user when the state is "prompt"; the steps run once a state other than "prompt" is known.
pub(crate) fn request_permission_to_use<C: Trace + Clone + 'static>(
    vm: &Vm,
    name: PermissionName,
    settings: &CppEnvironmentSettingsObject,
    device_is_named: DeviceIsNamed,
    captures: C,
    steps: fn(&Vm, C, PermissionState),
) {
    // 1. Let current state be the descriptor's permission state.
    let current_state = permission_state(name, settings);

    // 2. If current state is not "prompt", return current state and abort these steps.
    if current_state != PermissionState::Prompt {
        steps(vm, captures, current_state);
        return;
    }

    // 3. Ask the user for express permission for the calling algorithm to use the powerful feature described by descriptor.
    // NB: Only windows have a page to ask through; a worker's request is denied.
    let Some(window) = window_from_global_object(settings.global_object()) else {
        steps(vm, captures, PermissionState::Denied);
        return;
    };
    let pending = PENDING_DECISION_CLASS.allocate(vm, |_| PendingDecision {
        name,
        settings: settings.clone(),
        steps: RefCell::new(Some(Box::new(CapturedDecisionSteps { captures, steps }))),
    });
    let pending = CellRoot::new(pending);
    window
        .page_client()
        .request_permission(&window.associated_document(), name, device_is_named, move |answer| {
            did_answer_permission_request(&pending.cell(), answer);
        });
}

// https://w3c.github.io/permissions/#permissions-interface
#[derive(Trace)]
pub(crate) struct Permissions;

impl Wrappable for Permissions {}

fn convert_to_permission_descriptor(vm: &Vm, value: Value) -> Result<PermissionDescriptor, Throw> {
    #[cfg(web_idl_bindings)]
    return PermissionDescriptor::from_js(vm, value);
    #[cfg(not(web_idl_bindings))]
    {
        let _ = (vm, value);
        unreachable!("converting to PermissionDescriptor requires the generated bindings")
    }
}

impl Permissions {
    // https://w3c.github.io/permissions/#query-method
    pub(crate) fn query<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        promise: StoredPromise,
        permission_desc: world::Object<'w>,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let relevant_realm = cx.realm();
        let relevant_global_object = relevant_realm.global_object();
        let current_realm = vm.current_realm().expect("query() runs in a realm");
        let current_global_object = current_realm.global_object();

        // 1. If this's relevant global object is a Window object, then:
        if window_from_global_object(relevant_global_object).is_some() {
            // 1. If the current settings object's associated Document is not fully active, return a promise rejected with an "InvalidStateError" DOMException.
            let window = window_from_global_object(current_global_object)
                .expect("the objects of a window are reachable only from windows");
            if !window.associated_document().is_fully_active() {
                let error = exception_value(
                    vm,
                    current_realm,
                    Exception::dom("InvalidStateError", "The document is not fully active."),
                );
                promise.reject(vm, error);
                return Ok(());
            }
        }

        // 2. Let rootDesc be the object permissionDesc refers to, converted to an IDL value of type PermissionDescriptor.
        // 3. If the conversion throws an exception, return a promise rejected with that exception.
        let root_desc = match convert_to_permission_descriptor(vm, Value::from_object(permission_desc.raw())) {
            Ok(root_desc) => root_desc,
            Err(throw) => {
                promise.reject(vm, throw.value());
                return Ok(());
            }
        };

        // 4. If rootDesc["name"] is not supported, return a promise rejected with a TypeError.
        if PermissionName::from_name(&root_desc.name).is_none() {
            let Err(error) = vm.throw_completion::<()>(
                ErrorKind::TypeError,
                ErrorType::InvalidEnumerationValue,
                &[&root_desc.name, &"PermissionName"],
            ) else {
                unreachable!("throw_completion() throws")
            };
            promise.reject(vm, error.value());
            return Ok(());
        }

        // 5. Let typedDescriptor be the object permissionDesc refers to, converted to an IDL value of rootDesc's name's permission descriptor type.
        // 6. If the conversion throws an exception, return a promise rejected with that exception.
        // FIXME: Support specific permission descriptor types. For now, we only support the base PermissionDescriptor.
        // AD-HOC: The base PermissionDescriptor isn't converted a second time: That would read name again, which could
        //         then name a permission that isn't supported.
        let typed_descriptor = root_desc;

        // 8. Return promise and continue in parallel:
        // FIXME: Continue in parallel.
        {
            // 1. Let status be create a PermissionStatus with typedDescriptor.
            let status = PermissionStatus::create(vm, relevant_realm, typed_descriptor);

            // 2. Let query be status's [[query]] internal slot.
            let query = status.query();

            // 3. Run query's name's permission query algorithm, passing query and status.
            // FIXME: For now, only the base PermissionDescriptor is supported so there is only one permission query algorithm.
            // NB: The status was registered for changes when it was created, so a change from here on reaches it.
            // AD-HOC: The state is read with this's relevant settings object, as the changes the status hears of later
            //         are, rather than with the current settings object that permission state defaults to.
            permission_query_algorithm(query, &status, &relevant_settings_object(relevant_global_object));

            // 4. Queue a global task on the permissions task source with this's relevant global object to resolve promise with status.
            queue_a_global_task(
                vm,
                relevant_global_object,
                TaskSource::Permissions,
                (relevant_realm, promise, status),
                |vm, (realm, promise, status)| {
                    with_temporary_execution_context(realm, || {
                        let wrapper = with_call_context(vm, realm, |cx| wrap(cx, status));
                        promise.resolve(vm, Value::from_object(wrapper));
                    });
                },
            );
        }

        Ok(())
    }
}

// https://w3c.github.io/permissions/#dfn-permission-query-algorithm
pub(crate) fn permission_query_algorithm(
    permission_desc: &PermissionDescriptor,
    status: &PermissionStatus,
    settings: &CppEnvironmentSettingsObject,
) {
    // 1. Set status's state to permissionDesc's permission state.
    let name = PermissionName::from_name(&permission_desc.name).expect("the name is supported");
    status.set_state(permission_state(name, settings));
}
