/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::runtime::abstract_operations::OptionType;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::intl::abstract_operations::icu_locale_of_loaded;
use crate::runtime::intl::collator_compare_function::CollatorCompareFunction;
use crate::runtime::intl::intl_object::{IntlObject, ResolutionOptionDescriptor};
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;
use crate::unicode::intl::{self as unicode, CaseFirst, Sensitivity, Usage};
use crate::utf16::Utf16View;

/// 10 Collator Objects, https://tc39.es/ecma402/#collator-objects
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Intl.Collator", after = Collator::make_loaded_collator)]
pub struct Collator {
    base: Object,
    #[gc(untraced)]
    #[snapshot("[[Locale]]")]
    locale: RefCell<Utf16String>, // [[Locale]]
    #[gc(untraced)]
    #[snapshot("[[Usage]]")]
    usage: Cell<Usage>, // [[Usage]]
    #[gc(untraced)]
    #[snapshot("[[Sensitivity]]")]
    sensitivity: Cell<Sensitivity>, // [[Sensitivity]]
    #[gc(untraced)]
    #[snapshot("[[CaseFirst]]")]
    case_first: Cell<CaseFirst>, // [[CaseFirst]]
    #[gc(untraced)]
    #[snapshot("[[Collation]]")]
    collation: RefCell<Utf16String>, // [[Collation]]
    #[gc(untraced)]
    #[snapshot("[[IgnorePunctuation]]")]
    ignore_punctuation: Cell<bool>, // [[IgnorePunctuation]]
    #[gc(untraced)]
    #[snapshot("[[Numeric]]")]
    numeric: Cell<bool>, // [[Numeric]]
    #[snapshot("[[BoundCompare]]")]
    bound_compare: RecordedCell<Option<Gc<CollatorCompareFunction>>>, // [[BoundCompare]]

    // Non-standard. Stores the ICU collator for the Intl object's collation options.
    #[gc(untraced)]
    #[snapshot(made_again = "the slots say what it is")]
    collator: RefCell<Option<unicode::Collator>>,
}

define_cell!(
    Collator,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl Finalize for Collator {
    fn finalize(&self) {
        drop(self.collator.replace(None));
    }
}

impl ExternalMemorySize for Collator {
    fn external_memory_size(&self) -> usize {
        self.collator
            .borrow()
            .as_ref()
            .map_or(0, unicode::Collator::memory_size)
    }
}

impl Collator {
    fn make_loaded_collator(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let collation = self.collation.borrow();
        let collation = Utf16View::of_string(&collation);
        let icu_locale = icu_locale_of_loaded(
            Utf16View::of_string(&self.locale.borrow()),
            &[
                ("co", collation),
                ("kf", Utf16View::Ascii(self.case_first_string().as_bytes())),
                (
                    "kn",
                    Utf16View::Ascii(if self.numeric.get() { b"true" } else { b"false" }),
                ),
            ],
        )?;
        let collator = unicode::Collator::create(
            Utf16View::of_string(&icu_locale),
            self.usage.get(),
            collation,
            Some(self.sensitivity.get()),
            self.case_first.get(),
            self.numeric.get(),
            Some(self.ignore_punctuation.get()),
        );
        self.collator.replace(Some(collator));
        Ok(())
    }

    pub fn new(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Collator {
        Collator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            locale: RefCell::default(),
            usage: Cell::new(Usage::Sort),
            sensitivity: Cell::new(Sensitivity::Variant),
            case_first: Cell::new(CaseFirst::False),
            collation: RefCell::default(),
            ignore_punctuation: Cell::new(false),
            numeric: Cell::new(false),
            bound_compare: RecordedCell::new(None),
            collator: RefCell::new(None),
        }
    }

    pub fn locale(&self) -> Utf16String {
        self.locale.borrow().clone()
    }

    pub fn set_locale(&self, locale: Utf16String) {
        self.locale.replace(locale);
    }

    pub fn usage(&self) -> Usage {
        self.usage.get()
    }

    pub fn set_usage(&self, usage: Utf16View<'_>) {
        self.usage.set(unicode::usage_from_string(usage));
    }

    pub fn usage_string(&self) -> &'static str {
        unicode::usage_to_string(self.usage.get())
    }

    pub fn sensitivity(&self) -> Sensitivity {
        self.sensitivity.get()
    }

    pub fn set_sensitivity(&self, sensitivity: Sensitivity) {
        self.sensitivity.set(sensitivity);
    }

    pub fn sensitivity_string(&self) -> &'static str {
        unicode::sensitivity_to_string(self.sensitivity.get())
    }

    pub fn case_first(&self) -> CaseFirst {
        self.case_first.get()
    }

    pub fn set_case_first(&self, case_first: Utf16View<'_>) {
        self.case_first.set(unicode::case_first_from_string(case_first));
    }

    pub fn case_first_string(&self) -> &'static str {
        unicode::case_first_to_string(self.case_first.get())
    }

    pub fn collation(&self) -> Utf16String {
        self.collation.borrow().clone()
    }

    pub fn set_collation(&self, collation: Utf16String) {
        self.collation.replace(collation);
    }

    pub fn ignore_punctuation(&self) -> bool {
        self.ignore_punctuation.get()
    }

    pub fn set_ignore_punctuation(&self, ignore_punctuation: bool) {
        self.ignore_punctuation.set(ignore_punctuation);
    }

    pub fn numeric(&self) -> bool {
        self.numeric.get()
    }

    pub fn set_numeric(&self, numeric: bool) {
        self.numeric.set(numeric);
    }

    pub fn bound_compare(&self) -> Option<Gc<CollatorCompareFunction>> {
        self.bound_compare.get()
    }

    pub fn set_bound_compare(&self, bound_compare: Option<Gc<CollatorCompareFunction>>) {
        self.bound_compare.set(bound_compare);
    }

    /// Calls `callback` with the ICU collator, which must not allocate or call into the VM.
    pub fn with_collator<R>(&self, callback: impl FnOnce(&unicode::Collator) -> R) -> R {
        let collator = self.collator.borrow();
        callback(
            collator
                .as_ref()
                .expect("the Intl.Collator constructor creates the ICU collator"),
        )
    }

    pub fn set_collator(&self, vm: &Vm, collator: unicode::Collator) {
        vm.heap().did_allocate_external_memory(collator.memory_size());
        // NB: LibGC keeps the external memory sizes of old cells until their cards get dirty.
        // SAFETY: The cell is live and of the heap of this thread.
        unsafe { libgc_api::member::remember(self) };
        self.collator.replace(Some(collator));
    }
}

impl IntlObject for Collator {
    // 10.2.3 Internal slots, https://tc39.es/ecma402/#sec-intl-collator-internal-slots
    fn relevant_extension_keys(&self) -> &'static [&'static str] {
        // The value of the [[RelevantExtensionKeys]] internal slot is a List that must include the element "co", may include any or all of the elements "kf" and "kn", and must not include any other elements.
        &["co", "kf", "kn"]
    }

    // 10.2.3 Internal slots, https://tc39.es/ecma402/#sec-intl-collator-internal-slots
    fn resolution_option_descriptors(&self) -> Vec<ResolutionOptionDescriptor> {
        // The value of the [[ResolutionOptionDescriptors]] internal slot is « { [[Key]]: "co", [[Property]]: "collation" }, { [[Key]]: "kn", [[Property]]: "numeric", [[Type]]: boolean }, { [[Key]]: "kf", [[Property]]: "caseFirst", [[Values]]: « "upper", "lower", "false" » } ».
        vec![
            ResolutionOptionDescriptor::string("co", &NAMES.collation),
            ResolutionOptionDescriptor {
                key: "kn",
                property: &NAMES.numeric,
                type_: OptionType::Boolean,
                values: &[],
            },
            ResolutionOptionDescriptor {
                key: "kf",
                property: &NAMES.caseFirst,
                type_: OptionType::String,
                values: &["upper", "lower", "false"],
            },
        ]
    }
}
