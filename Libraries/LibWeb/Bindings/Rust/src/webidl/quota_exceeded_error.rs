/*
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor steps, the getters and the serialization steps of QuotaExceededError,
//! https://webidl.spec.whatwg.org/#quotaexceedederror, whose fields LibWeb keeps in C++
//! (Libraries/LibWeb/WebIDL/QuotaExceededError.cpp).

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object, Realm, Vm, wrappable_of};

use super::dom_exception::{self, DOMExceptionFields};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::world::with_call_context;
use crate::html::structured_serialize::reader::StructuredSerializeReader;
use crate::html::structured_serialize::writer::StructuredSerializeWriter;

unsafe extern "C" {
    fn web_quota_exceeded_error_quota_and_requested(
        error: *mut c_void,
        has_quota: &mut bool,
        quota: &mut f64,
        has_requested: &mut bool,
        requested: &mut f64,
    );
    #[allow(clippy::too_many_arguments, reason = "the fields of the error pass one by one")]
    fn web_quota_exceeded_error_create(
        name: usize,
        message: usize,
        has_quota: bool,
        quota: f64,
        has_requested: bool,
        requested: f64,
    ) -> *mut c_void;
}

/// The fields of a QuotaExceededError: those of a DOMException, its quota and its requested.
pub(crate) struct QuotaExceededErrorFields {
    pub(crate) dom_exception: DOMExceptionFields,
    pub(crate) quota: Option<f64>,
    pub(crate) requested: Option<f64>,
}

impl QuotaExceededErrorFields {
    /// The fields of the QuotaExceededError.
    pub(crate) fn of(error: Gc<Object>) -> Self {
        let (quota, requested) = Self::quota_and_requested(error);
        Self {
            dom_exception: DOMExceptionFields::of(error),
            quota,
            requested,
        }
    }

    /// The quota and the requested of the QuotaExceededError.
    pub(crate) fn quota_and_requested(error: Gc<Object>) -> (Option<f64>, Option<f64>) {
        let (mut has_quota, mut quota, mut has_requested, mut requested) = (false, 0.0, false, 0.0);
        // SAFETY: The object is a live QuotaExceededError.
        unsafe {
            web_quota_exceeded_error_quota_and_requested(
                wrappable_of(&error)
                    .expect("a wrapper of a QuotaExceededError wraps one")
                    .as_ptr(),
                &mut has_quota,
                &mut quota,
                &mut has_requested,
                &mut requested,
            );
        }
        (has_quota.then_some(quota), has_requested.then_some(requested))
    }
}

/// A new QuotaExceededError with the fields, wrapped in the realm.
pub(crate) fn create(realm: Gc<Realm>, fields: &QuotaExceededErrorFields) -> Gc<Object> {
    // SAFETY: The call borrows the strings.
    let error = unsafe {
        web_quota_exceeded_error_create(
            fields.dom_exception.name.raw_identity(),
            fields.dom_exception.message.raw_identity(),
            fields.quota.is_some(),
            fields.quota.unwrap_or_default(),
            fields.requested.is_some(),
            fields.requested.unwrap_or_default(),
        )
    };
    let error = NonNull::new(error).expect("LibWeb creates the error");
    // SAFETY: LibWeb returns a live QuotaExceededError.
    unsafe { with_call_context(Vm::of_this_thread(), realm, |cx| wrap_wrappable(cx, error)) }
}

// https://webidl.spec.whatwg.org/#ref-for-quotaexceedederror⑦
pub(crate) fn serialization_steps(value: &QuotaExceededErrorFields, serialized: &StructuredSerializeWriter) {
    // 1. Run the DOMException serialization steps given value and serialized.
    dom_exception::serialization_steps(&value.dom_exception, serialized);

    // 2. Set serialized.[[Quota]] to value’s quota.
    serialized.encode_optional_f64(value.quota);

    // 3. Set serialized.[[Requested]] to value’s requested.
    serialized.encode_optional_f64(value.requested);
}

// https://webidl.spec.whatwg.org/#ref-for-quotaexceedederror⑦
pub(crate) fn deserialization_steps(serialized: &StructuredSerializeReader) -> WebIdlResult<QuotaExceededErrorFields> {
    // 1. Run the DOMException deserialization steps given serialized and value.
    let dom_exception = dom_exception::deserialization_steps(serialized)?;

    // 2. Set value’s quota to serialized.[[Quota]].
    let quota = serialized.decode_optional_f64()?;

    // 3. Set value’s requested to serialized.[[Requested]].
    let requested = serialized.decode_optional_f64()?;

    Ok(QuotaExceededErrorFields {
        dom_exception,
        quota,
        requested,
    })
}

/// The dictionary QuotaExceededErrorOptions of WebIDL/QuotaExceededError.idl.
pub(crate) struct QuotaExceededErrorOptions {
    pub(crate) quota: Option<f64>,
    pub(crate) requested: Option<f64>,
}

// NB: The members run on the JS runtime, which the tests of the crate do not link.
#[cfg(not(test))]
pub(crate) use members::*;

#[cfg(not(test))]
mod members {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    use ak::Utf16String;

    use super::{QuotaExceededErrorFields, QuotaExceededErrorOptions};
    use crate::bindings::conversions::CppInterface;
    use crate::bindings::interface::ConstructedCppCell;
    use crate::bindings::world::BrandedCallContext;
    use crate::bindings::{Exception, WebIdlResult};

    unsafe extern "C" {
        fn web_quota_exceeded_error_create_for_constructor(
            message: usize,
            has_quota: bool,
            quota: f64,
            has_requested: bool,
            requested: f64,
        ) -> *mut c_void;
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-quotaexceedederror
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        message: Utf16String,
        options: QuotaExceededErrorOptions,
    ) -> WebIdlResult<ConstructedCppCell> {
        // 1. Set this’s name to "QuotaExceededError".
        // 2. Set this’s message to message.
        // NB: C++ creates the error with them, after the steps below.
        let mut quota = None;
        let mut requested = None;

        // 3. If options["quota"] is present:
        if let Some(options_quota) = options.quota {
            // 1. If options["quota"] is less than 0, then throw a RangeError.
            if options_quota < 0.0 {
                return Err(Exception::range_error("Quota cannot be less than 0"));
            }

            // 2. Set this’s quota to options["quota"].
            quota = Some(options_quota);
        }

        // 4. If options["requested"] is present:
        if let Some(options_requested) = options.requested {
            // 1. If options["requested"] is less than 0, then throw a RangeError.
            if options_requested < 0.0 {
                return Err(Exception::range_error("Requested cannot be less than 0"));
            }

            // 2. Set this’s requested to options["requested"].
            requested = Some(options_requested);
        }

        // 5. If this’s quota is not null, this’s requested is not null, and this’s requested is less than this’s quota,
        //    then throw a RangeError.
        if let (Some(quota), Some(requested)) = (quota, requested)
            && requested < quota
        {
            return Err(Exception::range_error("Requested cannot be less than quota"));
        }

        // SAFETY: The call borrows the message.
        let error = unsafe {
            web_quota_exceeded_error_create_for_constructor(
                message.raw_identity(),
                quota.is_some(),
                quota.unwrap_or_default(),
                requested.is_some(),
                requested.unwrap_or_default(),
            )
        };
        Ok(ConstructedCppCell(
            NonNull::new(error).expect("LibWeb creates the error"),
        ))
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-quota
    pub(crate) fn quota(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        // The quota getter steps are to return this’s quota.
        Ok(QuotaExceededErrorFields::quota_and_requested(this.wrapper()).0)
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-requested
    pub(crate) fn requested(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        // The requested getter steps are to return this’s requested.
        Ok(QuotaExceededErrorFields::quota_and_requested(this.wrapper()).1)
    }
}
