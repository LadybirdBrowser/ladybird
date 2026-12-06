/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The host hooks through which the VM tells LibWeb about what it could not do, which LibWeb logs.

use std::hash::{DefaultHasher, Hash, Hasher};

use libjs_rust::api::{Object, PropertyKey, Utf16View, Vm};

use crate::html::environments::agent_data;

/// Has the VM tell LibWeb about the properties of unimplemented interfaces that code reads, and the date strings that
/// it finds no date in.
pub(crate) fn install_diagnostic_hooks(vm: &Vm) {
    vm.set_on_unimplemented_property_access(Some(on_unimplemented_property_access));
    vm.set_host_unrecognized_date_string(host_unrecognized_date_string);
}

fn on_unimplemented_property_access(_vm: &Vm, object: &Object, property_key: &PropertyKey) {
    ak::dbgln!(
        "FIXME: Unimplemented IDL interface: '{}.{}'",
        object.class().class_name(),
        Utf16View::of_string(&property_key.to_utf16_string()).to_utf8()
    );
}

fn host_unrecognized_date_string(vm: &Vm, date: Utf16View<'_>) {
    // NB: Sites construct dates from empty strings on purpose, and retry one bad string on every mouse move, so each
    //     nonempty string is logged once. Pages control how many distinct strings come, so the hashes kept are bounded.
    const MAX_LOGGED_DATE_HASHES: usize = 4096;
    let date = date.to_utf8();
    if date.is_empty() {
        return;
    }
    let mut hasher = DefaultHasher::new();
    date.hash(&mut hasher);
    let hash = hasher.finish();
    let agent_data = agent_data(vm);
    let mut logged_date_hashes = agent_data.logged_unrecognized_date_string_hashes.borrow_mut();
    if logged_date_hashes.contains(&hash) {
        return;
    }
    if logged_date_hashes.len() >= MAX_LOGGED_DATE_HASHES {
        logged_date_hashes.clear();
    }
    logged_date_hashes.insert(hash);
    ak::dbgln!("Unable to parse date string: \"{date}\"");
}
