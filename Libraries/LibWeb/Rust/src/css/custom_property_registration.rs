/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;

use ak::Utf16FlyString;

use crate::css::absolutize::compute_registered_custom_property_initial_value;
use crate::css::calc::calculated_values_equal;
use crate::css::custom_properties::{CustomPropertyRegistry, RegisteredCustomProperty};
use crate::css::parser::syntax::SyntaxNode;
use crate::css::rule::NativeRuleType;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style::boundary::StyleChange;
use crate::css::style::document_style::DocumentStyle;
use crate::css::style::scope_sheets::{FfiScopeSheets, for_each_sheet};
use crate::css::style::sheet_input::host_of;
use crate::css::style::style_computer::republish_element_custom_property_environments;
use crate::css::style_sheet::visit_rules_with_layer_ranks;
use crate::css::style_value::{RetainedString, RetainedStyleValueData, StyleValueData, retained_style_values_equal};
use crate::css::typed_om::{RegisteredSyntax, RetainedStyleValue};
use crate::dom::cssom_view::viewport_rect;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::FastMap;
use crate::render_state::{ArenaChange, BegunRead};
use crate::stage::OnMainThread;

/// https://drafts.css-houdini.org/css-properties-values-api/#custom-property-registration
/// A registered custom property has a custom property registration that contains all the data necessary to treat it
/// like a real property. It’s a struct consisting of:
pub(crate) struct CustomPropertyRegistration {
    // - a property name (a custom property name string)
    // NB: The map that holds the registration is keyed by it.

    // - a syntax (a syntax string)
    //   NB: Spec actually wants this to be a parsed value, and that's what's most useful to us.
    //       See https://drafts.css-houdini.org/css-properties-values-api/#register-a-custom-property
    syntax: Arc<SyntaxNode>,

    // - an inherit flag (a boolean)
    inherit: bool,

    // - optionally, an initial value (a string which successfully parses according to the syntax)
    //   NB: Spec actually wants this to be a parsed value, and that's what's most useful to us.
    //       See https://drafts.css-houdini.org/css-properties-values-api/#register-a-custom-property
    initial_value: Option<RetainedStyleValueData>,
    computed_initial_value: RefCell<Option<RetainedStyleValueData>>,
    computed_initial_value_depends_on_viewport_metrics: Cell<bool>,
}

fn initial_values_equal(first: &RetainedStyleValueData, second: &RetainedStyleValueData) -> bool {
    if first.pointer() == second.pointer() {
        return true;
    }
    match (first.data(), second.data()) {
        (StyleValueData::Calculated(_), StyleValueData::Calculated(_)) => {
            calculated_values_equal(first.data(), second.data())
        }
        _ => retained_style_values_equal(first, second),
    }
}

impl PartialEq for CustomPropertyRegistration {
    fn eq(&self, other: &Self) -> bool {
        self.syntax == other.syntax
            && self.inherit == other.inherit
            && match (&self.initial_value, &other.initial_value) {
                (None, None) => true,
                (Some(first), Some(second)) => initial_values_equal(first, second),
                _ => false,
            }
    }
}

impl CustomPropertyRegistration {
    fn new(syntax: Arc<SyntaxNode>, inherit: bool, initial_value: Option<RetainedStyleValueData>) -> Self {
        Self {
            syntax,
            inherit,
            initial_value,
            computed_initial_value: RefCell::new(None),
            computed_initial_value_depends_on_viewport_metrics: Cell::new(false),
        }
    }

    /// https://drafts.css-houdini.org/css-properties-values-api/#calculation-of-computed-values
    fn compute_initial_value(&self, document: NodeRef) -> RetainedStyleValueData {
        if let Some(computed_initial_value) = &*self.computed_initial_value.borrow() {
            return computed_initial_value.clone();
        }

        let computed_initial_value = match &self.initial_value {
            None => RetainedStyleValueData::from_owned(StyleValueData::GuaranteedInvalid),
            // If the registration’s syntax is the universal syntax definition, the computed value is the same as for
            // unregistered custom properties (either the specified value with variables substituted, or the
            // guaranteed-invalid value).
            Some(initial_value) if self.syntax.is_universal() => initial_value.clone(),
            // Otherwise...
            Some(initial_value) => {
                let viewport_rect = viewport_rect(document);
                let mut depends_on_viewport_metrics = false;
                let computed = compute_registered_custom_property_initial_value(
                    initial_value,
                    viewport_rect.width.to_double(),
                    viewport_rect.height.to_double(),
                    document.document_object().base_url().as_str().as_bytes(),
                    &mut depends_on_viewport_metrics,
                );
                self.computed_initial_value_depends_on_viewport_metrics
                    .set(depends_on_viewport_metrics);
                computed
            }
        };
        *self.computed_initial_value.borrow_mut() = Some(computed_initial_value.clone());
        computed_initial_value
    }

    fn to_registered_custom_property(&self, document: NodeRef) -> RegisteredCustomProperty {
        RegisteredCustomProperty {
            syntax: self.syntax.clone(),
            inherits: self.inherit,
            initial_source: self.initial_value.as_ref().map(|initial_value| {
                let mut sink = TextSink::new();
                serialize_style_value(
                    &mut sink,
                    initial_value.data(),
                    SerializationMode::ResolvedValueForReparse,
                );
                RetainedString::from_utf16(&sink.into_utf16())
                    .expect("invalid registered custom property initial value")
            }),
            // NB: What the initial value computes to is a fact of the registration, computed against the document rather
            //     than any element, and memoized on it for every reader.
            computed_initial: self.compute_initial_value(document),
            specified_initial: self.initial_value.clone(),
        }
    }
}

fn style_of(document: &NodeRef) -> &DocumentStyle {
    document.document_core().style().ensure()
}

/// Whether the [[registeredPropertySet]] slot of `document` holds a registration of `name`.
/// https://drafts.css-houdini.org/css-properties-values-api/#dom-window-registeredpropertyset-slot
pub fn is_registered(cx: impl OnMainThread, document: &NodeCell, name: &ak::Utf16String) -> bool {
    let document = crate::dom::bindings::node(cx, document);
    style_of(&document)
        .registered_property_set
        .borrow()
        .contains_key(&Utf16FlyString::from_utf16(&name.to_utf16()))
}

/// Appends a registration to the [[registeredPropertySet]] slot of `document`.
/// https://drafts.css-houdini.org/css-properties-values-api/#dom-window-registeredpropertyset-slot
pub fn register(
    cx: impl OnMainThread,
    document: &NodeCell,
    name: &ak::Utf16String,
    syntax: RegisteredSyntax,
    inherit: bool,
    initial_value: Option<RetainedStyleValue>,
) {
    let document = crate::dom::bindings::node(cx, document);
    let registration = CustomPropertyRegistration::new(syntax.into_arc(), inherit, initial_value);
    style_of(&document)
        .registered_property_set
        .borrow_mut()
        .insert(Utf16FlyString::from_utf16(&name.to_utf16()), registration);
    did_change_custom_property_registrations(document);

    // NB: An @property rule reaches the style engine as a rule of its own. CSS.registerProperty() has no rule, so tell
    //     the engine directly.
    host_of(document).queue_change(ArenaChange::Style(StyleChange::RecordCustomPropertyRegistrationChange));
}

/// Whether the initial value of a custom property registered in `document` computes from its viewport.
pub(crate) fn initial_values_read_the_viewport(document: NodeRef) -> bool {
    let Some(style) = document.document_core().style().get() else {
        return false;
    };
    [
        &style.registered_property_set,
        &style.registered_properties_from_css_property_rules,
    ]
    .into_iter()
    .any(|registrations| {
        registrations
            .borrow()
            .values()
            .any(|registration| registration.computed_initial_value_depends_on_viewport_metrics.get())
    })
}

/// What the initial value of the custom property registered with the name whose raw identity is `name` computes to,
/// retained for the caller, or null where it is not registered or has no initial value.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_registered_custom_property_initial_value(
    document: EntryNode<'_>,
    name: usize,
) -> *const c_void {
    let (_, document) = document.enter();
    // SAFETY: The caller keeps the name alive for the call.
    let name = unsafe { Utf16FlyString::from_raw_borrowed(name) };
    let style = style_of(&document);
    let registered_property_set = style.registered_property_set.borrow();
    let from_rules = style.registered_properties_from_css_property_rules.borrow();
    registered_property_set
        .get(&name)
        .or_else(|| from_rules.get(&name))
        .filter(|registration| registration.initial_value.is_some())
        .map_or(std::ptr::null(), |registration| {
            registration.compute_initial_value(document).into_raw().cast()
        })
}

fn did_change_custom_property_registrations(document: NodeRef) {
    let style = style_of(&document);
    style
        .custom_property_registration_generation
        .set(style.custom_property_registration_generation.get() + 1);
    make_custom_property_registry(document);
    // What every environment an element holds hands down follows the registrations. The engine has to be told again, or
    // a child it styles under one registration resolves over an environment the host can't install. That waits for the
    // next style update, which reaches the engine under a read of its own. A change beside a frame in flight leaves the
    // flight alone.
    style.custom_property_environments_need_republishing.set(true);
}

/// Once the registrations changed, names again to the style engine what every environment an element holds hands down,
/// before the transaction that derives records under them.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_republish_custom_property_environments_for_style_update(
    document: EntryNode<'_>,
    read: &BegunRead,
) {
    let (main_thread, document) = document.enter();
    if style_of(&document)
        .custom_property_environments_need_republishing
        .take()
    {
        republish_element_custom_property_environments(&main_thread, document, read);
    }
}

// NB: A style update may still read the registry this replaces, so the registry is made anew.
fn make_custom_property_registry(document: NodeRef) {
    let style = style_of(&document);
    style.custom_property_registry_is_current.set(true);
    let from_rules = style.registered_properties_from_css_property_rules.borrow();
    let registered_property_set = style.registered_property_set.borrow();

    // https://drafts.css-houdini.org/css-properties-values-api/#determining-registration
    // If the Document’s [[registeredPropertySet]] slot contains a record with the custom property’s name, the
    // registration is that record.
    // Otherwise, if the Document’s active stylesheets contain at least one valid @property rule representing a
    // registration with the custom property’s name, the last such one in document order is the registration.
    // Otherwise there is no registration, and the custom property is not a registered custom property.
    let registrations = from_rules
        .iter()
        .filter(|(name, _)| !registered_property_set.contains_key(*name))
        .chain(&*registered_property_set)
        .map(|(name, registration)| (name.clone(), registration.to_registered_custom_property(document)))
        .collect();
    let registry = CustomPropertyRegistry::of_document(
        document.document_core().url.get().as_str().as_bytes(),
        document.document_object().base_url().as_str().as_bytes(),
        registrations,
    );
    drop(style.custom_property_registry.replace(Arc::new(registry)));
}

fn registrations_of_property_rules(document: NodeRef) -> FastMap<Utf16FlyString, CustomPropertyRegistration> {
    let mut style_sheets = Vec::new();
    for_each_sheet(document, FfiScopeSheets::Active, &mut |sheet| {
        style_sheets.push(sheet.retained());
    });

    // https://drafts.css-houdini.org/css-properties-values-api/#determining-registration
    // If the document has multiple valid @property rules for the same name, the last one in stylesheet order "wins".
    // https://drafts.csswg.org/css-cascade-5/#layering
    // At-rules (such as @keyframes, @font-face, @page, etc.) that are defined inside cascade layers also use the layer
    // order when resolving collisions or cascading.
    let mut registrations = FastMap::default();
    let mut layer_precedences = FastMap::<Utf16FlyString, usize>::default();
    visit_rules_with_layer_ranks(&style_sheets, NativeRuleType::Property, &mut |rule, _, rank| {
        let property = rule.property().expect("the rule is a @property rule");
        let layer_precedence = rank.unwrap_or(usize::MAX);
        let name = Utf16FlyString::from_utf16(property.name.units());
        if layer_precedences
            .get(&name)
            .is_some_and(|precedence| *precedence > layer_precedence)
        {
            return;
        }
        layer_precedences.insert(name.clone(), layer_precedence);
        registrations.insert(
            name,
            CustomPropertyRegistration::new(
                property.syntax.clone(),
                property.inherits,
                property.initial_value.clone().map(RetainedStyleValueData::from_arc),
            ),
        );
    });
    registrations
}

fn update_registrations_of_property_rules(document: NodeRef) {
    // The set of effective @property rules can only change when the active stylesheet rule set changes, which also
    // invalidates the document's style cache. Skip the rebuild until that happens.
    if !document.document_core().take_needs_registered_properties_cache_update() {
        return;
    }

    crate::animations::rendering_trace::note_rendering_trace_event("registered properties cache rebuilt");

    let registrations = registrations_of_property_rules(document);
    let style = style_of(&document);
    if *style.registered_properties_from_css_property_rules.borrow() == registrations {
        return;
    }
    *style.registered_properties_from_css_property_rules.borrow_mut() = registrations;
    did_change_custom_property_registrations(document);
}

/// Brings the registry that the style engine resolves substitutions against up to date with the registrations of
/// `document`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_update_custom_property_registry_for_style_update(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    update_registrations_of_property_rules(document);
    // NB: The registry also gives substitutions the URLs they parse against, so a document without registrations makes
    //     one, too.
    if !style_of(&document).custom_property_registry_is_current.get() {
        make_custom_property_registry(document);
    }
}

/// Drops the computed initial values of `document` that read the viewport, for the next style update to compute again.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_invalidate_registered_initial_values_for_viewport_change(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    let Some(style) = document.document_core().style().get() else {
        return;
    };
    let mut any_registration_read_viewport = false;
    for registrations in [
        &style.registered_property_set,
        &style.registered_properties_from_css_property_rules,
    ] {
        for registration in registrations.borrow().values() {
            if registration.computed_initial_value_depends_on_viewport_metrics.take() {
                drop(registration.computed_initial_value.take());
                any_registration_read_viewport = true;
            }
        }
    }
    if !any_registration_read_viewport {
        return;
    }

    // The registry holds the initial values just dropped, so the next style update has to publish the recomputed ones
    // before it reads them. A registered initial value moving is a change to its registration, which restyles the
    // elements declaring, holding or substituting its name.
    style.custom_property_registry_is_current.set(false);
    style
        .custom_property_registration_generation
        .set(style.custom_property_registration_generation.get() + 1);
    style.custom_property_environments_need_republishing.set(true);
    host_of(document).queue_change(ArenaChange::Style(StyleChange::RecordCustomPropertyRegistrationChange));
}
