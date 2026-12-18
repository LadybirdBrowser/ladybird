/*
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! QuotaExceededError, https://webidl.spec.whatwg.org/#quotaexceedederror

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Trace, Vm};

use super::dom_exception::DOMException;
use crate::bindings::interface::{Inherits, Wrappable, allocate, wrap};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::bindings::{Exception, WebIdlResult};

/// https://webidl.spec.whatwg.org/#dictdef-quotaexceedederroroptions
pub(crate) struct QuotaExceededErrorOptions {
    pub(crate) quota: Option<f64>,
    pub(crate) requested: Option<f64>,
}

// https://webidl.spec.whatwg.org/#quotaexceedederror
#[derive(Trace)]
pub(crate) struct QuotaExceededError {
    dom_exception: DOMException,
    // https://webidl.spec.whatwg.org/#quotaexceedederror-quota
    #[gc(untraced)]
    quota: Option<f64>,
    // https://webidl.spec.whatwg.org/#quotaexceedederror-requested
    #[gc(untraced)]
    requested: Option<f64>,
}

impl Wrappable for QuotaExceededError {}

impl Inherits<DOMException> for QuotaExceededError {
    fn parent(&self) -> &DOMException {
        &self.dom_exception
    }
}

impl QuotaExceededError {
    pub(crate) fn new(message: Utf16String) -> Self {
        Self {
            dom_exception: DOMException::new(Utf16String::from_utf8("QuotaExceededError"), message),
            quota: None,
            requested: None,
        }
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-quotaexceedederror
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        message: Utf16String,
        options: QuotaExceededErrorOptions,
    ) -> WebIdlResult<Self> {
        // 1. Set this’s name to "QuotaExceededError".
        // 2. Set this’s message to message.
        let mut error = Self::new(message);

        // 3. If options["quota"] is present:
        if let Some(quota) = options.quota {
            // 1. If options["quota"] is less than 0, then throw a RangeError.
            if quota < 0.0 {
                return Err(Exception::range_error("Quota cannot be less than 0"));
            }

            // 2. Set this’s quota to options["quota"].
            error.quota = Some(quota);
        }

        // 4. If options["requested"] is present:
        if let Some(requested) = options.requested {
            // 1. If options["requested"] is less than 0, then throw a RangeError.
            if requested < 0.0 {
                return Err(Exception::range_error("Requested cannot be less than 0"));
            }

            // 2. Set this’s requested to options["requested"].
            error.requested = Some(requested);
        }

        // 5. If this’s quota is not null, this’s requested is not null, and this’s requested is less than this’s quota,
        //    then throw a RangeError.
        if let (Some(quota), Some(requested)) = (error.quota, error.requested)
            && requested < quota
        {
            return Err(Exception::range_error("Requested cannot be less than quota"));
        }

        Ok(error)
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-quota
    pub(crate) fn quota(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        // The quota getter steps are to return this’s quota.
        Ok(self.quota)
    }

    /// https://webidl.spec.whatwg.org/#dom-quotaexceedederror-requested
    pub(crate) fn requested(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        // The requested getter steps are to return this’s requested.
        Ok(self.requested)
    }
}

impl Serializable for QuotaExceededError {
    /// https://webidl.spec.whatwg.org/#ref-for-quotaexceedederror⑦
    fn serialization_steps(
        &self,
        cx: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. Run the DOMException serialization steps given value and serialized.
        self.dom_exception.serialization_steps(cx, serialized, for_storage)?;

        // 2. Set serialized.[[Quota]] to value’s quota.
        serialized.write_optional_f64(self.quota);

        // 3. Set serialized.[[Requested]] to value’s requested.
        serialized.write_optional_f64(self.requested);

        Ok(())
    }

    /// https://webidl.spec.whatwg.org/#ref-for-quotaexceedederror⑦
    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Run the DOMException deserialization steps given serialized and value.
        let dom_exception = DOMException::deserialization_steps(cx, serialized)?;

        // 2. Set value’s quota to serialized.[[Quota]].
        let quota = serialized.read_optional_f64()?;

        // 3. Set value’s requested to serialized.[[Requested]].
        let requested = serialized.read_optional_f64()?;

        Ok(Self {
            dom_exception,
            quota,
            requested,
        })
    }
}

/// The wrapper of a new QuotaExceededError in the realm.
pub(crate) fn create(realm: Gc<Realm>, message: Utf16String) -> Gc<Object> {
    let vm = Vm::of_this_thread();
    let error = allocate(vm, |_| QuotaExceededError::new(message));
    with_call_context(vm, realm, |cx| wrap(cx, error))
}
