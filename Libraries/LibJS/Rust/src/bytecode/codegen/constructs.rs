/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Constructs whose code does not come in the order of their rows: statements that have to look at their parts before
//! running them, and patterns, which a value goes through after everything in the rows that follow them. These walk their
//! rows by what they are, and let `sweep` go through the pieces of code in them. All of it goes to the same emission core.

use libjs_abi::{ClassElementKind, GetIteratorMode};

use crate::ast::BinaryOp;
use crate::ast::DeclarationKind;
use crate::ast::FunctionKind;
use crate::ast::Name;
use crate::ast::SyntaxTree;
use crate::ast::UnaryOp;
use crate::bytecode::constant_fold::constant_to_string;
use crate::bytecode::executable_data::InstanceElements;
use crate::bytecode::executable_data::InstanceField;
use crate::bytecode::executable_data::InstanceFieldValue;
use crate::bytecode::executable_data::PendingClassBlueprint;
use crate::bytecode::executable_data::PendingClassElement;
use crate::bytecode::executable_data::PendingLiteralValue;
use crate::bytecode::executable_data::TemplateString;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::bytecode::source_map::SourceOffset;
use crate::parser::literals::EscapeMode;
use crate::u32_from_usize;
use libjs_parser::base::OutOfStack;
use libjs_parser::columns::tag;

use super::bindings::*;
use super::context::Generator;
use super::generators::generate_await_of_value;
use super::members::*;
use super::nodes::*;
use super::operators::emit_to_primitive_property_key;
use super::scope::Identifier;
use super::scope::ParameterShape;
use super::scope::ScopeBindings;
use super::stream::ClassPrivateEnvironment;
use super::stream::Control;
use super::stream::FinalizerKind;
use super::stream::Handler;
use super::stream::LoopKind;
use super::stream::OpenIterator;
use super::stream::ScopeEnvironment;
use super::stream::TargetBinding;
use super::stream::ValKind;
use super::sweep::declaration_kind_of_mark;
use super::sweep::is_anonymous_function_definition;
use super::sweep::next_tag;
use super::sweep::resource_of_mark;
use crate::parser::literals::raw_template_value;

/// Where the parameters of the function that a tree is of start.
const FIRST_ROW_OF_REPARSED_FUNCTION: usize = 1;

/// What the targets of a pattern are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PatternMode {
    /// Names that a declaration of this kind declares.
    Declares(DeclarationKind),
    /// References, that get evaluated right before the value they get is.
    Assigns,
}

/// What the head of a `for-in` or `for-of` loop gives each value to.
#[derive(Clone, Copy)]
enum LoopTarget {
    Declared {
        target: NodeId,
        first_row: usize,
        kind: DeclarationKind,
        /// The disposal hint for a `using` or `await using` binding.
        resource: Option<DisposableResourceKind>,
    },
    Assignment {
        target: NodeId,
        first_row: usize,
    },
}

impl Generator<'_> {
    /// The rows from `first_row` up to and including `root`, which are of something that a mark at `position` left here.
    pub(super) fn sweep_subtree(
        &mut self,
        root: NodeId,
        first_row: usize,
        position: u32,
        detail: u32,
    ) -> Result<(), OutOfStack> {
        if self.should_stop_generating() {
            return Err(OutOfStack);
        }
        self.current_source_offset = SourceOffset(position);
        let tree = self.tree;
        let mark_row = first_row;
        let first_row = first_row + 1;
        match tree.node_tag(root) {
            tag::CLASS => {
                self.sweep_class(root, first_row, mark_row, root.index() + 1)?;
                Ok(())
            }
            tag::CLASS_DECL => self.sweep_class_declaration(root, first_row),
            tag::ASSIGN_BASE => self.sweep_assignment_pattern(root, first_row),
            tag::TRY => self.sweep_try(root, first_row, detail),
            tag::SWITCH => self.sweep_switch(root, first_row, detail),
            tag::LABELED => self.sweep_labeled(root, first_row),
            tag::WITH => self.sweep_with(root, first_row),
            tag::TEMPLATE if self.tree.ast.tag[root.index() + 1] == tag::TAGGED_TEMPLATE => {
                self.sweep_template_of_tag(root, first_row)
            }
            tag::TEMPLATE => self.sweep_template(root, first_row),
            tag::DECLARATOR => self.sweep_pattern_declarator(root, first_row, declaration_kind_of_mark(detail)),
            // NB: These are for loading a module, and have nothing to run in them.
            tag::IMPORT | tag::EXPORT_ALL => Ok(()),
            tag::EXPORT_NAMED if tree.node_a(root) != 0 => Ok(()),
            tag::EXPORT_NAMED => self.sweep_rows(first_row, root.index()),
            tag::EXPORT_DEFAULT => self.sweep_export_default(root, first_row),
            tag::SCOPED => {
                let statement = NodeId(tree.node_a(root));
                match tree.node_tag(statement) {
                    tag::FOR => self.sweep_for(statement, first_row, position),
                    tag::FOR_IN => self.sweep_for_in(statement, first_row, position),
                    tag::FOR_OF => self.sweep_for_of(statement, first_row, position, false),
                    tag::FOR_AWAIT_OF => self.sweep_for_of(statement, first_row, position, true),
                    other => unreachable!("a scope of the tag {other} has no mark"),
                }
            }
            other => unreachable!("a mark has no use for a row with the tag {other}"),
        }
    }

    /// `export default`, of a declaration or of a value.
    fn sweep_export_default(&mut self, statement: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let exported = NodeId(tree.node_a(statement));
        let exported_tag = tree.node_tag(exported);
        // NB: The function declaration is hoisted.
        if exported_tag == tag::FUNCTION && tree.node_b(statement) != 0 {
            return Ok(());
        }
        if exported_tag == tag::CLASS_DECL {
            return self.sweep_rows(first_row, statement.index());
        }
        let name = self.intern_identifier_text(crate::utf16::Utf16View::Ascii(b"default"));
        self.set_pending_function_name(exported, Some(name));
        let value = self.sweep_value(first_row, exported)?;
        self.context.stream.pending_function_name = None;
        let local_name = self.intern_identifier_text(crate::utf16::Utf16View::Ascii(b"*default*"));
        emit_initialize_lexical_binding(self, local_name, value);
        self.end_of_statement();
        Ok(())
    }

    /// Goes through the rows of an expression, which leaves its value on the stack, and takes the value.
    fn sweep_value(&mut self, first_row: usize, expression: NodeId) -> Result<Operand, OutOfStack> {
        self.sweep_rows(first_row, expression.index() + 1)?;
        Ok(self.pop_operand().0)
    }

    fn sweep_class_declaration(&mut self, statement: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let class = NodeId(tree.node_a(statement));
        let name = Name(tree.node_a(class));
        let ident = self.declare_binding(name, DeclarationKind::Let);
        self.sweep_class(class, first_row, 0, 0)?;
        self.current_source_offset = SourceOffset(tree.node_pos(statement));
        let (value, _) = self.pop_operand();
        self.store_declared(ident, value, DeclarationKind::Let);
        self.end_of_statement();
        Ok(())
    }

    /// A class, which leaves its value on the stack. Its rows are its heritage and then its elements. If it gets a name
    /// from around it, the rows in front of it and behind it say so.
    fn sweep_class(
        &mut self,
        class: NodeId,
        first_row: usize,
        mark_row: usize,
        next_row: usize,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let data = tree.class_data(class);
        let pending_computed_name = self.context.stream.pending_computed_class_name.take();
        let is_value_of_computed_key = next_row != 0
            && mark_row != 0
            && match tree.ast.tag[mark_row - 1] {
                tag::MARK_COMPUTED_KEY => next_tag(tree.ast.tag, next_row - 1) == tag::COMPUTED_PROPERTY,
                tag::MARK_KEY => next_tag(tree.ast.tag, next_row - 1) == tag::PROPERTY,
                _ => false,
            };
        let computed_name = if data.name.is_some() {
            None
        } else if is_value_of_computed_key {
            Some(self.object_below(0))
        } else {
            pending_computed_name
        };
        let lhs_name = if data.name.is_none() && next_row != 0 && computed_name.is_none() {
            self.name_of_anonymous_definition(mark_row, next_row)
        } else {
            None
        };
        let strict_code = self.begin_strict_code();
        let first_temporary = self.next_temporary();
        let dst = self.temporary();
        let held = self.hold_registers();
        let environment = data.name.map(|name| self.begin_class_scope(name));

        let mut row = first_row;
        let super_class = if let Some(super_class) = data.super_class {
            let value = self.sweep_value(row, super_class)?;
            row = super_class.index() + 1;
            let register = self.held_register();
            self.move_value_to(register, value);
            Some(register)
        } else {
            None
        };
        self.current_source_offset = SourceOffset(tree.node_pos(class));
        // NB: The heritage is checked before any class element is evaluated.
        let proto_parent = super_class.map(|super_class| {
            let proto_parent = self.held_register();
            self.put(op::GetClassProtoParent {
                dst: proto_parent,
                super_class,
            });
            proto_parent
        });

        let mut has_private_environment = false;
        for element in data.elements_without_constructor() {
            if let Some(ClassElementKey::Private(name)) = tree.class_element(element).key {
                if !has_private_environment {
                    self.enter_class_private_environment();
                    has_private_environment = true;
                }
                let identifier = intern_private_name(self, name);
                self.put(op::AddPrivateName { name: identifier });
            }
        }

        let mut element_keys = Vec::new();
        let mut class_elements = Vec::with_capacity(data.elements.len());
        let mut instance_elements = InstanceElements::default();
        for (index, element) in data.elements.iter().enumerate() {
            let first_element_row = row;
            row = element.index() + 1;
            if Some(index) == data.constructor_index {
                continue;
            }
            let element_data = tree.class_element(element);
            if let Some(ClassElementKey::Computed(expression)) = element_data.key {
                let value = self.sweep_value(first_element_row, expression)?;
                let operand = emit_to_primitive_property_key(self, value);
                if element_data.is_static && element_data.kind != ClassElementKind::Field {
                    self.throw_if_key_of_static_method_is_prototype(operand);
                }
                element_keys.push(operand);
            }
            let class_element = self.pending_class_element(element_data);
            note_instance_element(&mut instance_elements, &class_element);
            class_elements.push(class_element);
        }

        let constructor_row = match data.constructor {
            Some(constructor) => tree.node_b(constructor),
            None => tree.extra_at(tree.node_b(class) + 4),
        };
        let constructor_sfd_index = self.register_class_constructor(constructor_row, instance_elements);
        let blueprint_index = u32_from_usize(self.class_blueprints.len());
        self.class_blueprints.push(PendingClassBlueprint {
            name: data.name.map(|name| ak::Utf16String::from(tree.name_text(name))),
            source_text_offset: data.source_text_start,
            source_text_length: data.source_text_end - data.source_text_start,
            constructor_sfd_index,
            has_super_class: data.super_class.is_some(),
            has_name: data.name.is_some(),
            elements: class_elements,
        });

        let private_environment = has_private_environment.then(|| {
            let Some(Control::PrivateEnvironment(private_environment)) = self.pop_control() else {
                unreachable!("the private environment of a class is what is going on");
            };
            private_environment
        });
        if let Some(environment) = environment {
            self.end_class_scope(environment);
        }
        let element_keys_are_in_array = self.fit_operand_list(&mut element_keys);
        self.put_with_destination(op::NewClass {
            dst,
            super_class,
            proto_parent,
            computed_name,
            class_environment: environment.map(|environment| environment.register),
            class_blueprint_index: blueprint_index,
            lhs_name,
            element_keys_are_in_array,
            element_keys: &element_keys,
        });
        if let Some(private_environment) = private_environment {
            self.leave_class_private_environment(private_environment);
        }
        self.end_strict_code(strict_code);
        self.release_held_registers(held);
        self.push_value(dst, first_temporary);
        Ok(())
    }

    /// The private names of a class come next, whose environment is current until the class is done.
    fn enter_class_private_environment(&mut self) {
        self.put(op::CreatePrivateEnvironment {});
        self.keeps_own_environments = true;
        let outer_handler = self.handler();
        // NB: An exception that leaves the function takes the private environment with its execution context.
        let handler = outer_handler.map(|_| Handler {
            label: self.new_label(),
            catches: false,
        });
        if handler.is_some() {
            self.set_handler(handler);
        }
        let private_environment = ClassPrivateEnvironment { handler, outer_handler };
        self.push_control(Control::PrivateEnvironment(private_environment));
    }

    /// The class is done, and the private environment around it is current again, also for exceptions.
    fn leave_class_private_environment(&mut self, private_environment: ClassPrivateEnvironment) {
        self.put(op::LeavePrivateEnvironment {});
        let Some(handler) = private_environment.handler else {
            return;
        };
        self.set_handler(private_environment.outer_handler);
        let end_label = self.new_label();
        self.jump(end_label);
        self.bind_reachable_label(handler.label);
        let error = self.temporary();
        let value_feedback = self.next_value_feedback();
        self.put(op::Catch {
            value_feedback,
            dst: error,
        });
        self.put(op::LeavePrivateEnvironment {});
        self.put(op::Throw { src: error });
        self.bind_label(end_label);
    }

    /// A static method gets defined on the class before the key of the next element gets evaluated, which fails for the
    /// non-configurable `prototype` of the class. `NewClass` defines them all at once, so it has to fail here instead.
    fn throw_if_key_of_static_method_is_prototype(&mut self, key: Operand) {
        let prototype = self.add_constant_string_view(crate::utf16::Utf16View::Ascii(b"prototype"));
        let first_temporary = self.next_temporary();
        let is_prototype = self.temporary();
        let arith_feedback = self.next_arith_feedback();
        self.put(op::StrictlyEquals {
            arith_feedback,
            dst: is_prototype,
            lhs: key,
            rhs: prototype,
        });
        let not_prototype = self.new_label();
        self.jump_unless(is_prototype, not_prototype);
        let error_string = self.intern_string_text(crate::utf16::Utf16View::Ascii(
            b"Object's [[DefineOwnProperty]] method returned false",
        ));
        self.put(op::NewTypeError {
            dst: is_prototype,
            error_string,
        });
        self.put(op::Throw { src: is_prototype });
        self.bind_label(not_prototype);
        self.release_temporaries_from(first_temporary);
    }

    /// What `NewClass` has to know of an element of a class.
    fn pending_class_element(&mut self, element: ClassElementData) -> PendingClassElement {
        let tree = self.tree;
        let identifier = element.key.and_then(|key| key.identifier(tree));
        let is_private = matches!(element.key, Some(ClassElementKey::Private(_)));
        let literal_value = element
            .initializer
            .and_then(|initializer| literal_initializer(self, initializer));
        let function = element.function.filter(|_| literal_value.is_none());
        let shared_function_data_index = function.map(|function| {
            let row = tree.node_b(function);
            if element.kind == ClassElementKind::Field {
                self.register_field_initializer(row, identifier.clone(), is_private)
            } else {
                self.register_function_of_class(row)
            }
        });
        PendingClassElement {
            kind: element.kind,
            is_static: element.is_static,
            is_private,
            identifier,
            shared_function_data_index,
            literal_value,
        }
    }

    /// Steps 7 to 12 of the evaluation of `super(...)`, for what the super constructor returned.
    pub(super) fn bind_this_from_super_call(&mut self, result: Operand) {
        // NB: Other code that calls super() does not know the class.
        let is_constructor = self.is_derived_constructor();
        self.put(op::BindThisFromSuperCall {
            result,
            initializes_instance_elements: !is_constructor,
        });
        if is_constructor && let Some(instance_elements) = self.instance_elements {
            self.initialize_instance_elements(result, instance_elements);
        }
    }

    // 7.3.34 InitializeInstanceElements ( O, constructor ), https://tc39.es/ecma262/#sec-initializeinstanceelements
    /// The running function is the constructor.
    pub(super) fn initialize_instance_elements(&mut self, object: Operand, elements: &InstanceElements) {
        // 1. Let methods be the value of constructor.[[PrivateMethods]].
        // 2. For each PrivateElement method of methods, do
        if elements.has_private_methods {
            // a. Perform ? PrivateMethodOrAccessorAdd(O, method).
            self.put(op::AddPrivateMethods { object });
        }

        // 3. Let fields be the value of constructor.[[Fields]].
        // 4. For each element fieldRecord of fields, do
        for (index, field) in elements.fields.iter().enumerate() {
            // a. Perform ? DefineField(O, fieldRecord).
            self.define_field(object, u32_from_usize(index), field);
        }

        // 5. Return unused.
    }

    // 7.3.33 DefineField ( receiver, fieldRecord ), https://tc39.es/ecma262/#sec-definefield
    fn define_field(&mut self, receiver: Operand, index: u32, field: &InstanceField) {
        // 1. Let fieldName be fieldRecord.[[Name]].
        // NB: The instructions below find it at the index.

        // 2. Let initializer be fieldRecord.[[Initializer]].
        let first_temporary = self.next_temporary();
        let init_value = match &field.value {
            // 3. If initializer is not empty, then
            //    a. Let initValue be ? Call(initializer, receiver).
            InstanceFieldValue::ResultOfInitializer => {
                let dst = self.temporary();
                self.put(op::CallFieldInitializer {
                    dst,
                    object: receiver,
                    index,
                });
                dst
            }
            InstanceFieldValue::Literal(PendingLiteralValue::Number(number)) => {
                self.context.constants.add_number(*number)
            }
            InstanceFieldValue::Literal(PendingLiteralValue::Boolean(value)) => {
                self.context.constants.add_boolean(*value)
            }
            InstanceFieldValue::Literal(PendingLiteralValue::Null) => self.context.constants.add_null(),
            InstanceFieldValue::Literal(PendingLiteralValue::String(string)) => {
                self.context.constants.add_string(string.clone())
            }
            // 4. Else, let initValue be undefined.
            InstanceFieldValue::Undefined => self.context.constants.add_undefined(),
        };

        // 5. If fieldName is a Private Name, then
        //    a. Perform ? PrivateFieldAdd(receiver, fieldName, initValue).
        // 6. Else,
        //    a. Assert: IsPropertyKey(fieldName) is true.
        //    b. Perform ? CreateDataPropertyOrThrow(receiver, fieldName, initValue).
        let cache = self.next_property_lookup_cache();
        self.put(op::DefineField {
            object: receiver,
            index,
            value: init_value,
            has_fixed_name: field.has_fixed_name,
            cache,
        });
        self.release_temporaries_from(first_temporary);

        // 7. Return unused.
    }

    /// The initializer of a field, which runs as a function of its own. Its rows come after the rows of the key.
    pub(super) fn sweep_field_initializer(&mut self, field: NodeId) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let key = NodeId(tree.node_a(field));
        let initializer = NodeId(tree.node_a(NodeId(tree.node_b(field))));
        let is_computed = tree.node_tag(field) == tag::COMPUTED_CLASS_FIELD;
        let first_row = key.index() + 1 + usize::from(is_computed || tree.node_tag(key) == tag::BIGINT);
        let key = tree.class_element_key(key, is_computed);
        let value = if let Some(name) = key.identifier(tree) {
            let name = self.intern_identifier_text(crate::utf16::Utf16View::of_string(&name));
            self.set_pending_function_name(initializer, Some(name));
            self.sweep_value(first_row, initializer)?
        } else if is_anonymous_function_definition(tree, initializer) {
            // NB: A computed key is only known once the class is defined, so the function reads it.
            let name = self.temporary();
            self.put(op::GetClassFieldInitializerName { dst: name });
            if tree.node_tag(tree.skip_parens(initializer)) == tag::CLASS {
                self.context.stream.pending_computed_class_name = Some(name);
                self.sweep_value(first_row, initializer)?
            } else {
                let value = self.sweep_value(first_row, initializer)?;
                self.put(op::SetFunctionName { function: value, name });
                value
            }
        } else {
            self.sweep_value(first_row, initializer)?
        };
        self.put(op::Return { value });
        Ok(())
    }

    /// A static block, which runs as a function of its own.
    pub(super) fn sweep_static_block(&mut self, block: NodeId) -> Result<(), OutOfStack> {
        self.create_arguments_object_of_static_block();
        self.sweep_rows(FIRST_ROW_OF_REPARSED_FUNCTION, block.index())?;
        self.end_disposal();
        Ok(())
    }

    /// The default constructor of a class, which has no code in the source.
    pub(super) fn generate_default_constructor(&mut self, is_derived: bool) {
        if !is_derived {
            return;
        }
        // NB: The arguments go to the super constructor as they are, without the array iterator that
        //     `super(...args)` would use.
        let super_constructor = self.temporary();
        self.put(op::GetSuperConstructor { dst: super_constructor });
        let dst = self.temporary();
        let call_feedback = self.next_call_feedback();
        self.put(op::SuperCallWithForwardedArguments {
            call_feedback,
            dst,
            super_constructor,
        });
        self.bind_this_from_super_call(dst);
        self.put(op::Return { value: dst });
    }

    fn template_string(&mut self, element: NodeId) -> TemplateString {
        let tree = self.tree;
        let cooked = tree
            .template_chunk_text(element, EscapeMode::TaggedTemplate)
            .map(|text| match text {
                StringLiteralText::Source(text) => self.intern_string_text(text),
                StringLiteralText::Processed(value) => {
                    self.intern_string_text(crate::utf16::Utf16View::of_string(&value))
                }
            });
        let units = tree.template_chunk_units(element);
        let raw = if units.code_units().any(|unit| unit == u16::from(b'\r')) {
            self.intern_string_text(crate::utf16::Utf16View::of_string(&raw_template_value(units)))
        } else {
            self.intern_string_text(units)
        };
        TemplateString { cooked, raw }
    }

    /// The arguments that a tag of a template gets: the object of its strings and then its substitutions, on the stack.
    fn sweep_template_of_tag(&mut self, template: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let elements = tree.node_list(tree.node_a(template));
        let first_temporary = self.next_temporary();
        let dst = self.temporary();
        // NB: Every entry of the table gets a template object cache.
        if !self.is_stream_dead() {
            let strings = elements
                .iter()
                .step_by(2)
                .map(|element| self.template_string(element))
                .collect();
            let site = u32_from_usize(self.template_strings.len());
            self.template_strings.push(strings);
            self.put(op::GetTemplateObject { dst, site });
        }
        self.push_value(dst, first_temporary);
        let mut row = first_row;
        for chunk in elements.iter().step_by(2) {
            self.sweep_rows(row, chunk.index())?;
            row = chunk.index() + 1;
        }
        Ok(())
    }

    /// An untagged template. Each substitution becomes a string before the next one gets evaluated.
    fn sweep_template(&mut self, template: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let first_temporary = self.next_temporary();
        let dst = self.temporary();
        let mut is_first = true;
        let mut row = first_row;
        let elements = tree.node_list(tree.node_a(template));
        let is_single_segment = elements
            .iter()
            .filter(|&element| !tree.is_empty_template_element(element))
            .count()
            == 1;
        for element in elements.iter() {
            let start_row = row;
            row = element.index() + 1;
            if tree.is_empty_template_element(element) {
                continue;
            }
            let (value, is_string) = if tree.node_tag(element) == tag::TEMPLATE_CHUNK {
                let text = tree
                    .template_chunk_text(element, EscapeMode::StringLiteral)
                    .expect("only a tagged template can have an invalid escape");
                let operand = match text {
                    StringLiteralText::Source(text) => self.add_constant_string_view(text),
                    StringLiteralText::Processed(value) => self.context.constants.add_string(value),
                };
                (operand, true)
            } else {
                let is_string = tree.node_tag(tree.skip_parens(element)) == tag::STR;
                (self.sweep_value(start_row, element)?, is_string)
            };
            self.current_source_offset = SourceOffset(tree.node_pos(template));
            // OPTIMIZATION: Convert a constant at compile time.
            if is_single_segment && let Some(string) = self.context.constants.get(value).and_then(constant_to_string) {
                let string = self.context.constants.add_string(string);
                self.release_temporaries_from(first_temporary);
                self.push_value(string, first_temporary);
                return Ok(());
            }
            if !is_first {
                self.put(op::ConcatString { dst, src: value });
            } else if is_string {
                self.emit_mov(dst, value);
            } else {
                self.put(op::ToString { dst, value });
            }
            is_first = false;
            self.release_temporaries_from(dst.index() + 1);
        }
        if is_first {
            let empty = self.context.constants.add_string(ak::Utf16String::default());
            self.release_temporaries_from(first_temporary);
            self.push_value(empty, first_temporary);
            return Ok(());
        }
        self.push_value(dst, first_temporary);
        Ok(())
    }

    // --- Statements ---

    /// `with`, in whose body a name can mean anything.
    fn sweep_with(&mut self, statement: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let object = NodeId(tree.node_a(statement));
        let held = self.hold_registers();
        let value = self.sweep_value(first_row, object)?;
        self.current_source_offset = SourceOffset(tree.node_pos(statement));
        self.reset_completion();
        let environment = self.enter_object_environment(value, held);
        self.push_control(Control::Block {
            environment: Some(environment),
        });
        self.end_of_statement();
        self.sweep_rows(object.index() + 1, statement.index())?;
        self.pop_control();
        self.leave_object_environment(environment);
        self.end_of_statement();
        Ok(())
    }

    fn sweep_labeled(&mut self, statement: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let break_label = self.new_label();
        self.push_control(Control::Labeled {
            name: Name(self.tree.node_a(statement)),
            break_label,
        });
        self.sweep_rows(first_row, statement.index())?;
        self.pop_control();
        self.bind_label(break_label);
        Ok(())
    }

    /// `for`, whose rows come as init, test, update and body, and whose code comes as init, body, update and test.
    fn sweep_for(&mut self, statement: NodeId, first_row: usize, position: u32) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let init = tree.node_a(statement);
        let extra = tree.node_b(statement);
        let (test, update, body) = (tree.extra_at(extra), tree.extra_at(extra + 1), tree.extra_at(extra + 2));

        self.reset_completion();
        let bindings = self.begin_scope_bindings(position);
        let environment = bindings.map(|bindings| self.enter_scope_environment(bindings, false));
        self.push_control(Control::Block { environment });

        let functions_before_init = self.context.scope.nested_function_count();
        let mut row = first_row;
        if init != 0 {
            let is_expression = !matches!(
                tree.node_tag(NodeId(init)),
                tag::VAR | tag::LET | tag::CONST | tag::USING | tag::AWAIT_USING
            );
            self.sweep_rows(row, init as usize + 1)?;
            row = init as usize + 1;
            if is_expression {
                self.drop_value();
            }
            self.end_of_statement();
        }
        // NB: Every iteration has a copy of the bindings of a `let` that closures can hold on to.
        let per_iteration_bindings = (init != 0 && tree.node_tag(NodeId(init)) == tag::LET)
            .then_some(())
            .and(bindings.zip(environment));
        // OPTIMIZATION: The initial CreatePerIterationEnvironment of ForBodyEvaluation separates the
        // first iteration from closures created by the initializer. Only nested functions and direct eval
        // can capture its bindings. The copy before the update expression is still needed on continue.
        if let Some((bindings, environment)) = per_iteration_bindings
            && (self.context.scope.nested_function_count() != functions_before_init || self.has_direct_eval())
        {
            self.copy_scope_environment(bindings, environment);
        }

        let test_first_row = row;
        if test != 0 {
            row = test as usize + 1;
        }
        let update_first_row = row;
        if update != 0 {
            row = update as usize + 1;
        }

        let body_label = self.new_label();
        let continue_label = self.new_label();
        let test_label = self.new_label();
        let end_label = self.new_label();
        if test != 0 {
            self.jump(test_label);
        }
        self.context.stream.loop_depth += 1;
        self.bind_reachable_label(body_label);
        self.push_control(Control::Loop {
            continue_label,
            break_label: end_label,
            kind: LoopKind::Ordinary,
        });
        self.sweep_rows(row, body as usize + 1)?;
        self.pop_control();

        self.bind_label(continue_label);
        if let Some((bindings, environment)) = per_iteration_bindings {
            self.copy_scope_environment(bindings, environment);
        }
        if update != 0 {
            self.sweep_rows(update_first_row, update as usize + 1)?;
            self.drop_value();
            self.end_of_statement();
        }
        if test != 0 {
            self.bind_reachable_label(test_label);
            self.sweep_rows(test_first_row, test as usize + 1)?;
            let test = self.pop_test();
            self.jump_if_test(test, body_label);
            self.end_of_statement();
        } else {
            self.jump(body_label);
        }
        self.context.stream.loop_depth -= 1;
        self.bind_label(end_label);

        self.end_disposal();
        self.pop_control();
        self.end_scope(environment);
        Ok(())
    }

    fn sweep_switch(&mut self, statement: NodeId, first_row: usize, first_function: u32) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let discriminant = NodeId(tree.node_a(statement));
        let cases = tree.switch_data(statement).cases;

        let held = self.hold_registers();
        let value = self.sweep_value(first_row, discriminant)?;
        // NB: A test can write what the discriminant was read from.
        let register = self.held_register();
        self.move_value_to(register, value);
        self.end_of_statement();
        self.reset_completion();

        let environment = self.begin_scope(tree.node_pos(statement), false);
        self.push_control(Control::Block { environment });
        if first_function != 0 {
            self.instantiate_functions_of_block(NodeId(first_function));
        }

        // The last failed test goes straight to the default clause, or to the end if there is none.
        let fallback = self.new_label();
        let mut end_label = fallback;
        let last_test = cases.iter().rfind(|case| tree.node_a(*case) != 0);
        let mut labels = Vec::with_capacity(cases.len());
        let mut row = discriminant.index() + 1;
        for case in cases.iter() {
            let test = tree.node_a(case);
            if test == 0 {
                labels.push(fallback);
                end_label = self.new_label();
            } else {
                let label = self.new_label();
                labels.push(label);
                let value = self.sweep_value(row, NodeId(test))?;
                let miss = if Some(case) == last_test {
                    fallback
                } else {
                    self.new_label()
                };
                self.emit_comparison_jump(BinaryOp::StrictlyEquals, register, value, label, miss);
                if miss != fallback {
                    self.bind_label(miss);
                }
                self.end_of_statement();
            }
            row = case.index() + 1;
        }
        // NB: Every test comes before the code of the cases, so nothing reads the discriminant from here on. The
        //     environment of the cases comes after it in the registers, though, so that it stays held if there is one.
        let held = match environment {
            Some(_) => Some(held),
            None => {
                self.release_held_registers(held);
                None
            }
        };

        self.push_control(Control::Switch { break_label: end_label });
        let initialized_bindings = self.context.scope.initialized_bindings.clone();
        let mut row = discriminant.index() + 1;
        for (index, case) in cases.iter().enumerate() {
            self.bind_label(labels[index]);
            // NB: The code of a case runs without the cases before it having run.
            self.context
                .scope
                .initialized_bindings
                .clone_from(&initialized_bindings);
            let test = tree.node_a(case);
            let first_statement_row = if test != 0 { test as usize + 1 } else { row };
            self.sweep_rows(first_statement_row, case.index())?;
            row = case.index() + 1;
        }
        self.pop_control();
        self.bind_label(end_label);
        self.context.scope.initialized_bindings = initialized_bindings;

        self.pop_control();
        self.end_scope(environment);
        if let Some(held) = held {
            self.release_held_registers(held);
        }
        self.end_of_statement();
        Ok(())
    }

    // --- try ---

    fn sweep_try(&mut self, statement: NodeId, first_row: usize, first_function: u32) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let data = tree.try_data(statement);
        let catch_position = tree.extra_at(tree.node_b(statement) + 3);

        self.reset_completion();
        let held = self.hold_registers();
        let outer_handler = self.handler();
        let entry_environment = self.current_lexical_environment();
        let end_label = self.new_label();
        let finally_handler = data.finalizer.map(|_| self.begin_finally(FinalizerKind::Finally));
        let catch_handler = data.handler.map(|_| Handler {
            label: self.new_label(),
            catches: true,
        });

        self.set_handler(catch_handler.or(finally_handler).or(outer_handler));
        self.sweep_rows(first_row, data.block.index() + 1)?;
        let mut row = data.block.index() + 1;

        if let (Some(handler), Some(body)) = (catch_handler, data.handler) {
            if finally_handler.is_some() {
                self.leave_finally_part();
            } else {
                self.jump(end_label);
            }
            self.set_handler(finally_handler.or(outer_handler));
            self.bind_reachable_label(handler.label);
            self.current_source_offset = SourceOffset(tree.node_pos(statement));
            self.sweep_catch(
                data.parameter,
                body,
                row,
                catch_position,
                entry_environment,
                first_function,
            )?;
            row = body.index() + 1;
        }

        if let Some(finalizer) = data.finalizer {
            let finally = self.begin_finally_body();
            let saved_completion = self.save_completion();
            self.sweep_rows(row, finalizer.index() + 1)?;
            self.restore_completion(saved_completion);
            self.finally_dispatch(finally, end_label, true);
        }

        self.bind_label(end_label);
        self.release_held_registers(held);
        self.end_of_statement();
        Ok(())
    }

    fn sweep_catch(
        &mut self,
        parameter: Option<NodeId>,
        body: NodeId,
        first_row: usize,
        position: u32,
        entry_environment: Operand,
        first_function: u32,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let held = self.hold_registers();
        let value = self.held_register();
        let value_feedback = self.next_value_feedback();
        self.put_with_destination(op::Catch {
            value_feedback,
            dst: value,
        });
        self.restore_lexical_environment(entry_environment);
        self.reset_completion();

        let environment = self.begin_scope(position, true);
        self.push_control(Control::Block { environment });
        let mut row = first_row;
        if let Some(parameter) = parameter {
            if tree.node_tag(parameter) == tag::IDENT {
                // NB: Only a pattern can read a catch binding before it is initialized.
                let name = Name(tree.node_a(parameter));
                let ident = self.declare_binding(name, DeclarationKind::Let);
                self.note_catch_parameter(name);
                self.store_declared(ident, value, DeclarationKind::Let);
            } else {
                let position = self.current_source_offset;
                self.declare_target_names(parameter, DeclarationKind::Let);
                self.current_source_offset = position;
                self.bind_target(parameter, first_row, value, PatternMode::Declares(DeclarationKind::Let))?;
            }
            row = parameter.index() + 1;
        }
        // NB: Nothing reads the caught value once it is bound. The environment of the parameter comes after it in the
        //     registers, though, so that it stays held until the end if there is one.
        let held = match environment {
            Some(_) => Some(held),
            None => {
                self.release_held_registers(held);
                None
            }
        };

        let body_environment = self.begin_scope(tree.node_pos(body), false);
        self.push_control(Control::Block {
            environment: body_environment,
        });
        if first_function != 0 {
            self.instantiate_functions_of_block(NodeId(first_function));
        }
        self.sweep_rows(row, body.index())?;
        self.end_disposal();
        self.pop_control();
        let end = tree.end_of_block(body.0);
        self.context.scope.note_block_range(tree.node_pos(body), end);
        self.end_scope(body_environment);

        self.pop_control();
        self.context.scope.note_block_range(position, end);
        self.end_scope(environment);
        if let Some(held) = held {
            self.release_held_registers(held);
        }
        Ok(())
    }

    // --- Loops over values ---

    fn loop_target(&mut self, statement: NodeId, first_row: usize) -> Result<LoopTarget, OutOfStack> {
        let tree = self.tree;
        let left = NodeId(tree.node_a(statement));
        let left_tag = tree.node_tag(left);
        if matches!(
            left_tag,
            tag::VAR | tag::LET | tag::CONST | tag::USING | tag::AWAIT_USING
        ) {
            let declarator = tree.node_list(tree.node_a(left)).at(0);
            // NB: `for (var a = b in c)` is a declaration like any other first, which comes before the loop has a scope.
            if tree.node_b(declarator) != 0 {
                self.sweep_rows(first_row, left.index() + 1)?;
                self.end_of_statement();
            }
            // NB: The pattern of a declaration has a mark of its own, which nothing goes through here.
            let first_row = first_row + usize::from(tree.ast.tag[first_row] == tag::MARK_SUBTREE);
            return Ok(LoopTarget::Declared {
                target: NodeId(tree.node_a(declarator)),
                first_row,
                kind: declaration_kind_of_mark(u32::from(left_tag)),
                resource: resource_of_mark(u32::from(left_tag)),
            });
        }
        // A destructuring pattern starts with its own subtree mark.
        let is_pattern = matches!(left_tag, tag::ARRAY_PATTERN | tag::OBJECT_PATTERN);
        Ok(LoopTarget::Assignment {
            target: left,
            first_row: first_row + usize::from(is_pattern),
        })
    }

    /// The `let` or `const` local that each step of a loop can write its value to, as nothing reads it after the loop.
    fn local_for_loop_values(&mut self, target: LoopTarget) -> Option<Operand> {
        let LoopTarget::Declared {
            target,
            kind: DeclarationKind::Let | DeclarationKind::Const,
            resource: None,
            ..
        } = target
        else {
            return None;
        };
        if matches!(self.tree.node_tag(target), tag::ARRAY_PATTERN | tag::OBJECT_PATTERN) {
            return None;
        }
        match self.identifier_of(Name(self.tree.node_a(target))) {
            Identifier::Local { slot, .. } => Some(slot),
            _ => None,
        }
    }

    /// Gives `value` to the target of a loop.
    fn assign_to_loop_target(&mut self, target: LoopTarget, value: Operand) -> Result<(), OutOfStack> {
        match target {
            LoopTarget::Declared {
                target,
                first_row,
                kind,
                resource,
            } => {
                if let Some(hint) = resource {
                    self.begin_disposal(hint);
                    self.add_disposable_resource(value, hint);
                }
                let mode = if matches!(self.tree.node_tag(target), tag::ARRAY_PATTERN | tag::OBJECT_PATTERN) {
                    self.mode_of_declared_pattern(kind)
                } else {
                    PatternMode::Declares(kind)
                };
                self.bind_target(target, first_row, value, mode)
            }
            LoopTarget::Assignment { target, first_row } => {
                self.prepare_pattern_target(target, first_row, PatternMode::Assigns)?;
                self.bind_target(target, first_row, value, PatternMode::Assigns)
            }
        }
    }

    /// The head of a `for-in` or `for-of` loop: its bindings get declared, and the expression gets evaluated with them
    /// being in their dead zone. Gives what the bindings need in each iteration, and leaves the value in `source`.
    fn sweep_loop_head(
        &mut self,
        statement: NodeId,
        target: LoopTarget,
        position: u32,
        source: Operand,
    ) -> Result<(Option<ScopeBindings>, GetIteratorMode), OutOfStack> {
        let tree = self.tree;
        let right = NodeId(tree.extra_at(tree.node_b(statement)));
        let bindings = self.begin_scope_bindings(position);
        // OPTIMIZATION: ForIn/OfHeadEvaluation puts the loop bindings in their dead zone while evaluating
        // the RHS. Reading a local or `this` and following named properties cannot refer to a captured
        // loop binding. Getters run in their own lexical environments. Check after declaring the loop
        // names so that e.g. `for (const x of x.items)` still shadows the outer x.
        let environment = bindings.and_then(|bindings| {
            let mut base = tree.skip_parens(right);
            while tree.node_tag(base) == tag::MEMBER {
                base = tree.expression_a(base);
            }
            if tree.node_tag(base) == tag::THIS
                || (tree.node_tag(base) == tag::IDENT && self.context.scope.is_local(Name(tree.node_a(base))))
            {
                return None;
            }
            Some(self.enter_scope_environment(bindings, false))
        });
        self.push_control(Control::Block { environment });
        if let LoopTarget::Declared { target, kind, .. } = target {
            self.declare_target_names(target, kind);
        }
        self.sweep_rows(tree.node_a(statement) as usize + 1, right.index() + 1)?;
        let mode = if matches!(self.top_value_kind(), ValKind::DirectIterator(_)) {
            GetIteratorMode::Direct
        } else {
            GetIteratorMode::SyncAllowFastArray
        };
        let value = self.pop_operand().0;
        self.current_source_offset = SourceOffset(tree.node_pos(statement));
        self.move_value_to(source, value);
        self.pop_control();
        if let Some(environment) = environment {
            self.leave_scope_environment(environment);
        }
        self.end_of_statement();
        Ok((bindings, mode))
    }

    /// The code that runs for each value of a loop.
    fn sweep_loop_body(
        &mut self,
        statement: NodeId,
        target: LoopTarget,
        bindings: Option<ScopeBindings>,
        value: Operand,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let extra = tree.node_b(statement);
        let (right, body) = (tree.extra_at(extra), tree.extra_at(extra + 1));
        let environment: Option<ScopeEnvironment> =
            bindings.map(|bindings| self.enter_scope_environment(bindings, false));
        self.push_control(Control::Block { environment });
        self.current_source_offset = SourceOffset(tree.node_pos(statement));
        if let LoopTarget::Declared {
            target: pattern, kind, ..
        } = target
            && kind != DeclarationKind::Var
            && matches!(tree.node_tag(pattern), tag::ARRAY_PATTERN | tag::OBJECT_PATTERN)
            && tree.pattern_contains_expression(pattern.0)
        {
            // NB: The bindings of each iteration are new, and the code of the pattern sees them in their dead zone.
            for_each_bound_identifier(tree, pattern, &mut |identifier| {
                let ident = self.identifier_of(Name(tree.node_a(identifier)));
                self.put_in_dead_zone(ident);
            });
        }
        self.assign_to_loop_target(target, value)?;
        self.end_of_statement();
        self.sweep_rows(right as usize + 1, body as usize + 1)?;
        self.end_disposal();
        self.pop_control();
        if let Some(environment) = environment {
            self.leave_scope_environment(environment);
        }
        Ok(())
    }

    fn sweep_for_in(&mut self, statement: NodeId, first_row: usize, position: u32) -> Result<(), OutOfStack> {
        let target = self.loop_target(statement, first_row)?;
        let held = self.hold_registers();
        let source = self.held_register();
        let (bindings, _) = self.sweep_loop_head(statement, target, position, source)?;
        self.reset_completion();

        // NB: Nothing reads the source once the iterator has it.
        let receiver = source;
        let keys = self.held_register();
        let cursor = self.held_register();
        let value = self
            .local_for_loop_values(target)
            .unwrap_or_else(|| self.held_register());
        let done = self.held_register();
        let end_label = self.new_label();
        let update_label = self.new_label();
        let not_nullish = self.new_label();
        self.put(op::JumpNullish {
            condition: source,
            true_target: end_label,
            false_target: not_nullish,
        });
        self.bind_label(not_nullish);
        let cache = self.next_object_property_iterator_cache();
        self.put(op::GetObjectPropertyIterator {
            dst_keys: keys,
            dst_receiver: receiver,
            object: source,
            cache,
        });
        let zero = self.context.constants.add_i32(0);
        self.emit_mov(cursor, zero);

        self.bind_reachable_label(update_label);
        self.put(op::ObjectPropertyIteratorNext {
            dst_value: value,
            dst_done: done,
            receiver,
            keys,
            cursor,
        });
        self.jump_if(done, end_label);

        self.push_control(Control::Loop {
            continue_label: update_label,
            break_label: end_label,
            kind: LoopKind::Ordinary,
        });
        self.context.stream.loop_depth += 1;
        self.sweep_loop_body(statement, target, bindings, value)?;
        self.context.stream.loop_depth -= 1;
        self.pop_control();
        self.jump(update_label);
        self.bind_label(end_label);

        self.context.scope.block_end();
        self.release_held_registers(held);
        self.end_of_statement();
        Ok(())
    }

    fn sweep_for_of(
        &mut self,
        statement: NodeId,
        first_row: usize,
        position: u32,
        is_await: bool,
    ) -> Result<(), OutOfStack> {
        let target = self.loop_target(statement, first_row)?;
        let held = self.hold_registers();
        let source = self.held_register();
        let (bindings, mode) = self.sweep_loop_head(statement, target, position, source)?;
        self.reset_completion();

        // NB: Nothing reads the source once the iterator has it.
        let object = source;
        let next = self.held_register();
        let iterator_done = self.held_register();
        let value = self
            .local_for_loop_values(target)
            .unwrap_or_else(|| self.held_register());
        let cache = self.next_property_lookup_cache();
        // NB: GetIterator records the kind of iterator it got where IteratorNextUnpack reads it.
        let keyed_feedback = self.next_keyed_feedback();
        self.put(op::GetIterator {
            dst_iterator_object: object,
            dst_iterator_next: next,
            dst_iterator_done: iterator_done,
            iterable: source,
            mode: if is_await { GetIteratorMode::Async } else { mode } as u8,
            cache,
            keyed_feedback,
        });

        let outer_handler = self.handler();
        let entry_environment = self.current_lexical_environment();
        let end_label = self.new_label();
        let update_label = self.new_label();
        let close_handler = Handler {
            label: self.new_label(),
            catches: false,
        };
        let iterator = OpenIterator {
            object,
            next,
            outer_handler,
            is_async: is_await,
        };
        self.push_control(Control::Loop {
            continue_label: update_label,
            break_label: end_label,
            kind: LoopKind::ForOf(iterator),
        });

        self.bind_reachable_label(update_label);
        if is_await {
            let held = self.hold_registers();
            let result = self.held_register();
            // NB: A result that is not an object only throws once it is awaited.
            self.put_call(result, next, object, &[]);
            let awaited = generate_await_of_value(self, result);
            self.put(op::ThrowIfNotObject { src: awaited });
            let done_key = self.intern_property_key_text(crate::utf16::Utf16View::Ascii(b"done"));
            let done = self.held_register();
            self.put_get(done, awaited, PropertyKey::Named(done_key));
            self.jump_if(done, end_label);
            let value_key = self.intern_property_key_text(crate::utf16::Utf16View::Ascii(b"value"));
            self.put_get(value, awaited, PropertyKey::Named(value_key));
            self.release_held_registers(held);
        } else {
            self.put(op::IteratorNextUnpack {
                dst_value: value,
                iterator_object: object,
                iterator_next: next,
                iterator_done,
                keyed_feedback,
            });
            self.jump_if(iterator_done, end_label);
        }

        // NB: What goes wrong in the iterator itself is no reason to close it.
        self.set_handler(Some(close_handler));
        self.context.stream.loop_depth += 1;
        self.sweep_loop_body(statement, target, bindings, value)?;
        self.context.stream.loop_depth -= 1;
        self.jump(update_label);
        self.pop_control();
        self.set_handler(outer_handler);

        self.bind_reachable_label(close_handler.label);
        self.close_iterator_after_exception(iterator, None, entry_environment);

        self.bind_label(end_label);
        self.context.scope.block_end();
        self.release_held_registers(held);
        self.end_of_statement();
        Ok(())
    }

    /// Closes an iterator on the way to whoever handles an exception, which stays what gets thrown.
    fn close_iterator_after_exception(
        &mut self,
        iterator: OpenIterator,
        done: Option<Operand>,
        entry_environment: Operand,
    ) {
        let error = self.temporary();
        let value_feedback = self.next_value_feedback();
        self.put(op::Catch {
            value_feedback,
            dst: error,
        });
        self.restore_lexical_environment(entry_environment);
        let rethrow = self.new_label();
        if iterator.is_async {
            // NB: Whatever goes wrong while closing makes no difference to what gets thrown.
            let handler = self.handler();
            let ignore_error = self.new_label();
            self.set_handler(Some(Handler {
                label: ignore_error,
                catches: false,
            }));
            let held = self.hold_registers();
            self.put_async_iterator_return(iterator, rethrow);
            self.release_held_registers(held);
            self.jump(rethrow);
            self.set_handler(handler);
            self.bind_reachable_label(ignore_error);
            let ignored = self.temporary();
            let value_feedback = self.next_value_feedback();
            self.put(op::Catch {
                value_feedback,
                dst: ignored,
            });
            self.bind_reachable_label(rethrow);
            self.put(op::Throw { src: error });
            return;
        }
        if let Some(done) = done {
            self.jump_if(done, rethrow);
        }
        let cache = self.next_property_lookup_cache();
        self.put(op::IteratorClose {
            iterator_object: iterator.object,
            iterator_next: iterator.next,
            exception: Some(error),
            cache,
        });
        self.bind_label(rethrow);
        self.put(op::Throw { src: error });
    }

    // --- Parameters ---

    /// What the parameters of `function` are, for `declare_parameters()`.
    pub(super) fn sweep_parameter_names(&mut self, function: NodeId) {
        let tree = self.tree;
        let parameters = parameters_of(tree, function);
        let mut names = std::mem::take(&mut self.context.scope.spare_parameter_names);
        let mut shapes = std::mem::take(&mut self.context.scope.spare_parameter_shapes);
        if self.context.scope.has_simple_parameters() {
            names.extend(parameters.iter().map(|parameter| Name(tree.node_a(parameter))));
        } else {
            for parameter in parameters.iter() {
                let first_name = names.len();
                for_each_bound_identifier(tree, parameter, &mut |identifier| {
                    names.push(Name(tree.node_a(identifier)));
                });
                let target = match tree.node_tag(parameter) {
                    tag::REST | tag::ASSIGN_PATTERN => NodeId(tree.node_a(parameter)),
                    _ => parameter,
                };
                shapes.push(ParameterShape {
                    name_count: u32_from_usize(names.len() - first_name),
                    is_name: tree.node_tag(target) == tag::IDENT,
                    has_expression: parameter_has_expression(tree, parameter),
                });
            }
        }
        self.declare_parameters(&names, &shapes);
        names.clear();
        shapes.clear();
        self.context.scope.spare_parameter_names = names;
        self.context.scope.spare_parameter_shapes = shapes;
    }

    /// The functions that a block declares exist from its start. `function` is the first one, and each knows the next.
    pub(super) fn instantiate_functions_of_block(&mut self, mut function: NodeId) {
        let tree = self.tree;
        while function.0 != 0 {
            let name = Name(tree.node_b(NodeId(function.0 + 1)));
            self.instantiate_function_of_block(name, tree.node_b(function));
            function = NodeId(tree.node_a(function));
        }
    }

    /// The code that gives parameters that are more than a name their values, which comes first in the rows.
    pub(super) fn sweep_parameters(&mut self, function: NodeId) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let parameters = parameters_of(tree, function);
        if self.context.scope.current_parameter.is_none() {
            self.end_of_parameters();
            return Ok(());
        }
        let mut row = FIRST_ROW_OF_REPARSED_FUNCTION;
        for (index, parameter) in parameters.iter().enumerate() {
            let first_row = row;
            row = parameter.index() + 1;
            let index = u32_from_usize(index);
            self.context.scope.current_parameter = Some(index);
            let argument = Operand::argument(index);
            self.current_source_offset = SourceOffset(tree.node_pos(parameter));
            let target = match tree.node_tag(parameter) {
                tag::REST => {
                    self.put(op::CreateRestParams {
                        dst: argument,
                        rest_index: index,
                    });
                    NodeId(tree.node_a(parameter))
                }
                tag::ASSIGN_PATTERN => {
                    let target = NodeId(tree.node_a(parameter));
                    let default = NodeId(tree.node_b(parameter));
                    let name = (tree.node_tag(target) == tag::IDENT).then(|| Name(tree.node_a(target)));
                    self.apply_pattern_default(default, target.index() + 1, argument, name)?;
                    target
                }
                _ => parameter,
            };
            if tree.node_tag(target) == tag::IDENT {
                let name = Name(tree.node_a(target));
                if matches!(self.identifier_of(name), Identifier::Local { .. }) {
                    // NB: A generator leaves its frame, and with it the arguments that the frame was called with.
                    if tree.node_tag(parameter) == tag::REST && self.enclosing_function_kind == FunctionKind::Normal {
                        self.context.stream.rest_parameter = Some(index);
                    }
                } else {
                    let identifier = self.intern_identifier(name);
                    emit_initialize_lexical_binding(self, identifier, argument);
                    self.context.scope.mark_initialized(name);
                }
            } else {
                self.bind_target(target, first_row, argument, PatternMode::Declares(DeclarationKind::Let))?;
            }
            self.end_of_statement();
        }
        self.end_of_parameters();
        Ok(())
    }

    // --- Patterns ---

    /// `let { a } = b`, whose names exist before the initializer and get their values after it.
    fn sweep_pattern_declarator(
        &mut self,
        declarator: NodeId,
        first_row: usize,
        kind: DeclarationKind,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let target = NodeId(tree.node_a(declarator));
        let init = NodeId(tree.node_b(declarator));
        let position = self.current_source_offset;
        self.declare_target_names(target, kind);
        let value = self.sweep_value(target.index() + 1, init)?;
        self.current_source_offset = position;
        let mode = self.mode_of_declared_pattern(kind);
        self.bind_target(target, first_row, value, mode)?;
        self.end_of_statement();
        Ok(())
    }

    fn mode_of_declared_pattern(&self, kind: DeclarationKind) -> PatternMode {
        let scope = &self.context.scope;
        let is_sloppy_eval = scope.is_program_without_globals() && !self.strict;
        // NB: The object of a `with` around the code, or around the non-strict `eval` that it is the code of, can have
        //     a property of the name of a `var`, which makes it a reference like any other.
        if kind == DeclarationKind::Var && (scope.is_in_with() || is_sloppy_eval) {
            PatternMode::Assigns
        } else {
            PatternMode::Declares(kind)
        }
    }

    /// `[a, b] = c`, whose value is what is on the right side.
    fn sweep_assignment_pattern(&mut self, assignment: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let pattern = NodeId(tree.node_a(assignment));
        let right = NodeId(tree.node_b(assignment));
        let first_temporary = self.next_temporary();
        // NB: Whether some of what follows runs depends on what the pattern finds.
        self.copy_locals_on_stack();
        let value = self.sweep_value(pattern.index() + 1, right)?;
        let dst = self.temporary();
        self.move_value_to(dst, value);
        let stream_mark = self.hold_registers();
        self.current_source_offset = SourceOffset(tree.node_pos(assignment));
        self.bind_target(pattern, first_row, dst, PatternMode::Assigns)?;
        self.release_held_registers(stream_mark);
        self.push_value(dst, first_temporary);
        Ok(())
    }

    /// Evaluates the reference that `element` of an assignment pattern stands for, which stays on the stack until
    /// `bind_target()` gets to it.
    fn prepare_pattern_target(
        &mut self,
        element: NodeId,
        first_row: usize,
        mode: PatternMode,
    ) -> Result<(), OutOfStack> {
        if mode != PatternMode::Assigns {
            return Ok(());
        }
        let tree = self.tree;
        let target = if tree.node_tag(element) == tag::ASSIGN_PATTERN {
            NodeId(tree.node_a(element))
        } else {
            element
        };
        let target = tree.skip_parens(target);
        if matches!(tree.node_tag(target), tag::ARRAY_PATTERN | tag::OBJECT_PATTERN) {
            return Ok(());
        }
        let position = self.current_source_offset;
        self.sweep_reference(target, first_row)?;
        self.current_source_offset = position;
        Ok(())
    }

    /// Evaluates the reference `target`, whose rows start at `first_row`, which stays on the stack for what gets written
    /// to it. Something that is no reference gets evaluated and goes no further.
    fn sweep_reference(&mut self, target: NodeId, first_row: usize) -> Result<(), OutOfStack> {
        let tree = self.tree;
        if let Some(property) = Property::of_row(tree.node_tag(target), tree.node_b(target)) {
            self.sweep_rows(first_row, target.index())?;
            self.target_of_property(property);
            return Ok(());
        }
        match tree.node_tag(target) {
            target_tag if target_tag == tag::IDENT || (tag::IDENT_MARKED..tag::MEMBER_MARKED).contains(&target_tag) => {
                let ident = self.identifier_of(Name(tree.node_a(target)));
                self.target_of_identifier(ident, TargetBinding::MightAppear);
            }
            _ => {
                self.sweep_rows(first_row, target.index() + 1)?;
                self.invalid_target();
            }
        }
        Ok(())
    }

    /// What is bound by `target`, an identifier or a pattern, gets declared in the order of the source.
    fn declare_target_names(&mut self, target: NodeId, kind: DeclarationKind) {
        let tree = self.tree;
        for_each_bound_identifier(tree, target, &mut |identifier| {
            self.current_source_offset = SourceOffset(tree.node_pos(identifier));
            let ident = self.declare_binding(Name(tree.node_a(identifier)), kind);
            // NB: Whatever a run through this code before left in a local, it is in its dead zone here.
            if kind != DeclarationKind::Var {
                self.put_in_dead_zone(ident);
            }
        });
    }

    /// Puts a lexical binding that lives in a register back in its dead zone.
    fn put_in_dead_zone(&mut self, ident: Identifier) {
        if let Identifier::Local { slot, .. } = ident
            && slot.is_local()
        {
            let empty = self.context.constants.add_empty();
            self.emit_mov(slot, empty);
        }
    }

    /// Gives `value` to `target`, an identifier or a pattern, whose rows start at `first_row`.
    fn bind_target(
        &mut self,
        target: NodeId,
        first_row: usize,
        value: Operand,
        mode: PatternMode,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let target = tree.skip_parens(target);
        match (tree.node_tag(target), mode) {
            (tag::ARRAY_PATTERN, _) => self.bind_array_pattern(target, first_row, value, mode),
            (tag::OBJECT_PATTERN, _) => self.bind_object_pattern(target, first_row, value, mode),
            (_, PatternMode::Assigns) => {
                let (reference, _) = self.pop_target();
                self.assign_to_target(reference, value);
                Ok(())
            }
            (_, PatternMode::Declares(kind)) => {
                let name = Name(tree.node_a(target));
                let ident = if self.context.scope.is_program() {
                    self.declare_binding(name, kind)
                } else {
                    self.identifier_of(name)
                };
                self.store_declared(ident, value, kind);
                Ok(())
            }
        }
    }

    /// What `value` becomes if it is `undefined`, for a default in a pattern at `element`, which starts at `first_row`.
    fn apply_pattern_default(
        &mut self,
        default: NodeId,
        first_row: usize,
        value: Operand,
        name: Option<Name>,
    ) -> Result<(), OutOfStack> {
        self.copy_locals_on_stack();
        let end_label = self.new_label();
        let next = self.new_label();
        self.put(op::JumpUndefined {
            condition: value,
            true_target: next,
            false_target: end_label,
        });
        self.bind_label(next);
        let name = name.map(|name| self.intern_identifier(name));
        self.set_pending_function_name(default, name);
        let first_temporary = self.next_temporary();
        let position = self.current_source_offset;
        let default_value = self.sweep_value(first_row, default)?;
        self.current_source_offset = position;
        self.context.stream.pending_function_name = None;
        self.move_value_to(value, default_value);
        self.release_temporaries_from(first_temporary);
        self.bind_label(end_label);
        Ok(())
    }

    /// Whatever anonymous function or class `value` is takes `name` as its name.
    fn set_pending_function_name(&mut self, value: NodeId, name: Option<IdentifierTableIndex>) {
        if is_anonymous_function_definition(self.tree, value) {
            self.context.stream.pending_function_name = name;
        }
    }

    /// Gives what an element of a pattern got to its target, after the default that it may have.
    fn bind_pattern_element(
        &mut self,
        element: NodeId,
        first_row: usize,
        value: Operand,
        mode: PatternMode,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let (target, default) = if tree.node_tag(element) == tag::ASSIGN_PATTERN {
            (NodeId(tree.node_a(element)), Some(NodeId(tree.node_b(element))))
        } else {
            (element, None)
        };
        if let Some(default) = default {
            let target_tag = tree.node_tag(target);
            let is_name = target_tag == tag::IDENT || (tag::IDENT_MARKED..tag::MEMBER_MARKED).contains(&target_tag);
            let name = is_name.then(|| Name(tree.node_a(target)));
            self.apply_pattern_default(default, target.index() + 1, value, name)?;
        }
        self.bind_target(target, first_row, value, mode)
    }

    fn bind_object_pattern(
        &mut self,
        pattern: NodeId,
        first_row: usize,
        value: Operand,
        mode: PatternMode,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let held = self.hold_registers();
        self.put(op::ThrowIfNullish { src: value });
        // NB: Every property comes from the value that the pattern started with, whatever gets written along the way.
        let object = if self.context.scope.may_be_overwritten(value) {
            let copy = self.held_register();
            self.emit_mov(copy, value);
            copy
        } else {
            value
        };
        let items = tree.node_list(tree.node_a(pattern));
        let has_rest = !items.is_empty() && tree.node_tag(items.at(items.len() - 1)) == tag::REST;
        let mut excluded_names = Vec::new();
        let mut first_temporary = self.next_temporary();
        let mut row = first_row;
        for item in items.iter() {
            let item_tag = tree.node_tag(item);
            if item_tag == tag::REST {
                let target = NodeId(tree.node_a(item));
                self.prepare_pattern_target(target, row, mode)?;
                let excluded_names_are_in_array = self.fit_operand_list(&mut excluded_names);
                let copy = self.temporary();
                self.put_with_destination(op::CopyObjectExcludingProperties {
                    dst: copy,
                    from_object: object,
                    excluded_names_are_in_array,
                    excluded_names: &excluded_names,
                });
                self.bind_target(target, row, copy, mode)?;
                break;
            }
            let (element, element_first_row);
            let property_value;
            let element_registers = (item_tag == tag::COMPUTED_PROPERTY && !has_rest).then(|| self.hold_registers());
            match item_tag {
                tag::SHORTHAND => {
                    let name = Name(tree.node_a(item));
                    self.prepare_pattern_target(NodeId(tree.node_b(item)), row, mode)?;
                    property_value = self.temporary();
                    let key = self.intern_property_key(name);
                    self.put_get(property_value, object, PropertyKey::Named(key));
                    if has_rest {
                        let text = tree.name_text(name);
                        excluded_names.push(self.add_constant_string_view(text));
                    }
                    // NB: The row of the key is the identifier that gets bound, which has no rows of its own.
                    element = NodeId(tree.node_b(item));
                    element_first_row = row;
                }
                tag::COMPUTED_PROPERTY => {
                    let key = NodeId(tree.node_a(item));
                    let position = self.current_source_offset;
                    let key_value = self.sweep_value(row, key)?;
                    self.current_source_offset = position;
                    let converted = emit_to_primitive_property_key(self, key_value);
                    if has_rest {
                        excluded_names.push(converted);
                        // NB: Rest needs this key after the other properties have been bound.
                        first_temporary = self.next_temporary();
                    }
                    element = NodeId(tree.node_b(item));
                    // NB: A mark comes after a computed key.
                    element_first_row = key.index() + 2;
                    self.prepare_pattern_target(element, element_first_row, mode)?;
                    property_value = self.temporary();
                    let key = self.property_key_of_operand(converted);
                    self.put_get(property_value, object, key);
                }
                _ => {
                    let key = NodeId(tree.node_a(item));
                    let text = tree.fixed_key_text(key.0);
                    element = NodeId(tree.node_b(item));
                    // NB: The mark of a BigInt key has nothing to go by here.
                    element_first_row = key.index() + 1 + usize::from(tree.node_tag(key) == tag::BIGINT);
                    self.prepare_pattern_target(element, element_first_row, mode)?;
                    property_value = self.temporary();
                    if tree.node_tag(key) == tag::IDENT_KEY {
                        let property_key = self.intern_property_key(Name(tree.node_a(key)));
                        self.put_get(property_value, object, PropertyKey::Named(property_key));
                    } else {
                        let property_key = self.intern_property_key_text(text.view());
                        self.put_get(property_value, object, PropertyKey::Named(property_key));
                    }
                    if has_rest {
                        let name = match &text {
                            StringLiteralText::Source(view) => self.add_constant_string_view(*view),
                            StringLiteralText::Processed(value) => self.context.constants.add_string(value.clone()),
                        };
                        excluded_names.push(name);
                    }
                }
            }
            self.bind_pattern_element(element, element_first_row, property_value, mode)?;
            if let Some(registers) = element_registers {
                self.release_held_registers(registers);
            }
            self.release_temporaries_from(first_temporary);
            row = item.index() + 1;
        }
        self.release_held_registers(held);
        Ok(())
    }

    fn bind_array_pattern(
        &mut self,
        pattern: NodeId,
        first_row: usize,
        value: Operand,
        mode: PatternMode,
    ) -> Result<(), OutOfStack> {
        let tree = self.tree;
        let held = self.hold_registers();
        let object = self.held_register();
        let next = self.held_register();
        let done = self.held_register();
        let cache = self.next_property_lookup_cache();
        // NB: GetIterator records the kind of iterator it got where the steps below read it.
        let keyed_feedback = self.next_keyed_feedback();
        self.put(op::GetIterator {
            dst_iterator_object: object,
            dst_iterator_next: next,
            dst_iterator_done: done,
            iterable: value,
            mode: GetIteratorMode::SyncAllowFastArray as u8,
            cache,
            keyed_feedback,
        });

        let outer_handler = self.handler();
        let entry_environment = self.current_lexical_environment();
        let close_handler = Handler {
            label: self.new_label(),
            catches: false,
        };
        let items = tree.node_list(tree.node_a(pattern));
        let ends_in_rest = items
            .iter()
            .next_back()
            .is_some_and(|item| tree.node_tag(item) == tag::REST);
        let needs_close_handler = items.iter().any(|item| match tree.node_tag(item) {
            tag::HOLE => false,
            tag::REST => mode == PatternMode::Assigns,
            _ => true,
        });
        let element_handler = if needs_close_handler {
            Some(close_handler)
        } else {
            outer_handler
        };
        let iterator = OpenIterator {
            object,
            next,
            outer_handler,
            is_async: false,
        };
        self.push_control(Control::ArrayPattern { iterator, done });
        self.set_handler(element_handler);

        let mut row = first_row;
        for (index, item) in items.iter().enumerate() {
            let first_temporary = self.next_temporary();
            let is_rest = tree.node_tag(item) == tag::REST;
            if tree.node_tag(item) == tag::HOLE {
                let after_step = self.new_label();
                if index != 0 {
                    self.jump_if(done, after_step);
                }
                self.set_handler(outer_handler);
                self.put(op::IteratorStep {
                    iterator_object: object,
                    iterator_next: next,
                    iterator_done: done,
                    keyed_feedback,
                });
                self.set_handler(element_handler);
                self.bind_label(after_step);
                row = item.index() + 1;
                continue;
            }
            let element = if is_rest { NodeId(tree.node_a(item)) } else { item };
            self.prepare_pattern_target(element, row, mode)?;
            let element_value = self.temporary();
            if is_rest {
                self.set_handler(outer_handler);
                self.put_with_destination(op::IteratorToArray {
                    dst: element_value,
                    iterator_object: object,
                    iterator_next_method: next,
                    iterator_done_property: done,
                });
                self.pop_control();
                self.bind_target(NodeId(tree.node_a(item)), row, element_value, mode)?;
                break;
            }
            self.set_handler(outer_handler);
            // OPTIMIZATION: IteratorNextUnpack checks [[Done]] and produces undefined for an exhausted iterator.
            self.put(op::IteratorNextUnpack {
                dst_value: element_value,
                iterator_object: object,
                iterator_next: next,
                iterator_done: done,
                keyed_feedback,
            });
            self.set_handler(element_handler);
            self.bind_pattern_element(item, row, element_value, mode)?;
            self.release_temporaries_from(first_temporary);
            row = item.index() + 1;
        }

        let end_label = self.new_label();
        if ends_in_rest {
            if needs_close_handler {
                self.jump(end_label);
            }
        } else {
            self.pop_control();
            self.set_handler(outer_handler);
            // NB: An empty pattern never steps the iterator, so it always needs closing.
            self.put_iterator_close(iterator, (!items.is_empty()).then_some(done), end_label);
        }
        if needs_close_handler {
            self.bind_reachable_label(close_handler.label);
            self.close_iterator_after_exception(iterator, Some(done), entry_environment);
        }
        self.bind_label(end_label);
        self.release_held_registers(held);
        Ok(())
    }
}

/// Adds `element`, the next element of a class, to what the constructor of the class adds to `this`, if it does.
fn note_instance_element(instance_elements: &mut InstanceElements, element: &PendingClassElement) {
    if element.is_static {
        return;
    }
    if element.kind != ClassElementKind::Field {
        instance_elements.has_private_methods |= element.is_private;
        return;
    }
    let value = match &element.literal_value {
        Some(value) => InstanceFieldValue::Literal(value.clone()),
        None if element.shared_function_data_index.is_some() => InstanceFieldValue::ResultOfInitializer,
        None => InstanceFieldValue::Undefined,
    };
    instance_elements.fields.push(InstanceField {
        has_fixed_name: element.identifier.is_some() && !element.is_private,
        value,
    });
}

/// The value of an initializer of a field that is a literal.
fn literal_initializer(generator: &Generator<'_>, initializer: NodeId) -> Option<PendingLiteralValue> {
    let tree = generator.tree;
    match tree.node_tag(initializer) {
        tag::NUM => Some(PendingLiteralValue::Number(tree.number_value(initializer))),
        tag::TRUE => Some(PendingLiteralValue::Boolean(true)),
        tag::FALSE => Some(PendingLiteralValue::Boolean(false)),
        tag::NULL => Some(PendingLiteralValue::Null),
        tag::STR => Some(PendingLiteralValue::String(
            tree.string_literal_text(initializer.0).into_string(),
        )),
        tag::UNARY if UnaryOp::from_token(tree.node_b(initializer)) == UnaryOp::Minus => {
            let operand = tree.expression_a(initializer);
            (tree.node_tag(operand) == tag::NUM).then(|| PendingLiteralValue::Number(-tree.number_value(operand)))
        }
        _ => None,
    }
}

/// Whether a parameter has anything that gets evaluated in it.
fn parameter_has_expression(tree: &SyntaxTree<'_>, parameter: NodeId) -> bool {
    let target = match tree.node_tag(parameter) {
        tag::ASSIGN_PATTERN => return true,
        tag::REST => NodeId(tree.node_a(parameter)),
        _ => parameter,
    };
    matches!(tree.node_tag(target), tag::ARRAY_PATTERN | tag::OBJECT_PATTERN)
        && tree.pattern_contains_expression(target.0)
}

/// Calls `callback` with the identifier of each of the BoundNames of `target`, an identifier or a binding pattern, in
/// the order of the source.
fn for_each_bound_identifier(tree: &SyntaxTree<'_>, target: NodeId, callback: &mut impl FnMut(NodeId)) {
    match tree.node_tag(target) {
        tag::ARRAY_PATTERN | tag::OBJECT_PATTERN => {
            for item in tree.node_list(tree.node_a(target)).iter() {
                match tree.node_tag(item) {
                    tag::HOLE => {}
                    tag::PROPERTY | tag::COMPUTED_PROPERTY | tag::SHORTHAND => {
                        for_each_bound_identifier(tree, NodeId(tree.node_b(item)), callback);
                    }
                    _ => for_each_bound_identifier(tree, item, callback),
                }
            }
        }
        tag::REST | tag::ASSIGN_PATTERN => for_each_bound_identifier(tree, NodeId(tree.node_a(target)), callback),
        _ => callback(target),
    }
}

/// What a function has for parameters.
#[inline(always)]
fn parameters_of<'a>(tree: &'a SyntaxTree<'a>, function: NodeId) -> NodeList<'a> {
    tree.node_list(tree.extra_at(tree.node_a(function)))
}
