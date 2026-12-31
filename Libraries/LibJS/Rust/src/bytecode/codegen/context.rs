/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of a compile. [`CodegenContext`] holds everything with memory of its own, which every compile of a thread
//! reuses, and [`Generator`] the rest of what one compile needs.

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::sync::Arc;

use ak::{Generation, GenerationCounter};

use crate::ast::FunctionKind;
use crate::ast::Name;
use crate::ast::SyntaxTree;
use crate::bytecode::executable_data::ConstantValue;
use crate::bytecode::executable_data::ExecutableCacheCounts;
use crate::bytecode::executable_data::InstanceElements;
use crate::bytecode::executable_data::PendingClassBlueprint;
use crate::bytecode::executable_data::TemplateStrings;
use crate::bytecode::executable_data::{EnvironmentLayout, OuterBindingStore};
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::bytecode::source_map::SourceOffset;
use crate::parser::EnclosingCode;
use crate::utf16::Utf16View;

use super::constants::ConstantTable;
use super::environment::BindingLocation;
use super::environment::EnclosingEnvironmentScope;
use super::environment::EnvironmentCoordinateScope;
use super::members::PropertyKey;
use super::names::NameClass;
use super::names::NameTables;

/// The most entries that a table keeps its memory for when the next compile takes over.
pub(super) const MAXIMUM_SPARE_CAPACITY: usize = 1024;

const MAXIMUM_SPARE_BYTECODE_SIZE: usize = 64 * 1024;

/// Everything of a compile that has memory of its own, which stays around for the next compile on the thread. It resets
/// by clearing and by moving on to a new generation, never by allocating anew.
#[derive(Default)]
pub struct CodegenContext {
    pub(super) stream: super::stream::Stream,
    pub(super) scope: super::scope::CodeScope,
    pub(super) constants: ConstantTable,
    pub(super) names: NameTables,

    pub(super) function_environment_layout: Option<Arc<EnvironmentLayout>>,
    pub(super) environment_layouts: Vec<Option<Arc<EnvironmentLayout>>>,
    pub(super) environment_coordinate_scope_stack: Vec<EnvironmentCoordinateScope>,
    /// The bindings of the environments around the code that it stores to, with duplicates.
    pub(super) outer_binding_stores: Vec<OuterBindingStore>,
    pub(super) annexb_function_names: Vec<Name>,

    /// Caches `known_binding_location()` by identifier, with the `environment_generation` it is valid for.
    pub(super) binding_locations: Vec<(Generation, Option<BindingLocation>)>,
    /// What moves on whenever an environment or a binding of one comes or goes.
    pub(super) environment_generation: GenerationCounter,
    /// The values of the NewPrimitiveArray being put together.
    pub(super) primitive_values: Vec<u64>,
}

impl CodegenContext {
    /// Drops what the last compile left, so that the next one starts from nothing.
    fn clear(&mut self) {
        self.environment_coordinate_scope_stack.clear();
        self.function_environment_layout = None;
        self.environment_layouts.clear();
        self.outer_binding_stores.clear();
        self.annexb_function_names.clear();
        self.environment_generation.advance();
        self.stream.clear();
        self.scope.clear();
        self.constants.clear();
        self.names.clear();
    }
}

thread_local! {
    /// The context of this thread. A compile nested in another one finds nothing here and starts from nothing.
    static SPARE_CONTEXT: Cell<Option<Box<CodegenContext>>> = const { Cell::new(None) };
}

/// The state of generating code for one function.
pub struct Generator<'t> {
    pub(super) tree: &'t SyntaxTree<'t>,
    pub(super) context: ManuallyDrop<Box<CodegenContext>>,

    pub(super) current_source_offset: SourceOffset,
    pub(super) strict: bool,
    /// Whether the code can change the running lexical environment. Without that, nothing saves or restores it.
    pub(super) creates_environment: bool,
    pub(super) stack_limit: usize,

    pub(super) this_value_needs_resolution: bool,
    pub(super) enclosing_function_kind: FunctionKind,
    pub(super) builtin_abstract_operations_enabled: bool,
    pub(super) eager_compile_direct_iifes: bool,
    pub(super) contains_direct_call_to_eval_in_non_strict_mode: bool,
    /// Whether the code makes private or variable environments, so that it starts with `EnterWithOwnEnvironments`.
    pub(super) keeps_own_environments: bool,
    /// Whether the code is a sloppy function that uses its this value, which its callers pass as it is, so that it
    /// starts with `EnterCoercingThis`.
    pub(super) coerces_this: bool,
    pub(super) enclosing_environment_scope: Option<Arc<EnclosingEnvironmentScope>>,
    /// What the function adds to its `this` if it is the constructor of a class with fields or private methods.
    pub(super) instance_elements: Option<&'t InstanceElements>,
    pub(super) variable_environment_coordinate_scope_index: Option<usize>,
    /// The code around the function, if this is no program.
    pub(super) enclosing_code: Option<Arc<EnclosingCode>>,

    pub(super) class_blueprints: Vec<PendingClassBlueprint>,

    pub(super) cache_counts: ExecutableCacheCounts,
    pub(super) template_strings: Vec<TemplateStrings>,
    pub(super) object_property_iterator_cache_count: u32,
}

// A dead segment discards the instruction and its placeholder index. Emission into a live function head
// uses that segment's own cursor and reserves slots as usual.
macro_rules! next_shared_slot_method {
    ($method:ident, $field:ident, $index:ty) => {
        #[inline(always)]
        pub(super) fn $method(&mut self) -> $index {
            if self.is_stream_dead() {
                return 0;
            }
            let index = self.cache_counts.$field.min(UNCACHED_SITE);
            self.cache_counts.$field = index + 1;
            index.into()
        }
    };
}

impl Drop for Generator<'_> {
    fn drop(&mut self) {
        // SAFETY: This is the last that anything sees of the context.
        let mut context = unsafe { ManuallyDrop::take(&mut self.context) };
        // NB: Free an outsized context rather than keep its memory for good.
        if context.stream.bytecode_capacity() > MAXIMUM_SPARE_BYTECODE_SIZE {
            return;
        }
        context.clear();
        SPARE_CONTEXT.set(Some(context));
    }
}

impl<'t> Generator<'t> {
    pub(super) fn new(
        tree: &'t SyntaxTree<'t>,
        enclosing_code: Option<Arc<EnclosingCode>>,
        stack_limit: usize,
    ) -> Self {
        let mut context = SPARE_CONTEXT.take().unwrap_or_default();
        context.names.begin_compile(&tree.script);
        Self {
            tree,
            context: ManuallyDrop::new(context),
            current_source_offset: SourceOffset::NONE,
            strict: false,
            creates_environment: true,
            stack_limit,
            this_value_needs_resolution: true,
            enclosing_function_kind: FunctionKind::Normal,
            builtin_abstract_operations_enabled: false,
            eager_compile_direct_iifes: false,
            contains_direct_call_to_eval_in_non_strict_mode: false,
            keeps_own_environments: false,
            coerces_this: false,
            enclosing_environment_scope: None,
            instance_elements: None,
            variable_environment_coordinate_scope_index: None,
            enclosing_code,
            class_blueprints: Vec::new(),
            cache_counts: ExecutableCacheCounts::default(),
            template_strings: Vec::new(),
            object_property_iterator_cache_count: 0,
        }
    }

    // --- Function kind queries ---

    pub(super) fn is_in_generator_function(&self) -> bool {
        matches!(
            self.enclosing_function_kind,
            FunctionKind::Generator | FunctionKind::AsyncGenerator
        )
    }

    pub(super) fn is_in_async_generator_function(&self) -> bool {
        self.enclosing_function_kind == FunctionKind::AsyncGenerator
    }

    // --- Constant pool ---

    /// Adds a string constant.
    #[inline(always)]
    pub(super) fn add_constant_string_view(&mut self, text: Utf16View<'_>) -> Operand {
        let context = &mut *self.context;
        context.constants.add_string_view(text, &mut context.names)
    }

    // --- Table interning ---

    #[inline(always)]
    pub(super) fn intern_identifier(&mut self, name: Name) -> IdentifierTableIndex {
        self.context.names.intern_identifier(self.tree, name)
    }

    pub(super) fn intern_identifier_text(&mut self, text: Utf16View<'_>) -> IdentifierTableIndex {
        self.context.names.intern_identifier_text(self.tree, text)
    }

    #[inline(always)]
    pub(super) fn intern_property_key(&mut self, name: Name) -> PropertyKeyTableIndex {
        self.context.names.intern_property_key(self.tree, name)
    }

    pub(super) fn intern_property_key_text(&mut self, text: Utf16View<'_>) -> PropertyKeyTableIndex {
        self.context.names.intern_property_key_text(self.tree, text)
    }

    pub(super) fn intern_string_text(&mut self, text: Utf16View<'_>) -> StringTableIndex {
        self.context.names.intern_string_text(self.tree, text)
    }

    #[inline(always)]
    pub(super) fn name_class(&mut self, name: Name) -> NameClass {
        self.context.names.class_of(self.tree, name)
    }

    /// Whether generating code for something any deeper in the tree makes no sense: the code may overflow the stack, or
    /// is a lost cause already.
    #[inline(always)]
    pub(super) fn should_stop_generating(&mut self) -> bool {
        let marker = 0u8;
        (&raw const marker as usize) < self.stack_limit
    }

    pub(super) fn property_key_of_operand(&mut self, operand: Operand) -> PropertyKey {
        let context = &mut *self.context;
        let Some(ConstantValue::String(string)) = context.constants.get(operand) else {
            return PropertyKey::Computed(operand);
        };
        // NB: An array-index string is a number as a property key, so it can't be accessed by name.
        let text = Utf16View::of_string(string);
        if text.as_array_index().is_some() {
            return PropertyKey::Computed(operand);
        }
        PropertyKey::Named(context.names.intern_property_key_text(self.tree, text))
    }

    // --- Instruction emission ---

    /// Emit a Mov instruction (optimized away if src == dst).
    #[inline(always)]
    pub(super) fn emit_mov(&mut self, dst: Operand, src: Operand) {
        if dst != src {
            self.put(op::Mov { dst, src });
        }
    }

    // --- Cache index allocation ---

    #[inline(always)]
    pub(super) fn next_object_property_iterator_cache(&mut self) -> u32 {
        if self.is_stream_dead() {
            return 0;
        }
        let index = self.object_property_iterator_cache_count;
        self.object_property_iterator_cache_count += 1;
        index
    }

    next_shared_slot_method!(next_property_lookup_cache, property_lookup, u32);
    next_shared_slot_method!(next_global_variable_cache, global_variable, u32);
    next_shared_slot_method!(next_environment_coordinate_cache, environment_coordinate, u32);
    next_shared_slot_method!(next_object_shape_cache, object_shape, u32);
    next_shared_slot_method!(next_arith_feedback, arith_feedback, u16);
    next_shared_slot_method!(next_value_feedback, value_feedback, u16);
    next_shared_slot_method!(next_call_feedback, call_feedback, u16);
    next_shared_slot_method!(next_keyed_feedback, keyed_feedback, u16);
}
