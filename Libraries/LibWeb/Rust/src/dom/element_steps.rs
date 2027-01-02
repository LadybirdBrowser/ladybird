/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of each class of elements, in a table by class id, which the compiler builds from the classes that list
//! steps of their own here.
//!
//! Each entry holds, for each step, the Rust function that runs the step for elements of the class, or none where Rust
//! does not run it. For a step Rust does not run, the NODE_CLASS_HAS_* bit of the class tells whether its C++ class
//! has the step, which Rust then calls into C++ for, or has none, for which Rust does nothing. A class takes the steps
//! of the class it derives from, but for those that it lists here itself.

use super::tree::shadow_including_inclusive_descendants;
use crate::css::declaration_block::DeclaredProperty;

use smallvec::SmallVec;

use super::clone::CloneError;
use super::clone::Cloning;
use super::element::Element;
use super::element_kind_facts::HTML_ELEMENT_CATEGORIES;
use super::element_kind_facts::HTML_ELEMENT_IS_FORM_ASSOCIATED;
use super::element_objects::PayloadClass;
use super::event::EventRef;
use super::hooks::IsSubtreeRoot;
use super::insert::Inserter;
use super::insert::InsertionKind;
use super::node;
use super::node_class::NODE_CLASS_HAS_ACTIVATION_BEHAVIOR;
use super::node_class::NODE_CLASS_HAS_ADOPTING_STEPS;
use super::node_class::NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS;
use super::node_class::NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_INSERTION_STEPS;
use super::node_class::NODE_CLASS_HAS_MOVING_STEPS;
use super::node_class::NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_POST_CONNECTION_STEPS;
use super::node_class::NODE_CLASS_HAS_REMOVING_STEPS;
use super::node_class::NODE_CLASS_ID_COUNT;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::qualified_name::QualifiedNameImpl;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::slots;
use super::strings::BorrowedString;
use super::strings::StringField;
use super::svg_geometry_element;
use super::{content_blocker, element};
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style_value_arc::StyleValueArc;
use crate::html::attribute_change_steps;
use crate::html::base;
use crate::html::body::{self, append_link_color_hints};
use crate::html::box_kinds;
use crate::html::button;
use crate::html::data_list;
use crate::html::details;
use crate::html::dialog;
use crate::html::embed;
use crate::html::field_set;
use crate::html::focus::FocusChange;
use crate::html::form;
use crate::html::form_controls;
use crate::html::form_owner::is_form_associated_element;
use crate::html::frame;
use crate::html::frameset;
use crate::html::gauges;
use crate::html::html_canvas_element;
use crate::html::html_html_element;
use crate::html::html_image_element;
use crate::html::html_input_element;
use crate::html::html_text_area_element;
use crate::html::html_track_element;
use crate::html::html_video_element;
use crate::html::hyperlink;
use crate::html::iframe;
use crate::html::image;
use crate::html::image_button;
use crate::html::input_activation;
use crate::html::input_attributes;
use crate::html::input_shadow_tree;
use crate::html::input_state;
use crate::html::label;
use crate::html::legend;
use crate::html::link;
use crate::html::map;
use crate::html::marquee;
use crate::html::media;
use crate::html::meta;
use crate::html::navigable_container;
use crate::html::navigable_container::container_of_node_navigable;
use crate::html::object;
use crate::html::option;
use crate::html::output;
use crate::html::presentational_hints as html;
use crate::html::radio_button_group;
use crate::html::script;
use crate::html::select;
use crate::html::select_rendering;
use crate::html::selected_content;
use crate::html::source;
use crate::html::style_element;
use crate::html::summary;
use crate::html::template;
use crate::html::title;
use crate::mathml::presentational_hints as mathml;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::svg;
use crate::svg::conditional_processing::conditional_processing_attributes_evaluate_to_true;

/// Whether an attribute of an element, whose qualified name is given as the raw word of the interned string, is a
/// presentational hint for the element.
pub(crate) type IsPresentationalHintStep = fn(Element<'_>, usize) -> bool;

/// Appends the presentational hints of the attributes of an element.
pub(crate) type PresentationalHintsStep = fn(Element<'_>, &mut PresentationalHints);

/// The attribute change steps of a class, which run after those of every element and every HTML element, for a change
/// to the attribute of an element whose qualified name is given, from the old value given, or none where the element
/// had no such attribute, which changes its value where the flag says so.
/// https://dom.spec.whatwg.org/#concept-element-attributes-change-ext
pub(crate) type AttributeChangeStep =
    fn(&mut MayRunScript<'_>, NodeRef, &QualifiedNameImpl, Option<BorrowedString>, bool);

/// The insertion steps of a class, which run after those of every node, every element and every HTML element, with the
/// inserted node.
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(crate) type InsertionStep = fn(&mut MayRunScript<'_>, NodeRef);

/// The removing steps of a class, which run after those of every node, every element and every HTML element, with the
/// removed node, isSubtreeRoot, oldAncestor, the parent that the removed subtree left, and the root of oldAncestor.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(crate) type RemovingStep = fn(&mut TreeChange<'_, '_>, NodeRef, IsSubtreeRoot, NodeRef, NodeRef);

/// The moving steps of a class, which run after those of every node, every element and every HTML element, with the
/// moved node, isSubtreeRoot, and oldAncestor, the parent that the moved subtree left.
/// https://dom.spec.whatwg.org/#concept-node-move-ext
pub(crate) type MovingStep = fn(&mut TreeChange<'_, '_>, NodeRef, IsSubtreeRoot, NodeRef);

/// The children changed steps of a class, which run after those of every node and every element, with the node whose
/// children changed, the kind of the change, and the child that was removed and its old previous sibling where the change
/// removed one child.
/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
pub(crate) type ChildrenChangedStep =
    fn(&mut MayRunScript<'_>, NodeRef, ChildrenChangeKind, Option<NodeRef>, Option<NodeRef>);

/// The kind of a change to the children of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChildrenChangeKind {
    /// A child was inserted.
    Inserted,
    /// A child was removed.
    Removal,
    /// All children were removed.
    AllChildrenRemoved,
    /// The data of a CharacterData child changed.
    Mutation,
}

/// What an activation behavior needs to know about the target of its event, as it was before listeners ran.
#[derive(Clone, Copy)]
pub(crate) struct ActivationEventTarget {
    /// The target relative to the tree of the activated element. The event has another one, or none, once it was
    /// dispatched out of a shadow tree.
    pub(crate) node: Option<NodeRef>,
    /// Whether the target was an interactive content descendant of the activated element, if that is a label element.
    pub(crate) is_interactive_label_descendant: bool,
}

/// The activation behavior of a class, with the element, the event, and what is known of its target. Every element of
/// a class that has activation behavior has it, unless the class says which have it, see HasActivationBehaviorStep.
/// https://dom.spec.whatwg.org/#eventtarget-activation-behavior
pub(crate) type ActivationBehaviorStep = fn(&mut MayRunScript<'_>, NodeRef, EventRef, ActivationEventTarget);
/// Whether an element of a class with activation behavior has it.
pub(crate) type HasActivationBehaviorStep = fn(&MainThread<'_>, NodeRef) -> bool;
/// The legacy-pre-activation behavior or the legacy-canceled-activation behavior of a class with activation behavior,
/// with the element.
/// https://dom.spec.whatwg.org/#eventtarget-legacy-pre-activation-behavior
pub(crate) type LegacyActivationStep = fn(&mut MayRunScript<'_>, NodeRef);

/// The creation steps of a class, which run for a new element of the class once Rust made it, before anything else can
/// reach it.
pub(crate) type CreationStep = fn(&mut MainThread<'_>, NodeRef);

/// The cloning steps of a class, which run after those of every element, with the node, the copy, subtree, the
/// clone they are part of, and the list of nodes the clone roots, which they leave as they found it unless they fail.
/// https://dom.spec.whatwg.org/#concept-node-clone-ext
pub(crate) type CloningStep =
    fn(&mut MayRunScript<'_>, &mut Cloning<'_>, NodeRef, NodeRef, bool, &mut RootedNodes<'_>) -> Result<(), CloneError>;

/// The adopting steps of a class, which run after those of every node, every element and every HTML element, with the
/// adopted node and its old document.
/// https://dom.spec.whatwg.org/#concept-node-adopt-ext
pub(crate) type AdoptingStep = fn(&mut TreeChange<'_, '_>, NodeRef, NodeRef);

/// What an element of a class does once the collector found it dead, before anything is destroyed.
pub(crate) type Finalizer = fn(NodeRef);

/// The reset algorithm of a class of resettable elements, with the element.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset-control
pub(crate) type ResetStep = fn(&mut MayRunScript<'_>, NodeRef);

/// The value of an element of a class whose value Rust works out, where it has one, which is also its optional value,
/// or none, where its value is the empty string and its optional value null.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
pub(crate) type FormValueStep = fn(&mut MayRunScript<'_>, NodeRef) -> Option<ak::Utf16String>;

pub(crate) type FocusChangeStep = fn(&mut MayRunScript<'_>, NodeRef, FocusChange);
/// Runs once the computed properties of the element changed.
pub(crate) type ComputedPropertiesChangeStep = fn(&mut MayRunScript<'_>, NodeRef);

/// What the insertion steps, the post-connection steps and the children changed steps of a class come to where its
/// elements are part of a page that is loaded from a file, see InsertionKind::LoadedPage.
#[derive(Clone, Copy)]
pub(crate) enum ClassStepsInLoadedPage {
    /// The insertion steps run, as they only work out what follows from where the element is.
    InsertionSteps,
    /// This runs in place of the insertion steps, which would also do what the page has seen them do already.
    Instead(InsertionStep),
    /// Nothing runs. Whatever the steps led to was over when the page was saved, or comes back with the page.
    Nothing,
    /// The elements have something that neither the tree tells nor a file has a place for, whatever steps they have. A
    /// page with such an element must not be saved.
    Unsupported,
}

/// Which principal box an element of a class asks for, before its computed style has a say.
#[derive(Clone, Copy)]
pub(crate) enum BoxKindStep {
    /// Every element of the class asks for this box.
    Is(ElementBoxKind),
    /// The function works out the box from the element.
    Of(fn(Element<'_>) -> ElementBoxKind),
}

/// The steps that Rust runs for a class of elements.
///
/// Those without a token run no script, and update no style or layout.
/// Only a ScriptHook can run script, or update style or layout.
#[derive(Clone, Copy)]
pub(crate) struct ElementSteps {
    pub(crate) is_presentational_hint: Option<IsPresentationalHintStep>,
    pub(crate) presentational_hints: Option<PresentationalHintsStep>,
    /// The box an element of a class that Rust has none for asks for is the one its C++ class works out, or else the
    /// one its computed display decides.
    pub(crate) box_kind: Option<BoxKindStep>,
    pub(crate) attribute_change_steps: Option<AttributeChangeStep>,
    /// Whether the attribute change steps of the class run before the attribute change steps of every element,
    /// which tell the style engine of the change, as the steps decide state that the style engine reads then. Those of
    /// other classes run after them.
    pub(crate) attribute_change_steps_precede_base: bool,
    /// Whether the steps only act on a parent or ancestor of the element.
    pub(crate) attribute_change_steps_need_parent: bool,
    /// Whether the class's own attribute change steps do nothing for id and class.
    pub(crate) attribute_change_steps_ignore_id_and_class: bool,
    /// The insertion steps, the removing steps and the moving steps of a class, which its C++ class forwards to, see
    /// RUST_FORWARDED_STEPS. Those of a class that Rust has none for are those of its C++ class.
    pub(crate) insertion_steps: Option<InsertionStep>,
    pub(crate) removing_steps: Option<RemovingStep>,
    pub(crate) moving_steps: Option<MovingStep>,
    /// The post-connection steps of a class.
    pub(crate) post_connection_steps: Option<InsertionStep>,
    /// The children changed steps of a class, which run after those of every element.
    pub(crate) children_changed_steps: Option<ChildrenChangedStep>,
    /// Every class with insertion steps, post-connection steps or children changed steps has this.
    pub(crate) in_loaded_page: Option<ClassStepsInLoadedPage>,
    /// The activation behavior of a class.
    pub(crate) activation_behavior: Option<ActivationBehaviorStep>,
    /// Which elements of a class with activation behavior have it, or none where all of them do.
    pub(crate) has_activation_behavior: Option<HasActivationBehaviorStep>,
    /// The legacy-pre-activation behavior and the legacy-canceled-activation behavior of a class with activation
    /// behavior, if it has them.
    pub(crate) legacy_activation_behaviors: Option<(LegacyActivationStep, LegacyActivationStep)>,
    /// The adopting steps of a class, which its C++ class forwards to, see RUST_FORWARDED_STEPS. Those of a class that
    /// Rust has none for are those of its C++ class.
    pub(crate) adopting_steps: Option<AdoptingStep>,
    /// The cloning steps of a class.
    pub(crate) cloning_steps: Option<CloningStep>,
    /// The creation steps of a class, which Rust runs as it makes an element of the class. C++ has none for a class
    /// whose objects Rust defines.
    pub(crate) creation_steps: Option<CreationStep>,
    /// The finalizer of a class whose C++ class is a shell, see element_objects.rs.
    pub(crate) finalizer: Option<Finalizer>,
    /// The reset algorithm of a class of resettable elements, which html/form_controls.rs runs.
    pub(crate) reset_algorithm: Option<ResetStep>,
    /// The clear algorithm of a class of resettable elements, which html/form_controls.rs runs. Where Rust has a reset
    /// algorithm for a class but no clear algorithm, the clear algorithm invokes the reset algorithm.
    /// https://w3c.github.io/webdriver/#dfn-clear-algorithm
    pub(crate) clear_algorithm: Option<ResetStep>,
    /// The value of the elements of a class, which C++ asks for as it constructs the entry list of a form and wherever
    /// else it reads the value or the optional value of a form control.
    pub(crate) form_value: Option<FormValueStep>,
    pub(crate) focus_change_steps: Option<FocusChangeStep>,
    pub(crate) computed_properties_change_steps: Option<ComputedPropertiesChangeStep>,
    /// The state that the elements of a class keep in Rust, for a class whose C++ class is a shell over
    /// HTML::HTMLElement, and from which no class derives, see element_objects.rs.
    pub(crate) payload: Option<&'static PayloadClass>,
}

impl ElementSteps {
    /// The steps of a class for which Rust runs none.
    pub(crate) const NONE: Self = Self {
        is_presentational_hint: None,
        presentational_hints: None,
        box_kind: None,
        attribute_change_steps: None,
        attribute_change_steps_precede_base: false,
        attribute_change_steps_need_parent: false,
        attribute_change_steps_ignore_id_and_class: false,
        insertion_steps: None,
        removing_steps: None,
        moving_steps: None,
        post_connection_steps: None,
        children_changed_steps: None,
        in_loaded_page: None,
        activation_behavior: None,
        has_activation_behavior: None,
        legacy_activation_behaviors: None,
        adopting_steps: None,
        cloning_steps: None,
        creation_steps: None,
        finalizer: None,
        reset_algorithm: None,
        clear_algorithm: None,
        form_value: None,
        focus_change_steps: None,
        computed_properties_change_steps: None,
        payload: None,
    };

    /// The steps of a class whose elements all ask for the box `box_kind`, and for which Rust runs no other step.
    const fn box_kind(box_kind: ElementBoxKind) -> Self {
        Self::NONE.with_box_kind(BoxKindStep::Is(box_kind))
    }

    /// These steps, with `attribute_change_steps` as the attribute change steps.
    const fn with_attribute_change_steps(self, attribute_change_steps: AttributeChangeStep) -> Self {
        Self {
            attribute_change_steps: Some(attribute_change_steps),
            ..self
        }
    }

    /// These steps, with `attribute_change_steps` as the attribute change steps, which run before the attribute
    /// change steps of every element, see attribute_change_steps_precede_base.
    const fn with_attribute_change_steps_before_base(self, attribute_change_steps: AttributeChangeStep) -> Self {
        Self {
            attribute_change_steps: Some(attribute_change_steps),
            attribute_change_steps_precede_base: true,
            ..self
        }
    }

    const fn requiring_parent(self) -> Self {
        assert!(self.attribute_change_steps.is_some());
        Self {
            attribute_change_steps_need_parent: true,
            ..self
        }
    }

    const fn ignoring_id_and_class(self) -> Self {
        assert!(self.attribute_change_steps.is_some());
        Self {
            attribute_change_steps_ignore_id_and_class: true,
            ..self
        }
    }

    /// These steps, with `insertion_steps` as the insertion steps.
    const fn with_insertion_steps(self, insertion_steps: InsertionStep) -> Self {
        Self {
            insertion_steps: Some(insertion_steps),
            ..self
        }
    }

    /// These steps, with `removing_steps` as the removing steps.
    const fn with_removing_steps(self, removing_steps: RemovingStep) -> Self {
        Self {
            removing_steps: Some(removing_steps),
            ..self
        }
    }

    /// These steps, with `moving_steps` as the moving steps.
    const fn with_moving_steps(self, moving_steps: MovingStep) -> Self {
        Self {
            moving_steps: Some(moving_steps),
            ..self
        }
    }

    /// These steps, with `post_connection_steps` as the post-connection steps.
    const fn with_post_connection_steps(self, post_connection_steps: InsertionStep) -> Self {
        Self {
            post_connection_steps: Some(post_connection_steps),
            ..self
        }
    }

    /// These steps, with `children_changed_steps` as the children changed steps.
    const fn with_children_changed_steps(self, children_changed_steps: ChildrenChangedStep) -> Self {
        Self {
            children_changed_steps: Some(children_changed_steps),
            ..self
        }
    }

    fn insertion_steps_in_loaded_page(&self) -> Option<InsertionStep> {
        match self.in_loaded_page? {
            ClassStepsInLoadedPage::InsertionSteps => self.insertion_steps,
            ClassStepsInLoadedPage::Instead(insertion_steps) => Some(insertion_steps),
            ClassStepsInLoadedPage::Nothing => None,
            ClassStepsInLoadedPage::Unsupported => unreachable!("loaded_page.rs takes no such element"),
        }
    }

    /// These steps, with `in_loaded_page` as what they come to in a loaded page.
    pub(crate) const fn in_loaded_page(self, in_loaded_page: ClassStepsInLoadedPage) -> Self {
        Self {
            in_loaded_page: Some(in_loaded_page),
            ..self
        }
    }

    /// These steps, with `activation_behavior` as the activation behavior.
    const fn with_activation_behavior(self, activation_behavior: ActivationBehaviorStep) -> Self {
        Self {
            activation_behavior: Some(activation_behavior),
            ..self
        }
    }

    /// These steps, with `activation_behavior` as the activation behavior of the elements for which
    /// `has_activation_behavior` holds.
    const fn with_activation_behavior_where(
        self,
        activation_behavior: ActivationBehaviorStep,
        has_activation_behavior: HasActivationBehaviorStep,
    ) -> Self {
        Self {
            activation_behavior: Some(activation_behavior),
            has_activation_behavior: Some(has_activation_behavior),
            ..self
        }
    }

    /// These steps, with `legacy_pre_activation_behavior` and `legacy_canceled_activation_behavior` as the
    /// legacy-pre-activation behavior and the legacy-canceled-activation behavior.
    const fn with_legacy_activation_behaviors(
        self,
        legacy_pre_activation_behavior: LegacyActivationStep,
        legacy_canceled_activation_behavior: LegacyActivationStep,
    ) -> Self {
        Self {
            legacy_activation_behaviors: Some((legacy_pre_activation_behavior, legacy_canceled_activation_behavior)),
            ..self
        }
    }

    /// These steps, with `adopting_steps` as the adopting steps.
    const fn with_adopting_steps(self, adopting_steps: AdoptingStep) -> Self {
        Self {
            adopting_steps: Some(adopting_steps),
            ..self
        }
    }

    /// These steps, with `finalizer` as the finalizer.
    const fn with_finalizer(self, finalizer: Finalizer) -> Self {
        Self {
            finalizer: Some(finalizer),
            ..self
        }
    }

    /// These steps, with `cloning_steps` as the cloning steps.
    const fn with_cloning_steps(self, cloning_steps: CloningStep) -> Self {
        Self {
            cloning_steps: Some(cloning_steps),
            ..self
        }
    }

    /// These steps, with `creation_steps` as the creation steps.
    const fn with_creation_steps(self, creation_steps: CreationStep) -> Self {
        Self {
            creation_steps: Some(creation_steps),
            ..self
        }
    }

    /// These steps, with `reset_algorithm` as the reset algorithm.
    const fn with_reset_algorithm(self, reset_algorithm: ResetStep) -> Self {
        Self {
            reset_algorithm: Some(reset_algorithm),
            ..self
        }
    }

    /// These steps, with `clear_algorithm` as the clear algorithm.
    const fn with_clear_algorithm(self, clear_algorithm: ResetStep) -> Self {
        Self {
            clear_algorithm: Some(clear_algorithm),
            ..self
        }
    }

    /// These steps, with `form_value` as the value of the elements.
    const fn with_form_value(self, form_value: FormValueStep) -> Self {
        Self {
            form_value: Some(form_value),
            ..self
        }
    }

    /// These steps, with those that every class of navigable containers has.
    const fn as_navigable_container(self) -> Self {
        self.with_creation_steps(navigable_container::creation_steps)
            .with_finalizer(navigable_container::finalize)
    }

    const fn with_focus_change_steps(self, focus_change_steps: FocusChangeStep) -> Self {
        Self {
            focus_change_steps: Some(focus_change_steps),
            ..self
        }
    }

    const fn with_computed_properties_change_steps(
        self,
        computed_properties_change_steps: ComputedPropertiesChangeStep,
    ) -> Self {
        Self {
            computed_properties_change_steps: Some(computed_properties_change_steps),
            ..self
        }
    }

    /// These steps, for the elements of a class whose state is `payload`.
    const fn with_payload(self, payload: &'static PayloadClass) -> Self {
        Self {
            payload: Some(payload),
            ..self
        }
    }

    /// These steps, with `box_kind` as the box kind step.
    const fn with_box_kind(self, box_kind: BoxKindStep) -> Self {
        Self {
            box_kind: Some(box_kind),
            ..self
        }
    }
}

/// The classes that list steps of their own, in the order of their ids, which puts each class after those it derives
/// from.
///
/// NB: A class whose C++ class works out the box its elements ask for is listed without Rust steps where it would take
///     those of the class it derives from.
const LISTED_CLASSES: &[(NodeClassId, ElementSteps)] = &[
    (
        NodeClassId::HTMLElement,
        ElementSteps::NONE.with_box_kind(BoxKindStep::Of(box_kinds::html_element)),
    ),
    (
        NodeClassId::HTMLAnchorElement,
        ElementSteps::NONE
            .with_payload(&hyperlink::ANCHOR_PAYLOAD)
            .with_attribute_change_steps(hyperlink::attribute_change_steps)
            .ignoring_id_and_class()
            .with_activation_behavior_where(hyperlink::activation_behavior, hyperlink::has_activation_behavior),
    ),
    (
        NodeClassId::HTMLAreaElement,
        ElementSteps::NONE
            .with_payload(&hyperlink::AREA_PAYLOAD)
            .with_attribute_change_steps(hyperlink::attribute_change_steps)
            .ignoring_id_and_class()
            .with_insertion_steps(map::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_removing_steps(map::removing_steps)
            .with_focus_change_steps(map::area_focus_change_steps)
            .with_activation_behavior_where(hyperlink::activation_behavior, hyperlink::has_activation_behavior),
    ),
    (
        NodeClassId::HTMLBRElement,
        html::BR.with_box_kind(BoxKindStep::Is(ElementBoxKind::Break)),
    ),
    (
        NodeClassId::HTMLBaseElement,
        ElementSteps::NONE
            .with_attribute_change_steps(base::attribute_change_steps)
            .ignoring_id_and_class()
            .with_insertion_steps(base::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Instead(base::insertion_steps_in_loaded_page))
            .with_removing_steps(base::removing_steps)
            .with_moving_steps(base::moving_steps),
    ),
    (
        NodeClassId::HTMLBodyElement,
        html::BODY
            .with_attribute_change_steps(body::attribute_change_steps)
            .with_moving_steps(body::moving_steps),
    ),
    (
        NodeClassId::HTMLButtonElement,
        ElementSteps::NONE
            .with_creation_steps(button::creation_steps)
            .with_attribute_change_steps(button::attribute_change_steps)
            .ignoring_id_and_class()
            .with_activation_behavior(button::activation_behavior)
            .with_form_value(button::optional_value)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (
        NodeClassId::HTMLCanvasElement,
        html::CANVAS
            .with_box_kind(BoxKindStep::Is(ElementBoxKind::Canvas))
            .with_creation_steps(html_canvas_element::creation_steps)
            .with_finalizer(html_canvas_element::finalize)
            .with_attribute_change_steps(html_canvas_element::attribute_change_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (
        NodeClassId::HTMLDataListElement,
        ElementSteps::NONE
            .with_attribute_change_steps(data_list::attribute_change_steps)
            .with_insertion_steps(data_list::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(data_list::removing_steps)
            .with_children_changed_steps(data_list::children_changed_steps),
    ),
    (
        NodeClassId::HTMLDetailsElement,
        ElementSteps::NONE
            .with_payload(&details::PAYLOAD)
            .with_insertion_steps(details::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_attribute_change_steps(details::attribute_change_steps)
            .with_children_changed_steps(details::children_changed_steps),
    ),
    (
        NodeClassId::HTMLDialogElement,
        ElementSteps::NONE
            .with_payload(&dialog::PAYLOAD)
            .with_insertion_steps(dialog::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(dialog::removing_steps)
            .with_attribute_change_steps(dialog::attribute_change_steps)
            .ignoring_id_and_class(),
    ),
    (NodeClassId::HTMLDivElement, html::DIV_OR_PARAGRAPH),
    (
        NodeClassId::HTMLFieldSetElement,
        ElementSteps::box_kind(ElementBoxKind::FieldSet)
            .with_attribute_change_steps(field_set::attribute_change_steps)
            .ignoring_id_and_class()
            .with_insertion_steps(field_set::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_children_changed_steps(field_set::children_changed_steps),
    ),
    (NodeClassId::HTMLFontElement, html::FONT),
    (
        NodeClassId::HTMLFormElement,
        ElementSteps::NONE
            .with_payload(&form::PAYLOAD)
            .with_attribute_change_steps(form::attribute_change_steps)
            .with_insertion_steps(form::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_removing_steps(form::removing_steps),
    ),
    (
        NodeClassId::HTMLFrameSetElement,
        ElementSteps::box_kind(ElementBoxKind::FrameSet)
            .with_attribute_change_steps(frameset::attribute_change_steps)
            .with_moving_steps(body::moving_steps)
            .with_children_changed_steps(frameset::children_changed_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (NodeClassId::HTMLHRElement, html::HR),
    (NodeClassId::HTMLHeadingElement, html::HEADING),
    (
        NodeClassId::HTMLHtmlElement,
        ElementSteps::NONE
            .with_children_changed_steps(html_html_element::children_changed_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Nothing),
    ),
    (
        NodeClassId::HTMLImageElement,
        html::IMAGE
            .with_box_kind(BoxKindStep::Of(html_image_element::box_kind))
            .with_payload(&image::PAYLOAD)
            .with_creation_steps(html_image_element::creation_steps)
            .with_insertion_steps(html_image_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(html_image_element::removing_steps)
            .with_moving_steps(html_image_element::moving_steps)
            .with_attribute_change_steps(image::attribute_change_steps)
            .with_adopting_steps(html_image_element::adopting_steps)
            .with_finalizer(html_image_element::finalize),
    ),
    (
        NodeClassId::HTMLLIElement,
        html::LI
            .with_attribute_change_steps(attribute_change_steps::li)
            .requiring_parent()
            .ignoring_id_and_class(),
    ),
    (
        NodeClassId::HTMLLabelElement,
        ElementSteps::NONE.with_activation_behavior(label::activation_behavior),
    ),
    (
        NodeClassId::HTMLLegendElement,
        ElementSteps::box_kind(ElementBoxKind::Legend)
            .with_insertion_steps(legend::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_moving_steps(legend::moving_steps),
    ),
    (
        NodeClassId::HTMLLinkElement,
        ElementSteps::NONE
            .with_payload(&link::PAYLOAD)
            .with_attribute_change_steps(link::attribute_change_steps)
            .with_insertion_steps(link::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(link::removing_steps)
            .with_moving_steps(link::moving_steps)
            .with_adopting_steps(link::adopting_steps),
    ),
    (
        NodeClassId::HTMLMapElement,
        ElementSteps::NONE
            .with_attribute_change_steps(map::attribute_change_steps)
            .with_insertion_steps(map::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_removing_steps(map::removing_steps),
    ),
    (
        NodeClassId::HTMLMarqueeElement,
        html::MARQUEE
            .with_payload(&marquee::PAYLOAD)
            .with_insertion_steps(marquee::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(marquee::removing_steps)
            .with_attribute_change_steps(marquee::attribute_change_steps),
    ),
    (
        NodeClassId::HTMLAudioElement,
        ElementSteps::box_kind(ElementBoxKind::Audio)
            .with_payload(&media::AUDIO_PAYLOAD)
            .with_creation_steps(media::creation_steps)
            .with_finalizer(media::finalize)
            .with_removing_steps(media::removing_steps)
            .with_adopting_steps(media::adopting_steps)
            .with_children_changed_steps(media::children_changed_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_attribute_change_steps(media::attribute_change_steps),
    ),
    (
        NodeClassId::HTMLVideoElement,
        html::VIDEO
            .with_box_kind(BoxKindStep::Is(ElementBoxKind::Video))
            .with_payload(&html_video_element::PAYLOAD)
            .with_creation_steps(media::creation_steps)
            .with_finalizer(html_video_element::finalize)
            .with_removing_steps(media::removing_steps)
            .with_adopting_steps(html_video_element::adopting_steps)
            .with_children_changed_steps(media::children_changed_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_attribute_change_steps(html_video_element::attribute_change_steps),
    ),
    (
        NodeClassId::HTMLMetaElement,
        ElementSteps::NONE
            .with_attribute_change_steps(meta::attribute_change_steps)
            .with_insertion_steps(meta::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Instead(meta::insertion_steps_in_loaded_page))
            .with_removing_steps(meta::removing_steps),
    ),
    (
        NodeClassId::HTMLMeterElement,
        ElementSteps::NONE
            .with_payload(&gauges::METER_PAYLOAD)
            .with_attribute_change_steps(gauges::meter_attribute_change_steps)
            .with_insertion_steps(gauges::meter_insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_computed_properties_change_steps(gauges::computed_properties_changed),
    ),
    (NodeClassId::HTMLOListElement, html::OLIST),
    (
        NodeClassId::HTMLOptGroupElement,
        ElementSteps::NONE
            .with_attribute_change_steps(attribute_change_steps::optgroup)
            .requiring_parent(),
    ),
    (
        NodeClassId::HTMLOptionElement,
        ElementSteps::NONE
            .with_payload(&option::PAYLOAD)
            .with_attribute_change_steps(option::attribute_change_steps)
            .with_insertion_steps(option::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(option::removing_steps)
            .with_moving_steps(option::moving_steps)
            .with_children_changed_steps(option::children_changed_steps)
            .with_form_value(option::form_value),
    ),
    (
        NodeClassId::HTMLOutputElement,
        ElementSteps::NONE
            .with_payload(&output::PAYLOAD)
            .with_attribute_change_steps(output::attribute_change_steps)
            .ignoring_id_and_class()
            .with_reset_algorithm(output::reset_algorithm)
            .with_clear_algorithm(output::clear_algorithm)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (NodeClassId::HTMLParagraphElement, html::DIV_OR_PARAGRAPH),
    (NodeClassId::HTMLPreElement, html::PRE),
    (
        NodeClassId::HTMLProgressElement,
        ElementSteps::NONE
            .with_payload(&gauges::PROGRESS_PAYLOAD)
            .with_attribute_change_steps(gauges::progress_attribute_change_steps)
            .with_insertion_steps(gauges::progress_insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_computed_properties_change_steps(gauges::computed_properties_changed),
    ),
    (
        NodeClassId::HTMLScriptElement,
        ElementSteps::NONE
            .with_payload(&script::PAYLOAD)
            .with_attribute_change_steps(script::attribute_change_steps)
            .with_post_connection_steps(script::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Nothing)
            .with_children_changed_steps(script::children_changed_steps)
            .with_adopting_steps(script::adopting_steps)
            .with_cloning_steps(script::cloning_steps),
    ),
    (
        NodeClassId::HTMLSelectElement,
        html::SELECT
            .with_payload(&select::PAYLOAD)
            .with_attribute_change_steps(select::attribute_change_steps)
            .ignoring_id_and_class()
            .with_insertion_steps(select_rendering::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(select_rendering::removing_steps)
            .with_children_changed_steps(select_rendering::children_changed_steps)
            .with_focus_change_steps(select_rendering::focus_change_steps)
            .with_computed_properties_change_steps(select_rendering::computed_properties_changed)
            .with_activation_behavior(select_rendering::activation_behavior)
            .with_reset_algorithm(select::reset_algorithm)
            .with_form_value(select::form_value),
    ),
    (
        NodeClassId::HTMLSelectedContentElement,
        ElementSteps::NONE
            .with_removing_steps(selected_content::removing_steps)
            .with_post_connection_steps(selected_content::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (
        NodeClassId::HTMLSlotElement,
        ElementSteps::NONE.with_payload(&slots::PAYLOAD),
    ),
    (
        NodeClassId::HTMLSourceElement,
        ElementSteps::NONE
            .with_attribute_change_steps(source::attribute_change_steps)
            .with_insertion_steps(source::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(source::removing_steps)
            .with_moving_steps(source::moving_steps),
    ),
    (
        NodeClassId::HTMLStyleElement,
        ElementSteps::NONE
            .with_box_kind(BoxKindStep::Of(box_kinds::html_element))
            .with_payload(&style_element::PAYLOAD)
            .with_attribute_change_steps(style_element::attribute_change_steps)
            .with_insertion_steps(style_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Nothing)
            .with_removing_steps(style_element::removing_steps)
            .with_moving_steps(style_element::moving_steps)
            .with_children_changed_steps(style_element::children_changed_steps)
            .with_adopting_steps(style_element::adopting_steps),
    ),
    (
        NodeClassId::HTMLSummaryElement,
        ElementSteps::NONE.with_activation_behavior(summary::activation_behavior),
    ),
    (NodeClassId::HTMLTableCaptionElement, html::TABLE_CAPTION),
    (NodeClassId::HTMLTableCellElement, html::TABLE_CELL),
    (NodeClassId::HTMLTableColElement, html::TABLE_COL),
    (NodeClassId::HTMLTableElement, html::TABLE),
    (NodeClassId::HTMLTableRowElement, html::TABLE_SECTION_OR_ROW),
    (NodeClassId::HTMLTableSectionElement, html::TABLE_SECTION_OR_ROW),
    (
        NodeClassId::HTMLTemplateElement,
        ElementSteps::NONE
            .with_payload(&template::PAYLOAD)
            .with_creation_steps(template::creation_steps)
            .with_cloning_steps(template::cloning_steps)
            .with_adopting_steps(template::adopting_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (
        NodeClassId::HTMLTitleElement,
        ElementSteps::NONE
            .with_insertion_steps(title::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_removing_steps(title::removing_steps)
            .with_children_changed_steps(title::children_changed_steps),
    ),
    (
        NodeClassId::HTMLTrackElement,
        ElementSteps::NONE
            .with_payload(&html_track_element::PAYLOAD)
            .with_creation_steps(html_track_element::creation_steps)
            .with_attribute_change_steps(html_track_element::attribute_change_steps)
            .with_insertion_steps(html_track_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(html_track_element::removing_steps)
            .with_moving_steps(html_track_element::moving_steps),
    ),
    (NodeClassId::HTMLUListElement, html::ULIST),
    (
        NodeClassId::HTMLInputElement,
        html::INPUT
            .with_box_kind(BoxKindStep::Of(box_kinds::input))
            .with_payload(&html_input_element::PAYLOAD)
            .with_creation_steps(html_input_element::creation_steps)
            .with_insertion_steps(html_input_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(html_input_element::removing_steps)
            .with_moving_steps(html_input_element::moving_steps)
            .with_focus_change_steps(html_input_element::focus_change_steps)
            .with_computed_properties_change_steps(input_shadow_tree::computed_properties_changed)
            .with_activation_behavior_where(
                input_activation::activation_behavior,
                input_activation::has_activation_behavior,
            )
            .with_legacy_activation_behaviors(
                radio_button_group::legacy_pre_activation_behavior,
                radio_button_group::legacy_canceled_activation_behavior,
            )
            .with_attribute_change_steps_before_base(input_attributes::attribute_change_steps)
            .ignoring_id_and_class()
            .with_reset_algorithm(input_state::reset_algorithm)
            .with_clear_algorithm(input_state::clear_algorithm)
            .with_cloning_steps(input_state::cloning_steps)
            .with_form_value(input_state::form_value)
            .with_adopting_steps(image_button::adopting_steps)
            .with_finalizer(image_button::finalize),
    ),
    (
        NodeClassId::HTMLTextAreaElement,
        html::TEXT_AREA
            .with_box_kind(BoxKindStep::Is(ElementBoxKind::TextArea))
            .with_payload(&html_text_area_element::PAYLOAD)
            .with_focus_change_steps(html_text_area_element::focus_change_steps)
            .with_attribute_change_steps(html_text_area_element::attribute_change_steps)
            .ignoring_id_and_class()
            .with_insertion_steps(html_text_area_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_children_changed_steps(html_text_area_element::children_changed_steps)
            .with_reset_algorithm(html_text_area_element::reset_algorithm)
            .with_clear_algorithm(html_text_area_element::clear_algorithm)
            .with_cloning_steps(html_text_area_element::cloning_steps)
            .with_form_value(html_text_area_element::form_value),
    ),
    (
        NodeClassId::NavigableContainer,
        ElementSteps::NONE.as_navigable_container(),
    ),
    (
        NodeClassId::HTMLEmbedElement,
        html::EMBED
            .with_payload(&embed::PAYLOAD)
            .with_creation_steps(embed::creation_steps)
            .with_finalizer(embed::finalize)
            .with_box_kind(BoxKindStep::Of(embed::box_kind))
            .with_attribute_change_steps(embed::attribute_change_steps)
            .ignoring_id_and_class()
            .with_post_connection_steps(embed::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(embed::removing_steps)
            .with_adopting_steps(embed::adopting_steps),
    ),
    (
        NodeClassId::HTMLFrameElement,
        ElementSteps::NONE
            .as_navigable_container()
            .with_box_kind(BoxKindStep::Of(box_kinds::frame))
            .with_attribute_change_steps(frame::attribute_change_steps)
            .ignoring_id_and_class()
            .with_post_connection_steps(frame::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(frame::removing_steps),
    ),
    (
        NodeClassId::HTMLIFrameElement,
        html::IFRAME
            .as_navigable_container()
            .with_payload(&iframe::PAYLOAD)
            .with_box_kind(BoxKindStep::Is(ElementBoxKind::NavigableContainerViewport))
            .with_attribute_change_steps(iframe::attribute_change_steps)
            .ignoring_id_and_class()
            .with_post_connection_steps(iframe::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(iframe::removing_steps),
    ),
    (
        NodeClassId::HTMLObjectElement,
        html::OBJECT
            .with_payload(&object::PAYLOAD)
            .with_creation_steps(object::creation_steps)
            .with_finalizer(object::finalize)
            .with_box_kind(BoxKindStep::Of(object::box_kind))
            .with_attribute_change_steps(object::attribute_change_steps)
            .ignoring_id_and_class()
            .with_removing_steps(object::removing_steps)
            .with_adopting_steps(object::adopting_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported),
    ),
    (NodeClassId::MathMLElement, mathml::MATHML_ELEMENT),
    (
        NodeClassId::MathMLAnchorElement,
        mathml::MATHML_ELEMENT
            .with_attribute_change_steps(crate::mathml::math_ml_anchor_element::attribute_change_steps)
            .with_activation_behavior_where(hyperlink::activation_behavior, hyperlink::has_activation_behavior),
    ),
    (NodeClassId::MathMLMiElement, mathml::MI),
    (NodeClassId::MathMLMspaceElement, mathml::MSPACE),
    (
        NodeClassId::SVGElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox)),
    ),
    (NodeClassId::SVGAnimateElement, SVG_ANIMATION_ELEMENT),
    (NodeClassId::SVGAnimateMotionElement, SVG_ANIMATION_ELEMENT),
    (NodeClassId::SVGAnimateTransformElement, SVG_ANIMATION_ELEMENT),
    (NodeClassId::SVGSetElement, SVG_ANIMATION_ELEMENT),
    (
        NodeClassId::SVGFEImageElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_attribute_change_steps(svg::svg_fe_image_element::attribute_change_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_adopting_steps(svg::svg_fe_image_element::adopting_steps),
    ),
    (
        NodeClassId::SVGAElement,
        svg_element(BoxKindStep::Of(svg::box_kinds::a))
            .with_attribute_change_steps(hyperlink::svg_a_attribute_change_steps)
            .with_activation_behavior(hyperlink::activation_behavior),
    ),
    (
        NodeClassId::SVGForeignObjectElement,
        svg_element(BoxKindStep::Of(svg::box_kinds::foreign_object)),
    ),
    (
        NodeClassId::SVGGElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgGraphics)),
    ),
    (
        NodeClassId::SVGGeometryElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgGeometry))
            .with_attribute_change_steps(svg_geometry_element::attribute_change_steps)
            .ignoring_id_and_class(),
    ),
    (
        NodeClassId::SVGImageElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgImage))
            .with_attribute_change_steps(svg::svg_image_element::attribute_change_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_adopting_steps(svg::svg_image_element::adopting_steps)
            .with_finalizer(svg::svg_image_element::finalize),
    ),
    (
        NodeClassId::SVGSVGElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgSvg))
            .with_attribute_change_steps_before_base(svg::svg_svg_element::attribute_change_steps)
            .with_insertion_steps(svg::animation::svg_insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_moving_steps(svg::animation::svg_moving_steps)
            .with_adopting_steps(svg::animation::svg_adopting_steps)
            .with_children_changed_steps(svg::svg_svg_element::children_changed_steps),
    ),
    (
        NodeClassId::SVGSwitchElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgGraphics)),
    ),
    (
        NodeClassId::SVGSymbolElement,
        svg_element(BoxKindStep::Of(svg::box_kinds::symbol)),
    ),
    (
        NodeClassId::SVGTextPathElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgTextPath))
            .with_attribute_change_steps(svg::text::attribute_change_steps)
            .ignoring_id_and_class(),
    ),
    (
        NodeClassId::SVGTSpanElement,
        svg_element(BoxKindStep::Of(svg::box_kinds::tspan))
            .with_attribute_change_steps(svg::text::attribute_change_steps)
            .ignoring_id_and_class(),
    ),
    (
        NodeClassId::SVGTextElement,
        svg_element(BoxKindStep::Of(svg::box_kinds::text))
            .with_attribute_change_steps(svg::text::attribute_change_steps)
            .ignoring_id_and_class(),
    ),
    (
        NodeClassId::SVGUseElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::SvgGraphics))
            .with_creation_steps(svg::use_element::creation_steps)
            .with_attribute_change_steps(svg::use_element::attribute_change_steps)
            .with_insertion_steps(svg::use_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(svg::use_element::removing_steps)
            .with_moving_steps(svg::use_element::moving_steps)
            .with_adopting_steps(svg::use_element::adopting_steps),
    ),
    (
        NodeClassId::SVGViewElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_attribute_change_steps(svg::referrers::view_attribute_change_steps),
    ),
    (
        NodeClassId::SVGMPathElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_insertion_steps(svg::animation::mpath_insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(svg::animation::mpath_removing_steps)
            .with_moving_steps(svg::animation::mpath_moving_steps)
            .with_attribute_change_steps(svg::animation::mpath_attribute_change_steps),
    ),
    (
        NodeClassId::SVGPatternElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_attribute_change_steps(svg::referrers::pattern_attribute_change_steps)
            .with_insertion_steps(svg::referrers::pattern_insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::InsertionSteps)
            .with_removing_steps(svg::referrers::pattern_removing_steps)
            .with_moving_steps(svg::referrers::pattern_moving_steps),
    ),
    (
        NodeClassId::SVGScriptElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_attribute_change_steps(script::svg_attribute_change_steps)
            .with_post_connection_steps(script::post_connection_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_children_changed_steps(script::children_changed_steps)
            .with_adopting_steps(script::adopting_steps)
            .with_cloning_steps(script::cloning_steps),
    ),
    (
        NodeClassId::SVGStyleElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_attribute_change_steps(style_element::attribute_change_steps)
            .with_insertion_steps(style_element::insertion_steps)
            .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
            .with_removing_steps(style_element::removing_steps)
            .with_moving_steps(style_element::moving_steps)
            .with_children_changed_steps(style_element::children_changed_steps)
            .with_adopting_steps(style_element::adopting_steps),
    ),
    (
        NodeClassId::SVGTitleElement,
        svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
            .with_children_changed_steps(title::svg_title_children_changed_steps),
    ),
];

/// The steps of a class of SVG elements whose elements ask for the box `box_kind`. Those that every SVG element has run
/// before those of its class, see svg/svg_element.rs.
const fn svg_element(box_kind: BoxKindStep) -> ElementSteps {
    ElementSteps {
        is_presentational_hint: Some(svg::svg_element::is_presentational_hint),
        presentational_hints: Some(svg::svg_element::presentational_hints),
        ..ElementSteps::NONE
            .with_box_kind(box_kind)
            .in_loaded_page(ClassStepsInLoadedPage::Nothing)
    }
}

const SVG_ANIMATION_ELEMENT: ElementSteps = svg_element(BoxKindStep::Is(ElementBoxKind::NoBox))
    .with_insertion_steps(svg::animation::animation_insertion_steps)
    .in_loaded_page(ClassStepsInLoadedPage::Unsupported)
    .with_removing_steps(svg::animation::animation_removing_steps)
    .with_moving_steps(svg::animation::animation_moving_steps)
    .with_attribute_change_steps(svg::animation::animation_attribute_change_steps)
    .with_finalizer(svg::animation::finalize);

static ELEMENT_STEPS: [ElementSteps; NODE_CLASS_ID_COUNT] = ELEMENT_STEPS_BY_CLASS;

#[expect(
    clippy::large_const_arrays,
    reason = "only ELEMENT_STEPS and the tables of bits that are computed as Rust is compiled read it"
)]
const ELEMENT_STEPS_BY_CLASS: [ElementSteps; NODE_CLASS_ID_COUNT] = {
    let mut table = [ElementSteps::NONE; NODE_CLASS_ID_COUNT];
    let mut listed = 0;
    while listed < LISTED_CLASSES.len() {
        let (class, steps) = LISTED_CLASSES[listed];
        assert!(
            listed == 0 || LISTED_CLASSES[listed - 1].0.index() < class.index(),
            "LISTED_CLASSES must be in the order of the class ids"
        );
        assert!(
            steps.payload.is_none() || class.last_descendant().index() == class.index(),
            "no class derives from a class whose payload Rust defines"
        );
        // NB: The classes that derive from a class have the ids right after its own, and those listed after it
        //     overwrite the steps they list themselves.
        let mut index = class.index();
        while index <= class.last_descendant().index() {
            table[index] = steps;
            index += 1;
        }
        listed += 1;
    }
    table
};

/// The NODE_CLASS_HAS_* bits of the steps of each class, by class id, which NodeClassId::steps() tells.
pub(super) static CLASS_STEPS: [u16; NODE_CLASS_ID_COUNT] = {
    let mut bits = [0; NODE_CLASS_ID_COUNT];
    let mut index = 0;
    while index < NODE_CLASS_ID_COUNT {
        let steps = &ELEMENT_STEPS_BY_CLASS[index];
        if steps.activation_behavior.is_some() {
            bits[index] |= NODE_CLASS_HAS_ACTIVATION_BEHAVIOR;
        }
        if steps.insertion_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_INSERTION_STEPS;
        }
        if steps.removing_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_REMOVING_STEPS;
        }
        if steps.moving_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_MOVING_STEPS;
        }
        if steps.post_connection_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_POST_CONNECTION_STEPS;
        }
        if steps.children_changed_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS;
        }
        if steps.adopting_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_ADOPTING_STEPS;
        }
        if steps.attribute_change_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS;
            if !steps.attribute_change_steps_need_parent {
                bits[index] |= NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
            }
            if !steps.attribute_change_steps_ignore_id_and_class {
                bits[index] |= NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS;
            }
        }
        if NodeClassId::from_index(index).is_a(NodeClassId::SVGElement) {
            bits[index] |= NODE_CLASS_HAS_INSERTION_STEPS
                | NODE_CLASS_HAS_REMOVING_STEPS
                | NODE_CLASS_HAS_MOVING_STEPS
                | NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS
                | NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS
                | NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS
                | NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS
                | NODE_CLASS_HAS_ADOPTING_STEPS;
        }
        // NB: Every form-associated element runs these, see html/html_element.rs.
        if HTML_ELEMENT_CATEGORIES[index] & HTML_ELEMENT_IS_FORM_ASSOCIATED != 0 {
            bits[index] |= NODE_CLASS_HAS_INSERTION_STEPS
                | NODE_CLASS_HAS_REMOVING_STEPS
                | NODE_CLASS_HAS_MOVING_STEPS
                | NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS
                | NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
        }
        let steps_of_joining_a_tree = NODE_CLASS_HAS_INSERTION_STEPS
            | NODE_CLASS_HAS_POST_CONNECTION_STEPS
            | NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS;
        assert!(
            bits[index] & steps_of_joining_a_tree == 0 || steps.in_loaded_page.is_some(),
            "a class with insertion steps, post-connection steps or children changed steps has to say what they come to in \
             a page that is loaded from a file, see ClassStepsInLoadedPage"
        );
        // NB: Without insertion steps, the walk in insert.rs can leave the elements of the class out.
        assert!(
            steps.insertion_steps.is_some()
                || !matches!(
                    steps.in_loaded_page,
                    Some(ClassStepsInLoadedPage::InsertionSteps | ClassStepsInLoadedPage::Instead(_))
                ),
            "only a class with insertion steps can have some in a loaded page"
        );
        index += 1;
    }
    bits
};

#[inline(always)]
pub(crate) fn element_steps(class: NodeClassId) -> &'static ElementSteps {
    &ELEMENT_STEPS[class.index()]
}

/// The class of the elements of the class `class`, whose payload Rust defines, if it does.
pub(super) fn payload_class(class: NodeClassId) -> Option<&'static PayloadClass> {
    element_steps(class).payload
}

/// The finalizer that Rust has for the class `class`, if any.
pub(super) fn finalizer(class: NodeClassId) -> Option<Finalizer> {
    element_steps(class).finalizer
}

/// The creation steps that Rust has for the class `class`, if any.
pub(super) fn creation_steps(class: NodeClassId) -> Option<CreationStep> {
    element_steps(class).creation_steps
}

/// The cloning steps that Rust has for the class `class`, if any.
#[inline(always)]
pub(super) fn cloning_steps(class: NodeClassId) -> Option<CloningStep> {
    element_steps(class).cloning_steps
}

/// The clear algorithm that Rust has for the class `class`, if any.
#[inline(always)]
pub(crate) fn clear_algorithm(class: NodeClassId) -> Option<ResetStep> {
    element_steps(class).clear_algorithm
}

/// The reset algorithm that Rust has for the class `class`, if any.
#[inline(always)]
pub(crate) fn reset_algorithm(class: NodeClassId) -> Option<ResetStep> {
    element_steps(class).reset_algorithm
}

/// The value that Rust works out for the class `class`, if any.
#[inline(always)]
pub(crate) fn form_value(class: NodeClassId) -> Option<FormValueStep> {
    element_steps(class).form_value
}

/// The legacy-pre-activation behavior and the legacy-canceled-activation behavior that Rust has for the class `class`,
/// if any.
#[inline(always)]
pub(super) fn legacy_activation_behaviors(class: NodeClassId) -> Option<(LegacyActivationStep, LegacyActivationStep)> {
    element_steps(class).legacy_activation_behaviors
}

/// The activation behavior of `element`, if it has any: that of its class, where the class says the element has it.
#[inline(always)]
pub(crate) fn activation_behavior_of(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ActivationBehaviorStep> {
    let steps = element_steps(element.class_id());
    let activation_behavior = steps.activation_behavior?;
    steps
        .has_activation_behavior
        .is_none_or(|has_activation_behavior| has_activation_behavior(main_thread, element))
        .then_some(activation_behavior)
}

/// Runs the attribute change steps of the class of `element` that Rust has, then those of a form-associated element
/// where it is one, for a change to its attribute whose qualified name is `name`, from `old_value`, which changes its
/// value where `value_changed` says so. The caller has checked that the class has attribute change steps, or that the
/// element is a form-associated custom element.
#[inline(always)]
/// Runs the attribute change steps that Rust has for the class of `element` where they run before the attribute
/// change steps of every element, see attribute_change_steps_precede_base.
pub(super) fn run_attribute_change_steps_before_base(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    let steps = element_steps(element.class_id());
    if let Some(attribute_change_steps) = steps.attribute_change_steps
        && steps.attribute_change_steps_precede_base
    {
        attribute_change_steps(main_thread, element, name, old_value, value_changed);
    }
    if element.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::attribute_change_steps_before_base(main_thread, element, name, value_changed);
    }
}

pub(super) fn run_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if element.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::attribute_change_steps(main_thread, element, name, value_changed);
    }
    let steps = element_steps(element.class_id());
    if let Some(attribute_change_steps) = steps.attribute_change_steps
        && !steps.attribute_change_steps_precede_base
    {
        attribute_change_steps(main_thread, element, name, old_value, value_changed);
    }
    if value_changed && name.namespace().is_none() && element.class_id().is_a(NodeClassId::SVGElement) {
        svg::animation::animation_base_value_changed(main_thread, element, name.local_name().units());
        if element.class_id().is_a(NodeClassId::SVGGraphicsElement) {
            svg::conditional_processing::graphics_element_attribute_changed(main_thread, element, name);
        }
    }
    if name.namespace().is_none() && is_form_associated_element(element) {
        form_controls::attribute_change_steps(main_thread, element, name.local_name().units(), old_value.is_some());
    }
}

/// Runs the steps that Rust has for the class of `element`, if any, once the computed properties of `element` changed.
pub(crate) fn run_class_computed_properties_change_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if let Some(computed_properties_change_steps) = element_steps(element.class_id()).computed_properties_change_steps {
        computed_properties_change_steps(main_thread, element);
    }
}

/// Runs the insertion steps with `node`: those of every node, those of every element, and those of its class.
///
/// Can run script, allocate and change the tree.
pub(super) fn run_insertion_steps<I: Inserter>(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    subtree_insertion_root: Option<NodeRef>,
) {
    run_common_insertion_steps::<I>(main_thread, node, subtree_insertion_root);
    run_class_insertion_steps::<I>(main_thread, node);
}

/// Runs the insertion steps with `node`, except for those of its class.
pub(super) fn run_common_insertion_steps<I: Inserter>(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    subtree_insertion_root: Option<NodeRef>,
) {
    node::insertion_steps(main_thread, node, subtree_insertion_root);
    if !node.is_element() {
        return;
    }
    element::insertion_steps::<I>(main_thread, node);
    if node.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::insertion_steps(main_thread, node);
    }
}

/// Runs the insertion steps of the class of `node`, if it has any.
///
/// Can run script, allocate and change the tree.
pub(super) fn run_class_insertion_steps<I: Inserter>(main_thread: &mut MayRunScript<'_>, node: NodeRef) {
    let steps = element_steps(node.class_id());
    let insertion_steps = match I::KIND {
        InsertionKind::Dom | InsertionKind::Parser => steps.insertion_steps,
        InsertionKind::LoadedPage => steps.insertion_steps_in_loaded_page(),
    };
    if let Some(insertion_steps) = insertion_steps {
        insertion_steps(main_thread, node);
    }
}

/// See ClassStepsInLoadedPage::Unsupported.
pub(super) fn is_supported_in_loaded_page(class: NodeClassId) -> bool {
    !matches!(
        element_steps(class).in_loaded_page,
        Some(ClassStepsInLoadedPage::Unsupported)
    )
}

/// Runs the removing steps with `node`: those of every node, those of every element, and those of its class. They owe what
/// can run script.
pub(super) fn run_removing_steps(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    node::removing_steps(tree, node, old_ancestor, old_root);
    if !node.is_element() {
        return;
    }
    element::removing_steps(tree, node, is_subtree_root, old_ancestor, old_root);
    if node.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::removing_steps(tree, node, is_subtree_root, old_ancestor, old_root);
    }
    if let Some(removing_steps) = element_steps(node.class_id()).removing_steps {
        removing_steps(tree, node, is_subtree_root, old_ancestor, old_root);
    }
}

/// Runs the moving steps with `node`: those of every node, those of every element, and those of its class. They owe what
/// can run script.
pub(super) fn run_moving_steps(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    subtree_root: NodeRef,
) {
    node::moving_steps(tree, node);
    content_blocker::queue_removals_if_observed(node);
    if !node.is_element() {
        return;
    }
    element::moving_steps(tree, node, is_subtree_root, old_ancestor, subtree_root);
    if node.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::moving_steps(tree, node, is_subtree_root, old_ancestor);
    }
    if let Some(moving_steps) = element_steps(node.class_id()).moving_steps {
        moving_steps(tree, node, is_subtree_root, old_ancestor);
    }
}

/// The options that a walk over a subtree came across as it ran the insertion steps. The steps of their class
/// can take the clone of an option out of a selectedcontent element, which can run script.
///
/// AD-HOC: The spec runs them in tree order with all others. Here, they wait until the walk is over, since script can
///         change the tree, and the walk would go on from wherever the option is by then.
#[derive(Default)]
pub(super) struct WaitingOptions {
    first: Option<NodeRef>,
    has_more: bool,
}

impl WaitingOptions {
    /// Takes note of `node`, and answers true, if the steps of its class have to wait.
    #[inline(always)]
    pub(super) fn add(&mut self, node: NodeRef) -> bool {
        if node.class_id() != NodeClassId::HTMLOptionElement {
            return false;
        }
        self.has_more = self.first.is_some();
        self.first.get_or_insert(node);
        true
    }

    // NB: The steps of an option go by where it is as they run, and do nothing if they ran for that place already.
    #[inline(always)]
    pub(super) fn run(
        self,
        main_thread: &mut MayRunScript<'_>,
        subtree_root: NodeRef,
        steps: impl Fn(&mut MayRunScript<'_>, NodeRef),
    ) {
        let Some(first) = self.first else {
            return;
        };
        // OPTIMIZATION: A single option, such as each one that a parser inserts, needs no list.
        if !self.has_more {
            return steps(main_thread, first);
        }
        with_rooted_nodes(main_thread, |main_thread, options| {
            for node in shadow_including_inclusive_descendants(subtree_root) {
                if node.class_id() == NodeClassId::HTMLOptionElement {
                    options.push(node);
                }
            }
            for &option in options.as_slice() {
                steps(main_thread, option);
            }
        });
    }
}

/// Runs the post-connection steps with `node`.
/// https://dom.spec.whatwg.org/#concept-node-post-connection-ext
///
/// Can run script, allocate and change the tree.
pub(super) fn run_post_connection_steps(main_thread: &mut MayRunScript<'_>, node: NodeRef) {
    if let Some(post_connection_steps) = element_steps(node.class_id()).post_connection_steps {
        post_connection_steps(main_thread, node);
    }
}

/// Runs the children changed steps with `node`: those of every element, and those of its class.
/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
///
/// Can run script, allocate and change the tree.
pub(super) fn run_children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    kind: ChildrenChangeKind,
    removed_child: Option<NodeRef>,
    old_previous_sibling: Option<NodeRef>,
) {
    content_blocker::queue_removals_if_observed(node);
    if !node.is_element() {
        return;
    }
    element::children_changed_steps(main_thread, node);
    if node.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::children_changed_steps(main_thread, node, kind, removed_child, old_previous_sibling);
    }
    if let Some(children_changed_steps) = element_steps(node.class_id()).children_changed_steps {
        children_changed_steps(main_thread, node, kind, removed_child, old_previous_sibling);
    }
}

/// Runs the adopting steps of the class of `node`, with `old_document`.
/// https://dom.spec.whatwg.org/#concept-node-adopt-ext
pub(super) fn run_adopting_steps(tree: &mut TreeChange<'_, '_>, node: NodeRef, old_document: NodeRef) {
    if node.class_id().is_a(NodeClassId::SVGElement) {
        svg::svg_element::adopting_steps(tree, node, old_document);
    }
    if let Some(adopting_steps) = element_steps(node.class_id()).adopting_steps {
        adopting_steps(tree, node, old_document);
    }
}

/// What a presentational hint sets its property to.
enum HintValue {
    /// The value.
    Value(StyleValueArc),
    /// An image whose URL is the result of encoding-parsing-and-serializing the URL, which is done once the steps of
    /// the class have read the element, or no value where that returns failure.
    EncodingParsedUrlImage(ak::Utf16String),
    /// A pixel length that the attribute of the container of the node navigable of the element's node document, named
    /// as given, maps to, which is read once the steps are over, or no value where there is none.
    NavigableContainerPixelLength(usize),
}

/// The presentational hints that the steps of a class append, in order.
/// https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints
#[derive(Default)]
pub(crate) struct PresentationalHints(SmallVec<[(u16, HintValue); 4]>);

impl PresentationalHints {
    /// Appends a hint that sets the property `property_id` to `value`.
    #[inline(never)]
    pub(crate) fn set(&mut self, property_id: u16, value: StyleValueArc) {
        self.0.push((property_id, HintValue::Value(value)));
    }

    /// Appends a hint that sets the property `property_id` to a list of one image whose URL is the result of
    /// encoding-parsing-and-serializing `url` relative to the element's node document, if that does not return
    /// failure.
    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-and-serializing-a-url
    #[inline(never)]
    pub(crate) fn set_encoding_parsed_url_image(&mut self, property_id: u16, url: &StringField) {
        self.0
            .push((property_id, HintValue::EncodingParsedUrlImage(url.to_utf16_string())));
    }

    /// Appends a hint that sets the property `property_id` to the pixel length that the attribute named `attribute`, the
    /// raw word of an interned name, of the container of the node navigable of the element's node document maps to, if
    /// there is such a container, it has that attribute, and the attribute's value parses as a non-negative integer.
    #[inline(never)]
    pub(crate) fn set_navigable_container_pixel_length(&mut self, property_id: u16, attribute: usize) {
        self.0
            .push((property_id, HintValue::NavigableContainerPixelLength(attribute)));
    }

    /// The value that the first hint for the property `property_id` sets it to, if it has one and sets it to a value.
    pub(crate) fn value_of(&self, property_id: u16) -> Option<&StyleValueArc> {
        let (_, value) = self.0.iter().find(|(id, _)| *id == property_id)?;
        match value {
            HintValue::Value(value) => Some(value),
            HintValue::EncodingParsedUrlImage(_) | HintValue::NavigableContainerPixelLength(_) => None,
        }
    }
}

/// The presentational hints of `element`, in order: a later one for the same property wins.
pub(crate) fn presentational_hints(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> SmallVec<[DeclaredProperty; 4]> {
    let mut hints = PresentationalHints::default();
    append_link_color_hints(main_thread, element, &mut hints);
    if let Some(presentational_hints) = element_steps(element.class_id()).presentational_hints {
        presentational_hints(
            element
                .read(main_thread)
                .as_element()
                .expect("only an element has presentational hints"),
            &mut hints,
        );
    }
    html::append_dimension_attribute_hints(main_thread, element, &mut hints);

    let mut navigable_container = None;
    hints
        .0
        .into_iter()
        .filter_map(|(property_id, value)| {
            let value = match value {
                HintValue::Value(value) => value,
                HintValue::EncodingParsedUrlImage(url) => {
                    let serialized = element
                        .document_object()
                        .encoding_parse_and_serialize_url(url.as_units())?;
                    html::image_list_value(&serialized)
                }
                HintValue::NavigableContainerPixelLength(attribute) => {
                    let container =
                        *navigable_container.get_or_insert_with(|| container_of_node_navigable(element.document()));
                    html::pixel_length_value(container?.read(main_thread).as_element()?, attribute)?
                }
            };
            Some(DeclaredProperty {
                property_id,
                important: false,
                value,
            })
        })
        .collect()
}

/// Whether an attribute of `element` whose qualified name is `name` is a presentational hint for it.
pub(crate) fn attribute_is_presentational_hint(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    element_steps(element.class_id())
        .is_presentational_hint
        .is_some_and(|is_presentational_hint| {
            let element = element
                .read(main_thread)
                .as_element()
                .expect("only an element has presentational hints");
            is_presentational_hint(element, name)
        })
}

pub(crate) fn has_presentational_hint_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let Some(is_presentational_hint) = element_steps(element.class_id()).is_presentational_hint else {
        return false;
    };
    let element = element
        .read(main_thread)
        .as_element()
        .expect("only an element has presentational hints");
    element
        .attributes()
        .iter()
        .any(|attribute| is_presentational_hint(element, attribute.name().as_string().raw_identity()))
}

pub(crate) fn element_box_kind(main_thread: &mut MainThread<'_>, element: NodeRef) -> ElementBoxKind {
    let class = element.class_id();
    // https://svgwg.org/svg2-draft/struct.html#ConditionalProcessing
    // NB: An element whose conditional processing attributes evaluate to false, and its children, are skipped and thus
    //     will not be rendered.
    if class.is_a(NodeClassId::SVGGraphicsElement)
        && !conditional_processing_attributes_evaluate_to_true(
            element
                .read(main_thread)
                .as_element()
                .expect("an SVG graphics element is an element"),
        )
    {
        return ElementBoxKind::NoBox;
    }
    // https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element
    // In non-visual media, and in visual media if scripting is disabled for the canvas element or if support for
    // canvas elements has been disabled, the canvas element represents its fallback content instead.
    if class == NodeClassId::HTMLCanvasElement
        && !html_canvas_element::represents_embedded_content(main_thread, element)
    {
        return ElementBoxKind::FromDisplay;
    }
    match element_steps(class).box_kind {
        Some(BoxKindStep::Is(box_kind)) => box_kind,
        Some(BoxKindStep::Of(box_kind)) => box_kind(
            element
                .read(main_thread)
                .as_element()
                .expect("only an element asks for a box"),
        ),
        // NB: A ::view-transition-old() or a ::view-transition-new() is a replaced element showing its captured image.
        None if super::view_transition_tree::shows_captured_image(element) => ElementBoxKind::Image,
        None => ElementBoxKind::FromDisplay,
    }
}
