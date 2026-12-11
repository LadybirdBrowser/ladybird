/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCStatsReport, https://w3c.github.io/webrtc-pc/#rtcstatsreport-object

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{
    Gc, JSONObject, Map, MarkedVec, Must, Object, PropertyKey, PropertyKind, ThrowCompletionOr, Trace, Utf16View,
    Value, Vm,
};

use crate::bindings::conversions::{ToJs, to_dom_string};
use crate::bindings::interface::{
    Interface, SecurityCheckType, Wrappable, allocate, implementation_of, this_object, wrap,
};
use crate::bindings::maplike::Maplike;
use crate::bindings::promise::{promise_from_abi, promise_realm, resolve_promise};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;
use crate::bindings::world::with_call_context;

// https://w3c.github.io/webrtc-stats/#dom-rtcstats
#[cfg_attr(
    web_idl_bindings,
    expect(
        dead_code,
        reason = "the report holds the statistics as the objects that the WebRTC helper describes"
    )
)]
pub(crate) struct RTCStats {
    pub(crate) timestamp: f64,
    pub(crate) r#type: Utf16String,
    pub(crate) id: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#rtcstatsreport-object
// NB: The report is a read-only maplike<DOMString, object>, whose values are plain objects of the statistics that the
//     WebRTC helper reported.
#[derive(Trace)]
pub(crate) struct RTCStatsReport {
    entries: Vec<(Utf16String, Gc<Object>)>,
}

impl Wrappable for RTCStatsReport {}

impl Maplike for RTCStatsReport {
    // https://webidl.spec.whatwg.org/#js-map-has
    fn has(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be the this value, implementation-checked against A with identifier "has" and type "method".
        let (wrapper, _) = this_object(vm, Self::wrapper_class(), Self::NAME, "has", SecurityCheckType::Method)?;
        let implementation = implementation_of::<Self>(wrapper);

        // 2. Let map be the map entries of the IDL value that represents a reference to O.
        let map = &implementation.entries;

        // 3. Let keyType be the key type specified in the maplike declaration.
        // 4. Let key be keyArg converted to an IDL value of type keyType.
        let key = to_dom_string(vm, vm.argument(0))?;

        // 5. If key is -0, set key to +0.
        // NB: DOMString conversion cannot produce a numeric -0 key.
        // 6. If map[key] exists, then return true; otherwise return false.
        Ok(Value::from_bool(map.iter().any(|entry| entry.0 == key)))
    }

    fn map_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Map> {
        let map_entries = Map::create(cx.vm(), cx.realm());
        for (key, value) in &self.entries {
            let key = key.clone().to_js(cx).expect("a string converts to a JS value");
            // NB: The objects of the statistics are of the realm of the report, which script of another world sees as
            //     clones in its own realm.
            map_entries.map_set(
                cx.vm(),
                key,
                cx.with_brand(|cx| StoredValue::from(Value::from_object(*value)).load(cx).raw()),
            );
        }
        map_entries
    }

    fn map_value(&self, _: &BrandedCallContext<'_>, key: &Utf16String) -> Option<Value> {
        let entry = self.entries.iter().find(|entry| &entry.0 == key)?;
        Some(Value::from_object(entry.1))
    }
}

/// Resolves the promise with the wrapper, in the realm of the promise, of a new RTCStatsReport of the statistics that
/// the WebRTC helper reported, as the UTF-8 JSON text of an object whose properties are the statistics. Returns false,
/// and leaves the promise alone, where the text is not such an object.
///
/// # Safety
///
/// The promise must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_stats_report_resolve_promise(
    promise: *mut c_void,
    reports: ak::Span<'_, u8>,
) -> bool {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = promise_realm(promise);
    let Ok(reports) = core::str::from_utf8(reports.as_slice()) else {
        return false;
    };
    let reports = Utf16String::from_utf8(reports);
    let Ok(parsed) = JSONObject::parse_json(vm, Utf16View::of_string(&reports), None) else {
        return false;
    };
    if !parsed.is_object() {
        return false;
    }
    let object = parsed.as_object();
    let keys = object.enumerable_own_property_names(vm, PropertyKind::Key).must();
    let entries = MarkedVec::with_capacity(vm, keys.values().len());
    for key in keys.values().iter().copied() {
        let name = key.to_utf16_string(vm).must();
        let entry = object.get(vm, &PropertyKey::from_value(vm, key).must()).must();
        if entry.is_object() {
            entries.push((name, entry.as_object()));
        }
    }
    let report = allocate(vm, |_| RTCStatsReport {
        entries: entries.to_vec(),
    });
    let wrapper = with_call_context(vm, realm, |cx| wrap(cx, report));
    resolve_promise(vm, promise, Value::from_object(wrapper));
    true
}
