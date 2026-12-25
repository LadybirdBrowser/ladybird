/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The engine's custom property stores: the ones an element's custom declarations resolve to, and
//! what its other declarations substitute against them.

use super::super::custom_property_cascade::{
    PreparedCustomFunctions, StyleQueryReferences, SubstitutionAttributes, SubstitutionInputs,
    engine_resolution_context, nodes_on_a_cycle, substitute_against_stores, substituted_tokens,
    value_calls_custom_functions, value_computes_element_numbers, value_reads_attributes, value_reads_conditions,
    value_reads_inherited_values, value_reads_substitution_subject,
};
use super::super::*;
use crate::css::cascaded_properties::resolve_declared_custom_properties;
use crate::css::custom_properties::{CustomPropertyFinalization, CustomPropertyStore};
use crate::css::style_value::RetainedStyleValueData;
use std::ffi::c_void;
use std::sync::Arc;

/// A written value, a longhand and the identities of the values the value's references resolve to.
type ReferencesKey = (usize, u16, smallvec::SmallVec<[usize; 4]>);

/// What a written value substituted to against two stores, with the stores, which the entry keeps
/// alive so that no other store takes the address the key names one of them by.
struct StoresSubstitution {
    substituted: RetainedStyleValueData,
    _stores: [Option<Arc<CustomPropertyStore>>; 2],
}

/// What a style thread substituted each written value to, keyed by the value, the longhand and
/// the stores it substituted against.
#[derive(Default)]
pub(in crate::css::style) struct SubstitutionCache {
    /// By the value, the longhand and the identities of the two stores.
    by_stores: HashMap<(usize, u16, usize, usize), StoresSubstitution>,
    /// By the value, the longhand and the identities of the values the custom properties it
    /// references resolve to, which elements holding stores of their own still share. Every
    /// entry is made alongside one of `by_stores`, whose stores keep those values alive.
    by_references: HashMap<ReferencesKey, RetainedStyleValueData>,
}

impl SubstitutionCache {
    fn insert_by_stores(
        &mut self,
        key: (usize, u16, usize, usize),
        stores: CustomPropertyStores<'_>,
        substituted: RetainedStyleValueData,
    ) {
        self.by_stores.insert(
            key,
            StoresSubstitution {
                substituted,
                _stores: [stores.own.cloned(), stores.inherited.cloned()],
            },
        );
    }
}

/// What the registered custom properties of a style element compute against once it computed:
/// its lengths, place among its siblings and color scheme, and the element whose random caching
/// keys its random functions draw from, with the keys not drawn yet.
struct RegisteredValueContext<'a, 'r> {
    length: &'a crate::css::style_compute::FfiLengthResolutionContext,
    tree_counting: Option<(u64, u64)>,
    color_scheme: u8,
    node: StyleNodeID,
    random_requests: &'a std::cell::RefCell<&'r mut Vec<super::random_bases::RandomBaseRequest>>,
    /// Whether a random function drew a base value.
    drew_random_base_values: &'a std::cell::Cell<bool>,
}

/// One custom property an element declares, as a store is cascaded from it: the name's identity and
/// text, its importance, and the declared value.
type DeclaredCustomProperty = (usize, bool, *const c_void);

/// The stores a style thread resolved, keyed by the stores the parent hands down and holds and
/// the declarations cascaded over them, each with the parent's stores kept alive so no key's
/// address is reused.
pub(in crate::css::style) type StoreCache = HashMap<(usize, usize, Vec<(usize, bool, usize)>), CachedStore>;

/// A store a style thread resolved, after the stores of the parent it resolved over.
type CachedStore = ([Option<Arc<CustomPropertyStore>>; 2], Option<Arc<CustomPropertyStore>>);

/// The custom-property stores a style element substitutes against: its own and the one it
/// inherits.
#[derive(Clone, Copy)]
pub(in crate::css::style) struct CustomPropertyStores<'a> {
    pub(in crate::css::style) own: Option<&'a Arc<CustomPropertyStore>>,
    /// Its own as the properties its font computes from substitute it, resolved against the style it inherits.
    pub(in crate::css::style) own_of_font_longhands: Option<&'a Arc<CustomPropertyStore>>,
    pub(in crate::css::style) inherited: Option<&'a Arc<CustomPropertyStore>>,
    /// The cycles these were resolved without, whose longhands are invalid at computed-value time.
    pub(in crate::css::style) broken_cycles: Option<&'a BrokenFontCycles>,
    pub(in crate::css::style) substitutions: &'a std::cell::RefCell<SubstitutionCache>,
    pub(in crate::css::style) subject: &'a dyn SubstitutingSubject,
}

/// What an element declares where its `font-size` or `line-height` depends on itself through its custom properties.
pub(in crate::css::style) struct BrokenFontCycles {
    /// The element's custom declarations, with those on a cycle made invalid at computed-value time.
    custom_declarations: Vec<(CustomDeclaration, RetainedStyleValueData)>,
    /// The written values that won `font-size` and `line-height`, where they are on a cycle.
    cyclic_longhands: [Option<RetainedStyleValueData>; 2],
}

impl BrokenFontCycles {
    /// What the element's store is cascaded from: `declared`, its custom declarations, where they are on no cycle.
    pub(in crate::css::style) fn custom_declarations<'a>(
        broken: Option<&'a Self>,
        declared: &'a [(CustomDeclaration, RetainedStyleValueData)],
    ) -> &'a [(CustomDeclaration, RetainedStyleValueData)] {
        broken.map_or(declared, |broken| &broken.custom_declarations)
    }

    /// Whether `written` is a declaration of a longhand on a cycle, or of the shorthand it takes its part of.
    fn invalidate(&self, written: &RetainedStyleValueData) -> bool {
        self.cyclic_longhands
            .iter()
            .flatten()
            .any(|cyclic| std::ptr::eq(substituted_tokens(cyclic.data()), written.data()))
    }
}

/// Whether the element's own font computes from `property`: a font longhand, the writing mode its logical viewport
/// units resolve in, or a shorthand of some. Line-height computes against that font.
fn property_makes_own_font(property: u16) -> bool {
    use crate::css::property_metadata;
    let makes_own_font = |longhand: u16| {
        longhand == property_metadata::property_id::WRITING_MODE
            || (longhand != property_metadata::property_id::LINE_HEIGHT
                && crate::css::style_compute::computes_in_font_phases(longhand))
    };
    match property_metadata::property_is_shorthand(property) {
        true => property_metadata::expanded_longhands_for_shorthand(property)
            .iter()
            .any(|&longhand| makes_own_font(longhand)),
        false => makes_own_font(property),
    }
}

/// What the substitutions in `property` compute against: the style of `subject` itself, but for what computes from
/// `property`, which is the style it inherits.
fn style_query_inputs_for_property(
    subject: &dyn SubstitutingSubject,
    property: u16,
) -> Option<crate::css::cascaded_properties::StyleQueryInputs> {
    use crate::css::property_metadata::property_id as prop;
    if property_makes_own_font(property) {
        return subject.inherited_style_query_inputs();
    }
    let mut inputs = subject.style_query_inputs()?;
    if !matches!(property, prop::LINE_HEIGHT | prop::COLOR_SCHEME | prop::COLOR) {
        return Some(inputs);
    }
    let inherited = subject.inherited_style_query_inputs()?;
    match property {
        prop::LINE_HEIGHT => {
            inputs.length.font_metrics.line_height = inherited.length.font_metrics.line_height;
            inputs.length.font_metrics_depend_on_viewport_metrics |=
                inherited.length.font_metrics_depend_on_viewport_metrics;
        }
        prop::COLOR_SCHEME => {
            inputs.color_scheme = inherited.color_scheme;
            inputs.current_color = inherited.current_color;
        }
        _ => inputs.current_color = inherited.current_color,
    }
    Some(inputs)
}

/// What a substitution reads of the element or pseudo-element it substitutes for,
/// beyond its custom property stores: the attributes an `attr()` reads, what the conditions of an
/// `if()` compute against, and the custom functions a call reaches.
pub(in crate::css::style) trait SubstitutingSubject {
    /// The element, and the kind of its pseudo-element the substitution is for, if any.
    fn target(&self) -> (StyleNodeID, Option<u8>);

    /// What the conditions of an `if()` and the numbers of an `ident()` or a `random-item()` key compute against.
    fn style_query_inputs(&self) -> Option<crate::css::cascaded_properties::StyleQueryInputs>;

    /// What they compute against in a property that what they read computes from: the style the element inherits.
    fn inherited_style_query_inputs(&self) -> Option<crate::css::cascaded_properties::StyleQueryInputs> {
        self.style_query_inputs()
    }

    fn style_query_references(&self) -> Option<&StyleQueryReferences> {
        None
    }

    /// The custom functions the element's calls reach, with the declarations their conditions
    /// select for it.
    fn custom_functions(&self) -> Option<PreparedCustomFunctions<'_>>;

    /// Resolve the container-relative lengths of `length` against the element's query
    /// containers.
    fn apply_container_unit_bases(&self, length: &mut crate::css::style_compute::FfiLengthResolutionContext);

    /// https://drafts.csswg.org/css-values-5/#random-caching
    /// The base value of a random caching key of the element, from its name and whether the key's element is null.
    /// A key not drawn yet reads as 0, and is noted for the pass to draw before it styles the element again.
    fn random_base_value(&self, name: &[u16], element_shared: bool) -> f64;
}

/// A subject as the properties its own font computes from substitute for it: its conditions compute against the style
/// it inherits.
pub(in crate::css::style) struct AgainstInheritedStyle<'a>(pub(in crate::css::style) &'a dyn SubstitutingSubject);

impl SubstitutingSubject for AgainstInheritedStyle<'_> {
    fn target(&self) -> (StyleNodeID, Option<u8>) {
        self.0.target()
    }

    fn style_query_inputs(&self) -> Option<crate::css::cascaded_properties::StyleQueryInputs> {
        self.0.inherited_style_query_inputs()
    }

    fn style_query_references(&self) -> Option<&StyleQueryReferences> {
        self.0.style_query_references()
    }

    fn custom_functions(&self) -> Option<PreparedCustomFunctions<'_>> {
        self.0.custom_functions()
    }

    fn apply_container_unit_bases(&self, length: &mut crate::css::style_compute::FfiLengthResolutionContext) {
        self.0.apply_container_unit_bases(length);
    }

    fn random_base_value(&self, name: &[u16], element_shared: bool) -> f64 {
        self.0.random_base_value(name, element_shared)
    }
}

use super::records::HeldCustomProperties;

/// What a drive of an element's longhands found of its registered custom properties.
pub(in crate::css::style) struct DrivenWithRegisteredProperties {
    pub(in crate::css::style) computed: super::compute::ComputedElement,
    /// What `registered_custom_property_store` answered.
    pub(in crate::css::style) registered: Option<(HeldCustomProperties, bool)>,
    /// Whether the element's computation read another style of its own than the one it holds now. Only a bounded number
    /// of drives of an element answer that it did.
    pub(in crate::css::style) computes_again: bool,
}

/// Drives an element's longhands until its registered custom properties have settled, and answers
/// them with the store they computed to, if they did, in place of the one the element substitutes
/// before they did.
///
/// https://drafts.css-houdini.org/css-properties-values-api-1/#calculation-of-computed-values
/// A registered custom property computes against the element's own lengths, which the drive
/// settles, so the longhands substitute its value as parsed, which computes the same against the
/// same lengths. A random function in it draws its base value as it computes, which the longhands
/// substituting it read: they drive again against the computed values.
pub(in crate::css::style) fn drive_with_registered_properties<E>(
    mut drive: impl FnMut(Option<&HeldCustomProperties>) -> Result<DrivenWithRegisteredProperties, E>,
) -> Result<(super::compute::ComputedElement, Option<HeldCustomProperties>), E> {
    let mut computed_store = None;
    loop {
        let driven = drive(computed_store.as_ref())?;
        match driven.registered {
            // NB: What the custom properties computed to read another style than the one the element holds now.
            _ if driven.computes_again => computed_store = None,
            Some((store, true)) if computed_store.is_none() => computed_store = Some(store),
            Some((store, _)) => return Ok((driven.computed, Some(store))),
            None => return Ok((driven.computed, None)),
        }
    }
}

impl RetainedState {
    /// https://drafts.css-houdini.org/css-properties-values-api-1/#dependency-cycles
    /// The engine: what an element declares with its cycles through `font-size` and `line-height` broken, or none where
    /// it has none. `winners` are the declarations that won its longhands and `cascaded` its custom ones. A custom
    /// property registered with a syntax computes its font-relative lengths itself, so it depends on the element's font,
    /// where any other one hands them on as written. `store` is what `cascaded` resolved to, with the registered values
    /// as parsed, `sampled` the values the element's animations give them in its place, `animated_font` the ones they give
    /// the longhands of the font, where the style computes against those, and `parent_held` the store an `inherit()`
    /// reads.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::css::style) fn break_font_cycles(
        &self,
        winners: &[super::cascade::Winner],
        cascade: &dyn super::compute::CascadeBelow,
        cascaded: &[(CustomDeclaration, RetainedStyleValueData)],
        store: Option<&Arc<CustomPropertyStore>>,
        sampled: Option<&Arc<CustomPropertyStore>>,
        animated_font: Option<&super::drive::AnimatedFontValues>,
        parent_held: Option<&Arc<CustomPropertyStore>>,
        subject: &dyn SubstitutingSubject,
    ) -> Option<BrokenFontCycles> {
        use crate::css::custom_properties::SubstitutedProperty;
        use crate::css::property_metadata::property_id as prop;
        use crate::css::style_value::StyleValueData;
        const FONT_SIZE: usize = 0;
        const LINE_HEIGHT: usize = 1;
        const FIRST_CUSTOM_PROPERTY: usize = 2;

        let inputs = &self.document_style_computation_inputs;
        let registry = inputs.custom_property_registry();
        let store = store.filter(|_| !cascaded.is_empty() && registry.has_registrations())?;
        // NB: What follows an animated font is no animated value, and the element's style computes beneath it.
        let sampled = sampled.and_then(|sampled| match sampled.follows_animated_font() {
            true => sampled.sampled_beneath_animated_font(),
            false => Some(sampled),
        });
        let (node, pseudo) = subject.target();
        let is_root_element = pseudo.is_none() && self.projection.inheritance_parent(node).is_none();
        let names: Vec<_> = cascaded
            .iter()
            .map(|(declared, _)| {
                // NB: An animated value is computed, and takes the place of the declared one.
                self.declared_custom_property_name(declared.name)
                    .filter(|name| !sampled.is_some_and(|sampled| sampled.declares(name.raw())))
            })
            .collect();
        let mut edges = vec![Vec::new(); FIRST_CUSTOM_PROPERTY + cascaded.len()];
        let mut reads_font = false;
        for (index, name) in names.iter().enumerate() {
            let Some(name) = name.filter(|name| name.with_fly_string(|name| registry.has_syntax(name))) else {
                continue;
            };
            // NB: A value the element takes from its parent arrives computed, so it holds no such length.
            let Some(value) = store.get(name.raw()).and_then(|entry| entry.value.optional_data()) else {
                continue;
            };
            let (font, line_height) = crate::css::style_compute::own_font_length_reads(value, is_root_element);
            let edges = &mut edges[FIRST_CUSTOM_PROPERTY + index];
            edges.extend(font.then_some(FONT_SIZE));
            edges.extend(line_height.then_some(LINE_HEIGHT));
            reads_font |= font;
        }
        if !reads_font {
            return None;
        }
        let winning = [prop::FONT_SIZE, prop::LINE_HEIGHT].map(|property| {
            // NB: An animated value takes the place of the declared one, which then depends on nothing.
            let is_animated =
                animated_font.is_some_and(|font| font.values.iter().any(|(animated, _)| *animated == property));
            match is_animated {
                true => None,
                false => self.written_value_of_winner(node, winners, cascade, property),
            }
        });
        let written = winning.map(|value| Some(substituted_tokens(value?.optional_data()?)));
        // FIXME: The conditions a line height reads, itself or through a custom property, take the element's own font, which
        //        is not known yet. Find the cycles of one that reads any once it is.
        let reads_conditions =
            |value: &StyleValueData| value_reads_conditions(value) || value_calls_custom_functions(value);
        let custom_properties_read_conditions = || {
            cascaded
                .iter()
                .filter_map(|(_, value)| value.optional_data())
                .any(|value| reads_conditions(substituted_tokens(value)))
        };
        let written = [
            written[FONT_SIZE],
            written[LINE_HEIGHT].filter(|value| !reads_conditions(value) && !custom_properties_read_conditions()),
        ];
        let substitutes = |value: &StyleValueData| matches!(value, StyleValueData::Unresolved(unresolved) if unresolved.presence().has_any());
        if !written.iter().flatten().any(|value| substitutes(value)) {
            return None;
        }

        let store = sampled.map_or_else(|| store.clone(), |sampled| sampled.animation_overlay_over(Some(store)));
        let random_function_index = crate::css::parser::value_parser::RandomFunctionIndex::default();
        let mut parse_context = registry.parse_context(&random_function_index);
        parse_context.in_quirks_mode = inputs.in_quirks_mode;
        let media_environment = self.document_media.environment();
        let attributes = SubstitutionAttributes::of(
            &self.projection,
            self.substitution_attribute_element(node, pseudo),
            self.html_element_namespace,
        );
        let style_query = subject.inherited_style_query_inputs();
        let functions = subject.custom_functions();
        let random_base_value = |name: &[u16], element_shared: bool| subject.random_base_value(name, element_shared);
        let mut resolution_context = engine_resolution_context(
            &parse_context,
            Some(&store),
            parent_held.map(|store| &**store),
            registry,
            Some(&attributes),
            &media_environment,
            style_query.as_ref(),
            functions.as_ref(),
        );
        resolution_context.inputs.random_base_value = Some(&random_base_value);
        let mut environment = crate::css::custom_properties::prepare_var_resolution_environment(
            resolution_context.attributes,
            resolution_context.custom_functions,
        );
        let vertices: HashMap<usize, usize> = names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| Some((name.as_ref()?.raw(), FIRST_CUSTOM_PROPERTY + index)))
            .collect();
        let custom = names.iter().zip(cascaded).map(|(name, (_, value))| {
            let name = name.as_ref()?.with_fly_string(Clone::clone);
            Some((
                SubstitutedProperty::Custom(name),
                substituted_tokens(value.optional_data()?),
            ))
        });
        let longhands = [FONT_SIZE, LINE_HEIGHT].map(|vertex| {
            let property = match winning[vertex]?.optional_data()? {
                StyleValueData::PendingSubstitution {
                    original_shorthand,
                    original_shorthand_value,
                } => super::compute::written_shorthand_of_pending(*original_shorthand, original_shorthand_value).0,
                _ => [prop::FONT_SIZE, prop::LINE_HEIGHT][vertex],
            };
            Some((SubstitutedProperty::Longhand(property), written[vertex]?))
        });
        for (vertex, declaration) in longhands.into_iter().chain(custom).enumerate() {
            let Some((property, StyleValueData::Unresolved(unresolved))) = declaration else {
                continue;
            };
            if !unresolved.presence().has_any() {
                continue;
            }
            let reads = crate::css::custom_properties::custom_properties_a_substitution_reads(
                &resolution_context.inputs,
                property,
                unresolved,
                &mut environment,
            );
            edges[vertex].extend(reads.iter().filter_map(|name| vertices.get(&name.raw_identity())));
        }
        let on_a_cycle = nodes_on_a_cycle(&edges);
        let cyclic_longhands =
            [FONT_SIZE, LINE_HEIGHT].map(|vertex| winning[vertex].filter(|_| on_a_cycle[vertex]).cloned());
        if cyclic_longhands.iter().all(Option::is_none) {
            return None;
        }
        let mut cascaded = cascaded.to_vec();
        for ((_, value), _) in cascaded
            .iter_mut()
            .zip(&on_a_cycle[FIRST_CUSTOM_PROPERTY..])
            .filter(|(_, on_a_cycle)| **on_a_cycle)
        {
            *value = RetainedStyleValueData::from_owned(StyleValueData::GuaranteedInvalid);
        }
        Some(BrokenFontCycles {
            custom_declarations: cascaded,
            cyclic_longhands,
        })
    }

    /// The engine: the custom-property store of an element whose custom declarations cascaded to
    /// `cascaded`, resolved over the store its parent hands down, with `inherit` reading the
    /// store the parent holds. The parent's store where the element declares nothing new. A
    /// value of a custom property registered with a syntax stays as parsed, since the element's
    /// own lengths are not known yet: see `registered_custom_property_store`. A value reading
    /// `subject` itself, through `attr()`, `if()` or a custom function, makes the store the
    /// element's alone.
    pub(in crate::css::style) fn custom_property_store(
        &self,
        parent_store: Option<&Arc<CustomPropertyStore>>,
        parent_held: Option<&Arc<CustomPropertyStore>>,
        cascaded: &[(CustomDeclaration, RetainedStyleValueData)],
        stores: &mut StoreCache,
        subject: &dyn SubstitutingSubject,
    ) -> Option<Option<Arc<CustomPropertyStore>>> {
        if cascaded.is_empty() {
            return Some(parent_store.cloned());
        }
        let values = self.declared_custom_properties(parent_store, cascaded)?;
        if values.is_empty() {
            return Some(parent_store.cloned());
        }
        // A store holding what the element's environment held before gives way to that environment's store, which the
        // environment is named by.
        let (node, pseudo) = subject.target();
        let previous = |store: Option<Arc<CustomPropertyStore>>| {
            store.map(|store| {
                self.store_resolving_to_the_same_values(node, pseudo, &store)
                    .unwrap_or(store)
            })
        };
        if cascaded
            .iter()
            .any(|(_, value)| value_reads_substitution_subject(value.data()))
        {
            let (store, _) = self.resolve_custom_property_store(parent_store, parent_held, values, None, Some(subject));
            return Some(previous(store));
        }
        // What the store resolves to reads nothing of the element but these declarations and the
        // parent's store, so elements declaring the same values under the same store share one.
        let key = (
            parent_store.map_or(0, |store| Arc::as_ptr(store) as usize),
            parent_held.map_or(0, |store| Arc::as_ptr(store) as usize),
            values
                .iter()
                .map(|(name, important, value)| (*name, *important, *value as usize))
                .collect::<Vec<_>>(),
        );
        if let Some((_, store)) = stores.get(&key) {
            return Some(previous(store.clone()));
        }
        let (resolved, _) = self.resolve_custom_property_store(parent_store, parent_held, values, None, None);
        stores.insert(key, ([parent_store.cloned(), parent_held.cloned()], resolved.clone()));
        Some(previous(resolved))
    }

    /// The engine: the store an element holds once it computed to `computed`, where its custom
    /// declarations `cascaded` name a custom property registered with a syntax: the store
    /// `custom_property_store` resolves, with each such value computed against the element's
    /// own lengths, place among its siblings and color scheme, as its computed value is. What
    /// those values read joins what `computed` reads. Answers the store with whether its values
    /// drew random base values, which the element's longhands substituting them read. None where
    /// they name no such property, and the element holds the store it substituted against.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::css::style) fn registered_custom_property_store(
        &self,
        node: StyleNodeID,
        parent_store: Option<&Arc<CustomPropertyStore>>,
        parent_held: Option<&Arc<CustomPropertyStore>>,
        cascaded: &[(CustomDeclaration, RetainedStyleValueData)],
        computed: &mut super::compute::ComputedElement,
        subject: &dyn SubstitutingSubject,
        random_requests: &mut Vec<super::random_bases::RandomBaseRequest>,
    ) -> Option<(Option<Arc<CustomPropertyStore>>, bool)> {
        let inputs = &self.document_style_computation_inputs;
        let registry = inputs.custom_property_registry();
        if !registry.has_registrations()
            || !cascaded.iter().any(|(declared, _)| {
                self.declared_custom_property_name(declared.name)
                    .is_some_and(|name| name.with_fly_string(|name| registry.has_syntax(name)))
            })
        {
            return None;
        }
        let values = self.declared_custom_properties(parent_store, cascaded)?;
        if values.is_empty() {
            return Some((parent_store.cloned(), false));
        }
        let tree_counting = self
            .element_sibling_position(node)
            .map(|(count, index)| (u64::from(count), u64::from(index)));
        let color_scheme =
            u8::try_from(computed.value_facts.effective_color_scheme()).unwrap_or(inputs.preferred_color_scheme);
        // A container-relative length resolves against the element's query containers, which the
        // element's own lengths read only where its longhands use one.
        let mut length = computed.length;
        subject.apply_container_unit_bases(&mut length);
        let random_requests = std::cell::RefCell::new(random_requests);
        let drew_random_base_values = std::cell::Cell::new(false);
        let (store, reads) = self.resolve_custom_property_store(
            parent_store,
            parent_held,
            values,
            Some(RegisteredValueContext {
                length: &length,
                tree_counting,
                color_scheme,
                node,
                random_requests: &random_requests,
                drew_random_base_values: &drew_random_base_values,
            }),
            cascaded
                .iter()
                .any(|(_, value)| value_reads_substitution_subject(value.data()))
                .then_some(subject),
        );
        // A value reading the element's place among its siblings or its containers is the
        // element's alone.
        computed.reads.reads_sibling_position |= reads.sibling_position;
        computed.reads.container_units |= reads.container_unit_mask;
        computed.reads.reads_root_font = computed.reads.reads_root_font.max(reads.root_font);
        computed.reads.reads_font_metric_lengths |= reads.font_metrics;
        if reads.color_scheme {
            computed.reads.environment_reads |= crate::css::style::input_types::StyleEnvironment::COLOR_SCHEME;
        }
        if reads.viewport {
            computed
                .facts
                .add_dependency_flags(crate::css::computed_longhand_table::DEPENDS_ON_VIEWPORT_METRICS);
            computed.reads.environment_reads |= crate::css::style::input_types::StyleEnvironment::VIEWPORT;
        }
        computed.element_dependent |= reads.sibling_position || reads.container_unit_mask != 0;
        // A store holding what the element's environment held before gives way to that environment's store.
        let (target, pseudo) = subject.target();
        let store = store.map(|store| {
            self.store_resolving_to_the_same_values(target, pseudo, &store)
                .unwrap_or(store)
        });
        Some((store, drew_random_base_values.get()))
    }

    /// The engine: the custom properties `cascaded` declares over the store its element's parent
    /// hands down, leaving out each value the parent already holds by identity.
    fn declared_custom_properties(
        &self,
        parent_store: Option<&Arc<CustomPropertyStore>>,
        cascaded: &[(CustomDeclaration, RetainedStyleValueData)],
    ) -> Option<Vec<DeclaredCustomProperty>> {
        let parent = parent_store.map(|store| &**store);
        let mut values = Vec::with_capacity(cascaded.len());
        for (declared, value) in cascaded {
            let name = self.declared_custom_property_name(declared.name)?;
            if parent.is_some_and(|parent| parent.value_is_identical(name.raw(), value.pointer().cast())) {
                continue;
            }
            values.push((name.raw(), declared.important(), value.pointer().cast()));
        }
        Some(values)
    }

    /// Resolve the store of an element declaring `values`, with its registered values computed
    /// against the element's lengths, place among its siblings and color scheme where `computed`
    /// gives them, and left as parsed otherwise. Values substituting something of the element
    /// itself read it from `subject`.
    fn resolve_custom_property_store(
        &self,
        parent_store: Option<&Arc<CustomPropertyStore>>,
        parent_held: Option<&Arc<CustomPropertyStore>>,
        values: Vec<DeclaredCustomProperty>,
        computed: Option<RegisteredValueContext<'_, '_>>,
        subject: Option<&dyn SubstitutingSubject>,
    ) -> (
        Option<Arc<CustomPropertyStore>>,
        crate::css::custom_properties::RegisteredValueReads,
    ) {
        let inputs = &self.document_style_computation_inputs;
        // https://drafts.csswg.org/css-cascade-5/#inheriting
        // `inherit` takes the parent's value even of a property that does not inherit.
        let parent = parent_held.or(parent_store).map(|store| &**store);
        // SAFETY: The values are the program's and the element's interned values, live for the call.
        let cascaded_store = unsafe { CustomPropertyStore::cascaded_child(parent_store.cloned(), values) };
        let registry = inputs.custom_property_registry();
        let random_function_index = crate::css::parser::value_parser::RandomFunctionIndex::default();
        let mut parse_context = registry.parse_context(&random_function_index);
        parse_context.in_quirks_mode = inputs.in_quirks_mode;
        let media_environment = self.document_media.environment();
        // https://drafts.csswg.org/css-values-5/#attr-notation
        // https://drafts.csswg.org/css-values-5/#if-notation
        // https://drafts.csswg.org/css-mixins/#using-custom-functions
        let attributes = subject.map(|subject| {
            let (node, pseudo) = subject.target();
            SubstitutionAttributes::of(
                &self.projection,
                self.substitution_attribute_element(node, pseudo),
                self.html_element_namespace,
            )
        });
        let style_query = subject.and_then(SubstitutingSubject::style_query_inputs);
        let functions = subject.and_then(SubstitutingSubject::custom_functions);
        let mut references = subject
            .and_then(SubstitutingSubject::style_query_references)
            .map(std::cell::RefCell::borrow_mut);
        let random_base_value = |name: &[u16], element_shared: bool| {
            subject.map_or(0.0, |subject| subject.random_base_value(name, element_shared))
        };
        let mut resolution_context = engine_resolution_context(
            &parse_context,
            Some(&cascaded_store),
            parent,
            registry,
            attributes.as_ref(),
            &media_environment,
            style_query.as_ref(),
            functions.as_ref(),
        );
        resolution_context.inputs.random_base_value = subject.is_some().then_some(&random_base_value as _);
        resolution_context.style_query_dependencies = references.as_deref_mut();
        // https://drafts.csswg.org/css-values-5/#random-caching
        // A random function in a registered value computes against the base value its random
        // caching key draws once. The keys not drawn yet are drawn between passes, and the
        // element waits.
        let draw_random_base_value = |name: &[u16], element_shared: bool| {
            let Some(context) = &computed else {
                return 0.0;
            };
            context.drew_random_base_values.set(true);
            self.drawn_random_base_value(context.node, name, element_shared)
                .unwrap_or_else(|| {
                    context
                        .random_requests
                        .borrow_mut()
                        .push(super::random_bases::RandomBaseRequest {
                            node: context.node,
                            name: name.into(),
                            element_shared,
                        });
                    0.0
                })
        };
        let finalization = CustomPropertyFinalization {
            length: computed.as_ref().map(|context| context.length),
            tree_counting: computed.as_ref().and_then(|context| context.tree_counting),
            random_base_values: &[],
            color_scheme: computed.as_ref().map_or(0, |context| context.color_scheme),
            draw_random_base_value: computed.is_some().then_some(&draw_random_base_value as _),
        };
        let (store, reads) = resolve_declared_custom_properties(
            &cascaded_store,
            parent_store,
            parent_store.is_some(),
            &mut resolution_context,
            finalization,
        );
        (store.or_else(|| parent_store.cloned()), reads)
    }

    /// The engine: what the children of an element holding `store` inherit, where the element was
    /// handed `handed_down`: the store without the custom properties a registration keeps from
    /// inheriting.
    pub(in crate::css::style) fn inheritable_custom_property_store<'store>(
        &self,
        store: Option<&'store Arc<CustomPropertyStore>>,
        handed_down: Option<&'store Arc<CustomPropertyStore>>,
    ) -> Option<std::borrow::Cow<'store, Arc<CustomPropertyStore>>> {
        let store = store?;
        // A store handed down holds only what inherits.
        if handed_down.is_some_and(|handed_down| Arc::ptr_eq(handed_down, store)) {
            return Some(std::borrow::Cow::Borrowed(store));
        }
        let registry = self.document_style_computation_inputs.custom_property_registry();
        if !registry.has_non_inheriting_registrations() {
            return Some(std::borrow::Cow::Borrowed(store));
        }
        let Some(inheritable) = store.inheritable(registry) else {
            return Some(std::borrow::Cow::Borrowed(store));
        };
        // A store whose own values all stay with the element hands down what it was handed, which
        // keeps one store through a chain of elements declaring only such values.
        // NB: A caller that doesn't know what the element was handed gets the chain the store
        //     inherits through instead, which still holds every custom property of its ancestors.
        if inheritable.own_values.is_empty() {
            return match handed_down {
                Some(handed_down) => Some(std::borrow::Cow::Borrowed(handed_down)),
                None => inheritable.parent().cloned().map(std::borrow::Cow::Owned),
            };
        }
        Some(std::borrow::Cow::Owned(inheritable))
    }

    /// The engine: what a written value that waits on substitution substitutes to for `property`,
    /// against the element's custom-property store and the one it inherits.
    pub(in crate::css::style) fn substitute_value(
        &self,
        stores: CustomPropertyStores<'_>,
        property: u16,
        written: &RetainedStyleValueData,
    ) -> RetainedStyleValueData {
        let address = |store: Option<&Arc<CustomPropertyStore>>| store.map(Arc::as_ptr);
        let stores =
            match address(stores.own) != address(stores.own_of_font_longhands) && property_makes_own_font(property) {
                true => CustomPropertyStores {
                    own: stores.own_of_font_longhands,
                    ..stores
                },
                false => stores,
            };
        // NB: A fallback does not save a declaration on a cycle.
        if stores.broken_cycles.is_some_and(|broken| broken.invalidate(written)) {
            // NB: What the substitution reads decided that it is on one, so the element depends on that all the same.
            if value_reads_substitution_subject(written.data()) {
                self.substitute_for_subject(stores, property, written);
            }
            return RetainedStyleValueData::from_owned(crate::css::style_value::StyleValueData::GuaranteedInvalid);
        }
        // A value reading the element itself substitutes for the element alone.
        if value_reads_substitution_subject(written.data()) {
            return self.substitute_for_subject(stores, property, written);
        }
        // A substitution reads nothing of the element but its stores, which its descendants
        // mostly share, so each thread remembers what each value substituted to against them.
        let key = (
            std::ptr::from_ref(written.data()) as usize,
            property,
            stores.own.map_or(0, |store| Arc::as_ptr(store) as usize),
            stores.inherited.map_or(0, |store| Arc::as_ptr(store) as usize),
        );
        if let Some(entry) = stores.substitutions.borrow().by_stores.get(&key) {
            return entry.substituted.clone();
        }
        // What the value references, where every reference is visible and resolves to a value
        // whose identity is all there is to it. An `inherit()` reads the inherited store too.
        let references = (!value_reads_inherited_values(written.data()))
            .then(|| crate::css::style_value::custom_property_references(written.data()))
            .flatten()
            .filter(|(_, all_visible)| *all_visible)
            .and_then(|(names, _)| {
                names
                    .map(|name| {
                        stores.own.map_or(Some(0), |store| {
                            store.resolved_value_identity(&ak::Utf16FlyString::from_utf16(name))
                        })
                    })
                    .collect::<Option<smallvec::SmallVec<[usize; 4]>>>()
            })
            .map(|identities| (key.0, property, identities));
        let found = references
            .as_ref()
            .and_then(|references| stores.substitutions.borrow().by_references.get(references).cloned());
        if let Some(substituted) = found {
            stores
                .substitutions
                .borrow_mut()
                .insert_by_stores(key, stores, substituted.clone());
            return substituted;
        }
        let substituted = self.substitute_uncached(
            stores.own.map(Arc::as_ref),
            stores.inherited.map(Arc::as_ref),
            property,
            written,
        );
        let mut substitutions = stores.substitutions.borrow_mut();
        substitutions.insert_by_stores(key, stores, substituted.clone());
        if let Some(references) = references {
            substitutions.by_references.insert(references, substituted.clone());
        }
        substituted
    }

    fn substitute_uncached(
        &self,
        store: Option<&CustomPropertyStore>,
        inheritance_store: Option<&CustomPropertyStore>,
        property: u16,
        written: &RetainedStyleValueData,
    ) -> RetainedStyleValueData {
        let inputs = SubstitutionInputs {
            document: &self.document_style_computation_inputs,
            media: &self.document_media,
            attributes: None,
            style_query: None,
            style_query_references: None,
            functions: None,
            random_base_value: None,
        };
        substitute_against_stores(store, inheritance_store, &inputs, property, &[], written)
    }

    /// The engine: what a written value reading the element itself through `attr()`, `if()` or a
    /// custom function substitutes to for `property`, against the element's stores.
    fn substitute_for_subject(
        &self,
        stores: CustomPropertyStores<'_>,
        property: u16,
        written: &RetainedStyleValueData,
    ) -> RetainedStyleValueData {
        let (node, pseudo) = stores.subject.target();
        let functions = value_calls_custom_functions(written.data())
            .then(|| stores.subject.custom_functions())
            .flatten();
        let reads_attributes = value_reads_attributes(written.data())
            || functions.as_ref().is_some_and(|functions| functions.reads_attributes);
        let attributes = reads_attributes.then(|| {
            SubstitutionAttributes::of(
                &self.projection,
                self.substitution_attribute_element(node, pseudo),
                self.html_element_namespace,
            )
        });
        let reads_style_query_inputs = functions.is_some()
            || value_reads_conditions(written.data())
            || value_computes_element_numbers(written.data());
        let style_query = reads_style_query_inputs
            .then(|| style_query_inputs_for_property(stores.subject, property))
            .flatten();
        let random_base_value =
            |name: &[u16], element_shared: bool| stores.subject.random_base_value(name, element_shared);
        let inputs = SubstitutionInputs {
            document: &self.document_style_computation_inputs,
            media: &self.document_media,
            attributes: attributes.as_ref(),
            style_query: style_query.as_ref(),
            style_query_references: stores.subject.style_query_references(),
            functions: functions.as_ref(),
            random_base_value: Some(&random_base_value),
        };
        substitute_against_stores(
            stores.own.map(Arc::as_ref),
            stores.inherited.map(Arc::as_ref),
            &inputs,
            property,
            &[],
            written,
        )
    }
}
