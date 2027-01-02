/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a name means in the code being generated. The first parse left a summary of the bindings of the function: which
//! ones functions nested in it capture, and which ones come up before their declaration. Going through the code in
//! source order, that is all it takes: a name that is not declared by the time it comes up is free.
//!
//! A binding gets its place when its declaration comes up. What has to happen for it at the start of the function goes
//! into a head segment that ends up in front of everything else.

use std::sync::Arc;

use ak::{SmallGeneration, SmallGenerationAdvance, SmallGenerationCounter};
use libjs_abi::ArgumentsKind;

use crate::ast::DeclarationKind;
use crate::ast::FunctionKind;
use crate::ast::Name;
use crate::ast::Resolution;
use crate::ast::SyntaxTree;
use crate::bytecode::executable_data::ConstantValue;
use crate::bytecode::executable_data::EnvironmentLayout;
use crate::bytecode::executable_data::ExecutableData;
use crate::bytecode::executable_data::FunctionSfdMetadata;
use crate::bytecode::executable_data::InstanceElements;
use crate::bytecode::executable_data::LocalVariableMetadata;
use crate::bytecode::executable_data::PendingClassBlueprint;
use crate::bytecode::executable_data::PendingSharedFunctionData;
use crate::bytecode::executable_data::PrecompiledFunction;
use crate::bytecode::executable_data::RareExecutableData;
use crate::bytecode::executable_data::TemplateStrings;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::bytecode::source_map::SourceOffset;
use crate::compile::SharedFunctionDescription;
use crate::parser::EnclosingCode;
use crate::parser::FunctionRow;
use crate::slice_block::SliceBlock;
use crate::u32_from_usize;
use libjs_parser::columns::NONE;
use libjs_parser::columns::function_flag;
use libjs_parser::token::N_ARGUMENTS;
use libjs_parser::token::N_DOT_NEW_TARGET;
use libjs_parser::token::N_DOT_SUPER;
use libjs_parser::token::N_DOT_THIS;
use libjs_parser::token::N_DOT_UNBOUND;

use super::EnclosingEnvironmentScope;
use super::bindings::*;
use super::context::Generator;
use super::environment::LexicalBindingKind;
use super::stream::Control;
use super::stream::HeldRegisters;
use super::stream::ScopeEnvironment;
use super::stream::lazy_environment::LazyEnvironment;

#[derive(Clone, Copy)]
pub(super) enum Identifier {
    Local {
        name: Name,
        slot: Operand,
        is_const: bool,
        initialized: bool,
    },
    Global(Name),
    Environment {
        name: Name,
        initialized: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Location {
    Slot(Operand),
    Environment,
    Outer {
        is_global: bool,
    },
    /// The arguments object of a function that reads only `arguments.length` and `arguments[key]` of it, which its frame
    /// answers without the object.
    Frame,
}

impl Location {
    fn is_outer(self) -> bool {
        matches!(self, Self::Outer { .. })
    }
}

/// A binding of the function being generated, or what a free name means.
#[derive(Clone, Copy)]
struct Binding {
    name: Name,
    location: Location,
    kind: Option<DeclarationKind>,
    /// The block that declares it.
    block: BlockId,
    /// The binding of the same name that this one hides.
    shadowed: Option<BindingId>,
    /// Whether this is what a `catch` clause calls its value.
    is_catch_parameter: bool,
    /// Whether this is of the parameters, which have a scope apart from the body, and has no `var` of the same name yet.
    in_parameters: bool,
    /// Whether this has the name of a parameter of a function with a scope for its parameters.
    is_parameter: bool,
    /// Simple parameters and captures already initialized when this function was created.
    has_value_from_start: bool,
}

impl Binding {
    /// A binding that no block declares, with none of the flags set.
    fn new(name: Name, location: Location, kind: Option<DeclarationKind>) -> Self {
        Self {
            name,
            location,
            kind,
            block: BlockId::default(),
            shadowed: None,
            is_catch_parameter: false,
            in_parameters: false,
            is_parameter: false,
            has_value_from_start: false,
        }
    }
}

/// What is known of a name in the function being generated.
#[derive(Clone, Copy, Default)]
struct NameEntry {
    generation: SmallGeneration,
    binding: Option<BindingId>,
}

/// A binding in the table of the function being generated.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BindingId(u32);

/// A block of the function being generated, where zero is the function itself.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct BlockId(u32);

/// Only emit the initial write of `undefined` if a read needs it. A hoisted function
/// or an unconditional store before the first read supplies the initial value instead.
#[derive(Clone, Copy)]
enum VarInitialization {
    None,
    Pending(SourceOffset),
    Required(SourceOffset),
}

impl VarInitialization {
    fn note_read(&mut self) {
        if let Self::Pending(offset) = *self {
            *self = Self::Required(offset);
        }
    }

    fn note_store(&mut self) {
        if matches!(self, Self::Pending(_)) {
            *self = Self::None;
        }
    }
}

#[derive(Clone, Copy)]
struct LocalSlot {
    name: Name,
    is_mutable: bool,
    is_lexical: bool,
    starts_undefined: bool,
    var_initialization: VarInitialization,
    /// Where in the source the block that declares it starts and ends, if a block does.
    block_range: Option<(u32, u32)>,
}

/// A function nested in the one being generated.
struct NestedFunction {
    row: u32,
    /// The name that the function gets from around it.
    name: Option<ak::Utf16FlyString>,
    /// If the function is the initializer of a field, what the field is called and whether that is a private name.
    class_field_initializer_name: Option<Box<(ak::Utf16String, bool)>>,
    /// If the function is the constructor of a class, what it adds to `this`.
    instance_elements: Option<Box<InstanceElements>>,
    /// What the function sees of environments if it is in the environment of a scope, which only it sees.
    environment: Option<Arc<EnclosingEnvironmentScope>>,
    /// Whether the function gets compiled along with the code around it.
    is_eager: bool,
    /// FunctionDeclarationInstantiation creates this function before the body runs.
    is_hoisted: bool,
}

/// The bindings of a scope inside a function that exist from the start of the scope, as a range of the summary.
#[derive(Clone, Copy)]
pub(super) struct ScopeBindings {
    position: u32,
    /// Where in the pool of summaries the bindings start.
    start: u32,
    count: u32,
    captured_count: u32,
}

/// What the summary says of a binding that exists from the start of its scope.
#[derive(Clone, Copy)]
struct ScopeBinding {
    name: Name,
    kind: BindingKind,
    is_captured: bool,
}

/// How the summary tells kinds of bindings apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingKind {
    Plain,
    Let,
    Const,
}

impl ScopeBinding {
    #[inline(always)]
    fn from_entry(entry: u32) -> Self {
        Self {
            name: Name(entry >> 3),
            kind: match (entry >> 1) & 3 {
                1 => BindingKind::Let,
                2 => BindingKind::Const,
                _ => BindingKind::Plain,
            },
            is_captured: entry & 1 != 0,
        }
    }
}

/// A simple parameter, including repeated occurrences of the same binding.
struct SimpleParameter {
    name: Name,
    is_captured: bool,
    is_first: bool,
}

/// What `declare_parameters()` has to know of a parameter that is more than a name.
#[derive(Clone, Copy)]
pub(super) struct ParameterShape {
    /// How many names it binds.
    pub(super) name_count: u32,
    /// Whether it binds one name in the place of its argument, which a default or being a rest parameter leaves it at.
    pub(super) is_name: bool,
    /// Whether anything gets evaluated in it.
    pub(super) has_expression: bool,
}

/// What the top level of a program does with names, which is what declaration instantiation sees to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProgramKind {
    /// A name that nothing binds is global.
    Script,
    /// A name that nothing binds is up to the environments around the code.
    WithoutGlobals,
    /// A name is in the environment of the module, or else global.
    Module,
}

/// The names of the function being generated, which keep their memory for the next function on the thread.
#[derive(Default)]
pub struct CodeScope {
    row: u32,
    /// The flags of the function, or what stands for them at the top level.
    flags: u32,
    /// What the code is, if it is the top level of a program.
    program: Option<ProgramKind>,
    /// Whether the next nested function is one to compile right away.
    next_function_is_eager: bool,
    generation: SmallGenerationCounter,
    entries: Vec<NameEntry>,
    bindings: Vec<Binding>,
    /// For each BindingId, the first nested function registered after initialization, or u32::MAX
    /// while uninitialized. This lets us resolve captures at the end of the function without taking
    /// a snapshot of all the bindings at each closure.
    pub(super) initialized_bindings: Vec<u32>,
    /// Where the bindings of the open blocks start, as indices of `bindings`, and the block around each.
    block_starts: Vec<(u32, BlockId)>,
    next_block: BlockId,
    current_block: BlockId,
    locals: Vec<LocalSlot>,
    pub(super) parameters: Vec<(Name, bool)>,
    /// What is left of the bitmap of the summary, as a range of its bytes in the index, and the next bit.
    bitmap_start: usize,
    bitmap_end: usize,
    next_bit: usize,
    /// Simple parameters in source order, including duplicates for mapped arguments.
    simple_parameters: Vec<SimpleParameter>,
    /// Whether the body has a scope of its own, apart from the parameters.
    has_parameter_scope: bool,
    /// hasParamExprs of FunctionDeclarationInstantiation: whether a parameter has a default or a computed key.
    has_parameter_expressions: bool,
    /// During parameter initialization, argument slots from this index onward are still in their dead zone.
    pub(super) current_parameter: Option<u32>,
    is_in_parameters: bool,
    parameter_function_count: u32,
    has_mapped_parameters: bool,
    /// What the summary has on bindings that come up early, as a range of it, which waits for the end of the parameters.
    deferred_early_bindings: Option<(usize, usize)>,
    /// Whether nested functions capture a `var` of the name `arguments`, which is the binding of the arguments object.
    var_of_arguments_is_captured: bool,
    /// Whether a lexical declaration of the name `arguments` takes the place of the arguments object.
    has_lexical_arguments: bool,
    /// Whether the frame may answer for the arguments object, which nothing else needs, unless the parameters say
    /// otherwise.
    may_read_arguments_from_frame: bool,
    /// What the arguments object would be, if the frame answers for it.
    arguments_from_frame: Option<ArgumentsKind>,
    /// Whether a call of the function creates an environment of its own, which the environment coordinates count.
    has_function_environment: bool,
    /// Where the environment of the function may exist, if the code creates it itself.
    pub(super) lazy_environment: Option<LazyEnvironment>,
    /// Whether the parameters have an environment of their own, for what an `eval` in them declares.
    has_parameter_expressions_with_eval: bool,
    /// The scopes with bindings that exist from their start, by position.
    scope_bindings: Vec<ScopeBindings>,
    /// How many environments of scopes are open.
    scope_environment_depth: u32,
    /// How many `with` statements are around the code.
    with_depth: u32,
    /// What functions nested in scopes see of the bindings of those scopes, which are gone by the end of the function.
    scope_resolutions: Vec<(u64, Resolution)>,
    nested_functions: Vec<NestedFunction>,
    /// The memory of what `sweep_parameter_names()` puts together.
    pub(super) spare_parameter_names: Vec<Name>,
    pub(super) spare_parameter_shapes: Vec<ParameterShape>,
    /// What a name means that no scope around the function binds, once something asked.
    unbound: Option<Resolution>,
}

impl CodeScope {
    pub(super) fn clear(&mut self) {
        self.bindings.clear();
        self.initialized_bindings.clear();
        self.block_starts.clear();
        self.locals.clear();
        self.parameters.clear();
        self.nested_functions.clear();
        self.scope_bindings.clear();
        self.scope_resolutions.clear();
        self.scope_environment_depth = 0;
        self.with_depth = 0;
        self.unbound = None;
        if self.generation.advance() == SmallGenerationAdvance::StartedOver {
            self.entries.fill(NameEntry::default());
        }
    }

    #[inline(always)]
    fn entry(&mut self, name: Name) -> &mut NameEntry {
        let index = name.0 as usize;
        if index >= self.entries.len() {
            self.entries
                .resize((index + 1).next_power_of_two(), NameEntry::default());
        }
        &mut self.entries[index]
    }

    #[inline(always)]
    fn binding_of(&mut self, name: Name) -> Option<BindingId> {
        let generation = self.generation.current();
        let entry = self.entry(name);
        if entry.generation == generation {
            entry.binding
        } else {
            None
        }
    }

    #[inline(always)]
    fn binding(&self, id: BindingId) -> Binding {
        self.bindings[id.0 as usize]
    }

    #[inline(always)]
    fn add_binding(&mut self, binding: Binding) -> BindingId {
        let id = BindingId(u32_from_usize(self.bindings.len()));
        self.bindings.push(binding);
        let generation = self.generation.current();
        *self.entry(binding.name) = NameEntry {
            generation,
            binding: Some(id),
        };
        id
    }

    /// Record the initialization only after the store, so the initializer itself still sees the dead zone.
    pub(super) fn mark_initialized(&mut self, name: Name) {
        // NB: Declaration instantiation handles globals and module bindings separately.
        if self.is_program() && !self.is_in_block() {
            return;
        }
        let id = self.binding_of(name).expect("a declaration has a binding");
        let index = id.0 as usize;
        if index >= self.initialized_bindings.len() {
            self.initialized_bindings.resize(index + 1, u32::MAX);
        }
        self.initialized_bindings[index] = u32_from_usize(self.nested_functions.len());
    }

    #[inline(always)]
    fn is_initialized_at(&self, id: BindingId, nested: usize) -> bool {
        self.initialized_bindings
            .get(id.0 as usize)
            .is_some_and(|&first| first as usize <= nested)
    }

    fn capture_resolution(&self, id: BindingId, nested: usize, is_hoisted: bool) -> Resolution {
        let binding = self.binding(id);
        let mut resolution = Resolution::default();
        if let Some(kind) = binding.kind {
            resolution.set_declaration_kind(kind);
        }
        // NB: Hoisted functions are created after parameter initialization, before the body runs.
        let initialized = if is_hoisted {
            binding.is_parameter
        } else {
            self.is_initialized_at(id, nested)
        };
        if binding.has_value_from_start || initialized {
            resolution.set_is_initialized();
        }
        resolution
    }

    pub(super) fn nested_function_count(&self) -> usize {
        self.nested_functions.len()
    }

    pub(super) fn is_local(&mut self, name: Name) -> bool {
        self.binding_of(name)
            .is_some_and(|id| matches!(self.binding(id).location, Location::Slot(_)))
    }

    #[inline(always)]
    pub(super) fn is_local_lexical(&self, index: u32) -> bool {
        self.locals.get(index as usize).is_some_and(|local| local.is_lexical)
    }

    /// Whether a write later in this expression could change the value of an operand we have already read.
    pub(super) fn may_be_overwritten(&self, operand: Operand) -> bool {
        if operand.is_local() {
            return self.locals[operand.index() as usize].is_mutable;
        }
        if !operand.is_argument() {
            return false;
        }
        if self.has_simple_parameters() {
            return self.flags & function_flag::MAY_WRITE_PARAMETERS != 0;
        }
        // NB: A pattern binds its names in separate slots, so nothing can assign to the argument itself.
        let (name, _) = self.parameters[operand.index() as usize];
        name != Name(N_DOT_UNBOUND)
    }

    pub(super) fn note_local_read(&mut self, slot: Operand) {
        if slot.is_local() {
            self.locals[slot.index() as usize].var_initialization.note_read();
        }
    }

    pub(super) fn note_unconditional_store(&mut self, slot: Operand) {
        if slot.is_local() {
            self.locals[slot.index() as usize].var_initialization.note_store();
        }
    }

    fn add_local(&mut self, name: Name, kind: BindingKind) -> Operand {
        let index = self.local_count();
        self.locals.push(LocalSlot {
            name,
            is_mutable: kind != BindingKind::Const,
            is_lexical: kind != BindingKind::Plain,
            starts_undefined: false,
            var_initialization: VarInitialization::None,
            block_range: None,
        });
        Operand::local(index)
    }

    fn add_scope_binding(&mut self, binding: ScopeBinding, shadowed: Option<BindingId>) -> BindingId {
        let location = if binding.is_captured {
            Location::Environment
        } else {
            Location::Slot(self.add_local(binding.name, binding.kind))
        };
        // NB: Block functions are lexical declarations with plain local slots.
        let kind = match binding.kind {
            BindingKind::Const => DeclarationKind::Const,
            BindingKind::Let | BindingKind::Plain => DeclarationKind::Let,
        };
        self.add_binding(Binding {
            block: self.current_block,
            shadowed,
            ..Binding::new(binding.name, location, Some(kind))
        })
    }

    pub(super) fn local_count(&self) -> u32 {
        u32_from_usize(self.locals.len())
    }

    #[inline(always)]
    pub(super) fn has_simple_parameters(&self) -> bool {
        self.flags & function_flag::SIMPLE_PARAMETERS != 0
    }

    /// Whether the function, of simple parameters, has none.
    pub(super) fn has_no_simple_parameters(&self) -> bool {
        self.simple_parameters.is_empty()
    }

    /// Whether the code may create the environment of the function itself, when something needs it. An `eval` can ask for
    /// any binding at any time, a mapped arguments object shares the parameters from the start, and a derived
    /// constructor binds `this` in the environment.
    pub(super) fn may_create_function_environment_lazily(&self) -> bool {
        use function_flag::*;
        self.program.is_none()
            && self.has_function_environment
            && !self.has_mapped_parameters
            && self.flags
                & (CONTAINS_EVAL
                    | DIRECT_EVAL
                    | DERIVED_CONSTRUCTOR
                    | DEFAULT_CONSTRUCTOR
                    | FIELD_INITIALIZER
                    | STATIC_BLOCK)
                == 0
    }

    /// Whether the environment of the function has the this value, for the functions nested in it.
    pub(super) fn function_environment_binds_this(&self) -> bool {
        self.flags & function_flag::ARROW == 0 && this_comes_from_environment(self.flags)
    }

    /// The names of the bindings that the environments of the function itself have, and not those of scopes in it.
    pub(super) fn captured_bindings_of_function(&self) -> Vec<Name> {
        self.bindings
            .iter()
            .filter(|binding| binding.location == Location::Environment && binding.block == BlockId::default())
            .map(|binding| binding.name)
            .collect()
    }

    /// A local for the captured binding `name`, as long as there is no environment for it.
    pub(super) fn add_local_of_captured_binding(&mut self, name: Name) -> Operand {
        let is_constant = self.bindings.iter().any(|binding| {
            binding.name == name && binding.kind == Some(DeclarationKind::Const) && binding.block == BlockId::default()
        });
        self.add_local(
            name,
            if is_constant {
                BindingKind::Const
            } else {
                BindingKind::Plain
            },
        )
    }

    #[inline(always)]
    pub(super) fn is_program(&self) -> bool {
        self.program.is_some()
    }

    #[inline(always)]
    pub(super) fn is_program_without_globals(&self) -> bool {
        self.program == Some(ProgramKind::WithoutGlobals)
    }

    #[inline(always)]
    pub(super) fn is_in_with(&self) -> bool {
        self.with_depth != 0
    }

    #[inline(always)]
    pub(super) fn is_in_block(&self) -> bool {
        self.current_block != BlockId::default()
    }

    pub(super) fn has_scope_environment(&self) -> bool {
        self.scope_environment_depth != 0
    }

    pub(super) fn block_begin(&mut self) {
        self.block_starts
            .push((u32_from_usize(self.bindings.len()), self.current_block));
        self.next_block = BlockId(self.next_block.0 + 1);
        self.current_block = self.next_block;
    }

    /// The block that ends here goes from `start` to `end` in the source, which is what a debugger goes by for its locals.
    pub(super) fn note_block_range(&mut self, start: u32, end: u32) {
        let first_binding = self.block_starts.last().expect("a block is open").0 as usize;
        for binding in &self.bindings[first_binding..] {
            if binding.block == self.current_block
                && let Location::Slot(slot) = binding.location
                && slot.is_local()
            {
                self.locals[slot.index() as usize].block_range = Some((start, end));
            }
        }
    }

    pub(super) fn block_end(&mut self) {
        let (start, outer_block) = self.block_starts.pop().expect("a block is open");
        // NB: Everything that a block declares goes away with it, and what is left in here are free names and `var`s.
        for index in (start as usize..self.bindings.len()).rev() {
            let binding = self.bindings[index];
            if binding.block == self.current_block {
                let generation = self.generation.current();
                *self.entry(binding.name) = NameEntry {
                    generation,
                    binding: binding.shadowed,
                };
            }
        }
        self.current_block = outer_block;
    }
}

/// Whether the function at a row with `flags` gets `this` from its environment, which the static blocks of a class
/// always do.
fn this_comes_from_environment(flags: u32) -> bool {
    use function_flag::*;
    flags & (SCOPE_THIS_FROM_ENVIRONMENT | INSIGHT_THIS_FROM_ENVIRONMENT | STATIC_BLOCK) != 0
}

/// Reads a variable length integer of a summary.
#[inline(always)]
fn read_varint(bytes: &[u8], at: &mut usize) -> u32 {
    let mut value = 0u32;
    let mut shift = 0;
    loop {
        let byte = bytes[*at];
        *at += 1;
        value |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

impl Generator<'_> {
    /// Gets ready for the function at `row`, which the summary says the bindings of.
    pub(super) fn begin_function_scope(&mut self, row: FunctionRow) {
        let tree = self.tree;
        let index = &tree.script.index;
        let flags = index.flags[row.0 as usize];
        let (summary_start, summary_end) = index.summary_range(row.0);
        let summary = &index.summaries[summary_start..summary_end];
        self.strict = flags & function_flag::STRICT != 0;
        let this_from_environment = this_comes_from_environment(flags);
        // NB: The this value of a derived constructor is not initialized until it calls super(), which its frame keeps
        //     track of if it has no environment for it.
        self.this_value_needs_resolution = this_from_environment || flags & function_flag::DERIVED_CONSTRUCTOR != 0;
        self.coerces_this = flags & (function_flag::STRICT | function_flag::ARROW) == 0
            && flags & function_flag::INSIGHT_USES_THIS != 0
            && !self.this_value_needs_resolution;
        self.enclosing_function_kind = FunctionKind::from_async_generator(
            flags & function_flag::ASYNC != 0,
            flags & function_flag::GENERATOR != 0,
        );
        self.creates_environment = false;
        self.contains_direct_call_to_eval_in_non_strict_mode =
            flags & function_flag::DIRECT_EVAL != 0 && flags & function_flag::STRICT == 0;
        let is_arrow = flags & function_flag::ARROW != 0;

        self.reset_scope(row.0, flags, None);
        let scope = &mut self.context.scope;

        let mut at = 0;
        let early_count = if summary.is_empty() {
            0
        } else {
            read_varint(summary, &mut at)
        };
        let early_start = at;
        let mut has_captures = false;
        let mut has_var_of_arguments = false;
        let mut declares_arguments = false;
        for _ in 0..early_count {
            let early = ScopeBinding::from_entry(read_varint(summary, &mut at));
            has_captures |= early.is_captured;
            declares_arguments |= early.name.0 == N_ARGUMENTS;
            if early.name.0 == N_ARGUMENTS && flags & function_flag::SIMPLE_PARAMETERS != 0 {
                if early.kind == BindingKind::Plain {
                    has_var_of_arguments = true;
                    scope.var_of_arguments_is_captured = early.is_captured;
                } else {
                    scope.has_lexical_arguments = true;
                }
            }
        }
        let early_end = at;
        if !summary.is_empty() {
            read_scope_bindings(&mut scope.scope_bindings, summary, summary_start, &mut at);
        }
        has_captures |= at < summary.len();
        scope.bitmap_start = summary_start + at;
        scope.bitmap_end = summary_end;

        use function_flag::*;
        let is_simple = flags & SIMPLE_PARAMETERS != 0;
        let is_mapped = is_simple && flags & STRICT == 0;
        // NB: The frame keeps the values that were passed, which the parameters of an unmapped arguments object must not
        //     overwrite. Generators and async functions keep the object, as their frames get suspended.
        let may_read_arguments_from_frame = !is_arrow
            && !declares_arguments
            && flags & ARGUMENTS_FROM_FRAME != 0
            && flags & (USES_ARGUMENTS | MIGHT_NEED_ARGUMENTS) != 0
            && flags
                & (CAPTURES_ARGUMENTS
                    | CONTAINS_EVAL
                    | GENERATOR
                    | ASYNC
                    | FIELD_INITIALIZER
                    | STATIC_BLOCK
                    | DEFAULT_CONSTRUCTOR)
                == 0
            && (is_mapped || flags & READS_ARGUMENTS_INDEX == 0 || (is_simple && flags & MAY_WRITE_PARAMETERS == 0));
        self.context.scope.may_read_arguments_from_frame = may_read_arguments_from_frame;

        self.begin_head();
        self.put(op::Enter {});
        let needs_function_environment = has_captures
            || flags & function_flag::CONTAINS_EVAL != 0
            || (!is_arrow && this_from_environment)
            || (!is_arrow
                && flags & function_flag::CAPTURES_ARGUMENTS != 0
                && flags & (function_flag::MIGHT_NEED_ARGUMENTS | function_flag::USES_ARGUMENTS) != 0)
            || (!is_arrow
                && !may_read_arguments_from_frame
                && flags & function_flag::ARGUMENTS_ACCESS != 0
                && flags & function_flag::SIMPLE_PARAMETERS != 0
                && index.parameter_count[row.0 as usize] != 0);
        self.context.scope.has_function_environment = needs_function_environment;
        self.capture_saved_lexical_environment_with_coordinates(needs_function_environment);
        self.end_head();
        self.begin_stream_temporaries();

        if flags & (FIELD_INITIALIZER | STATIC_BLOCK | DEFAULT_CONSTRUCTOR) == 0
            && (flags & SIMPLE_PARAMETERS == 0
                || self.contains_direct_call_to_eval_in_non_strict_mode
                || (has_var_of_arguments && !is_arrow))
        {
            // NB: The parameters do not see what is in the body, and what an `eval` declares has to clash with `let`.
            //     A `var` of the name `arguments` has to find the arguments object.
            let scope = &mut self.context.scope;
            scope.is_in_parameters = true;
            scope.deferred_early_bindings = Some((summary_start + early_start, summary_start + early_end));
        } else {
            self.declare_early_bindings(summary_start + early_start, summary_start + early_end);
        }
    }

    fn reset_scope(&mut self, row: u32, flags: u32, program: Option<ProgramKind>) {
        let scope = &mut self.context.scope;
        scope.row = row;
        scope.flags = flags;
        scope.program = program;
        scope.next_function_is_eager = false;
        scope.next_block = BlockId::default();
        scope.current_block = BlockId::default();
        scope.has_parameter_scope = false;
        scope.has_parameter_expressions = false;
        scope.current_parameter = None;
        scope.is_in_parameters = false;
        scope.parameter_function_count = 0;
        scope.var_of_arguments_is_captured = false;
        scope.has_lexical_arguments = false;
        scope.may_read_arguments_from_frame = false;
        scope.arguments_from_frame = None;
        scope.has_function_environment = false;
        scope.lazy_environment = None;
        scope.has_mapped_parameters = false;
        scope.deferred_early_bindings = None;
        scope.has_parameter_expressions_with_eval = false;
        scope.next_bit = 0;
    }

    /// Gets ready for the top level of a program, whose own declarations are up to declaration instantiation.
    pub(super) fn begin_program_scope(&mut self, kind: ProgramKind, is_async_module: bool) {
        let script = self.tree.script.clone();
        let index = &script.index;
        let summary = &index.summaries[..index.program_summary_end as usize];
        self.creates_environment = false;
        let flags = if index.program_has_direct_eval {
            function_flag::DIRECT_EVAL
        } else {
            0
        };
        self.reset_scope(u32::MAX, flags, Some(kind));
        if !summary.is_empty() {
            let mut at = 0;
            read_varint(summary, &mut at);
            read_scope_bindings(&mut self.context.scope.scope_bindings, summary, 0, &mut at);
        }
        let scope = &mut self.context.scope;
        scope.bitmap_start = 0;
        scope.bitmap_end = 0;

        self.begin_head();
        self.put(op::Enter {});
        self.capture_saved_lexical_environment_with_coordinates(is_async_module);
        self.end_head();
        self.begin_stream_temporaries();
        if !is_async_module {
            self.begin_completion();
        }
    }

    /// The function about to come up gets compiled along with the code around it.
    pub(super) fn note_next_function_is_eager(&mut self) {
        self.context.scope.next_function_is_eager = true;
    }

    /// What the summary says comes up before its declaration, which then finds it here.
    fn declare_early_bindings(&mut self, mut at: usize, end: usize) {
        let tree = self.tree;
        let summaries = &tree.script.index.summaries;
        while at < end {
            let early = ScopeBinding::from_entry(read_varint(summaries, &mut at));
            if early.kind != BindingKind::Plain {
                self.add_lexical_binding(early, None);
                continue;
            }
            let scope = &mut self.context.scope;
            let existing = scope
                .binding_of(early.name)
                .filter(|&binding| !scope.binding(binding).location.is_outer());
            match existing {
                Some(parameter) if scope.binding(parameter).in_parameters => {
                    self.add_var_of_parameter(parameter, early.is_captured);
                }
                Some(_) => {}
                None => {
                    self.add_var_binding(early.name, early.is_captured, None);
                }
            }
        }
    }

    /// Open the scope and declare its names. Only captured bindings need an environment.
    pub(super) fn begin_scope_bindings(&mut self, position: u32) -> Option<ScopeBindings> {
        let scope = &mut self.context.scope;
        scope.block_begin();
        let scopes = &scope.scope_bindings;
        let index = scopes
            .binary_search_by_key(&position, |bindings| bindings.position)
            .ok()?;
        let bindings = scopes[index];
        self.declare_scope_bindings(bindings);
        (bindings.captured_count != 0).then_some(bindings)
    }

    pub(super) fn begin_scope(&mut self, position: u32, is_catch: bool) -> Option<ScopeEnvironment> {
        self.begin_scope_bindings(position)
            .map(|bindings| self.enter_scope_environment(bindings, is_catch))
    }

    pub(super) fn end_scope(&mut self, environment: Option<ScopeEnvironment>) {
        if let Some(environment) = environment {
            self.leave_scope_environment(environment);
        }
        self.context.scope.block_end();
    }

    /// Calls `callback` with what the summary says of each binding of a scope.
    fn for_each_scope_binding(&mut self, bindings: ScopeBindings, mut callback: impl FnMut(&mut Self, ScopeBinding)) {
        let tree = self.tree;
        let summaries = &tree.script.index.summaries;
        let mut at = bindings.start as usize;
        for _ in 0..bindings.count {
            callback(self, ScopeBinding::from_entry(read_varint(summaries, &mut at)));
        }
    }

    /// The bindings of a scope that exist from its start get their place. Those in locals are in their dead zone, whatever
    /// a run through the scope before left in them.
    fn declare_scope_bindings(&mut self, bindings: ScopeBindings) {
        self.for_each_scope_binding(bindings, |generator, binding| {
            let scope = &mut generator.context.scope;
            let shadowed = scope.binding_of(binding.name);
            let id = scope.add_scope_binding(binding, shadowed);
            if let Location::Slot(slot) = scope.binding(id).location {
                let empty = generator.context.constants.add_empty();
                generator.emit_mov(slot, empty);
            }
        });
    }

    /// The code changes the running environment somewhere, so that it has to know the one that it started with.
    fn note_creates_environment(&mut self) {
        if !self.creates_environment {
            self.creates_environment = true;
            self.in_function_head(|generator| {
                generator.put(op::GetLexicalEnvironment {
                    dst: Operand::register(Register::SAVED_LEXICAL_ENVIRONMENT),
                });
            });
        }
    }

    /// Creates an empty environment and makes it the running one.
    fn open_scope_environment(&mut self, is_catch: bool) -> ScopeEnvironment {
        self.note_creates_environment();
        let parent = self.current_lexical_environment();
        let held = self.hold_registers();
        let register = self.held_register();
        self.create_lexical_environment(register, is_catch);
        self.context.scope.scope_environment_depth += 1;
        ScopeEnvironment { register, parent, held }
    }

    /// Creates the environment of a scope.
    pub(super) fn enter_scope_environment(&mut self, bindings: ScopeBindings, is_catch: bool) -> ScopeEnvironment {
        let environment = self.open_scope_environment(is_catch);
        self.for_each_scope_binding(bindings, |generator, binding| {
            if binding.is_captured {
                generator.create_lexical_variable(binding);
            }
        });
        environment
    }

    pub(super) fn leave_scope_environment(&mut self, environment: ScopeEnvironment) {
        self.pop_lexical_environment();
        self.context.scope.scope_environment_depth -= 1;
        if !self.is_stream_dead() {
            let parent = environment.parent;
            self.restore_lexical_environment(parent);
        }
        self.release_held_registers(environment.held);
    }

    /// The body of a `with` starts, whose environment is `object`.
    pub(super) fn enter_object_environment(&mut self, object: Operand, held: HeldRegisters) -> ScopeEnvironment {
        self.note_creates_environment();
        let parent = self.current_lexical_environment();
        let register = self.held_register();
        self.put(op::EnterObjectEnvironment { dst: register, object });
        self.push_object_environment(register);
        let scope = &mut self.context.scope;
        scope.scope_environment_depth += 1;
        scope.with_depth += 1;
        ScopeEnvironment { register, parent, held }
    }

    pub(super) fn leave_object_environment(&mut self, environment: ScopeEnvironment) {
        self.context.scope.with_depth -= 1;
        self.leave_scope_environment(environment);
    }

    /// Gives a loop a new copy of the environment of its head for the next iteration.
    pub(super) fn copy_scope_environment(&mut self, bindings: ScopeBindings, environment: ScopeEnvironment) {
        let mut names = Vec::with_capacity(bindings.captured_count as usize);
        self.for_each_scope_binding(bindings, |generator, binding| {
            if binding.is_captured {
                let identifier = generator.intern_identifier(binding.name);
                let value = generator.temporary();
                // CreatePerIterationEnvironment only runs after the loop head has finished initializing every binding.
                emit_get_binding(generator, value, identifier, true);
                names.push((identifier, value));
            }
        });
        self.recreate_lexical_environment(environment.register, environment.parent);
        for (identifier, value) in names {
            emit_initialize_lexical_binding(self, identifier, value);
        }
        self.end_of_statement();
    }

    /// A `var` of the body with the name of what `parameter` is, which starts out with the value of that. Without anything
    /// that sees them apart they stay one binding.
    fn add_var_of_parameter(&mut self, parameter: BindingId, is_captured: bool) -> BindingId {
        // 10.2.11 FunctionDeclarationInstantiation ( func, argList ), https://tc39.es/ecma262/#sec-functiondeclarationinstantiation
        let scope = &mut self.context.scope;
        let binding = scope.binding(parameter);

        // 29. If hasParamExprs is false, then
        //     a. NOTE: Only a single Environment Record is needed for the parameters and top-level vars.
        //     b. Let instantiatedVariableNames be a copy of the List paramBindings.
        let shares_environment = binding.location == Location::Environment && !scope.has_parameter_expressions;

        // NB: A var with the name of a parameter starts out with its value, so a parameter in a register that nothing
        //     captures is one binding with its var.
        let stays_local = !is_captured && binding.location != Location::Environment;
        if stays_local || shares_environment {
            let binding = &mut scope.bindings[parameter.0 as usize];
            binding.in_parameters = false;
            binding.kind = Some(DeclarationKind::Var);
            return parameter;
        }
        self.add_var_binding(binding.name, is_captured, Some(binding))
    }

    /// A `var` of the function, which starts out as `undefined` or with the value of `parameter`.
    fn add_var_binding(&mut self, name: Name, is_captured: bool, parameter: Option<Binding>) -> BindingId {
        let location = if is_captured {
            let identifier = self.intern_identifier(name);
            self.create_variable_binding(identifier);
            Location::Environment
        } else {
            Location::Slot(self.context.scope.add_local(name, BindingKind::Plain))
        };
        if let Some(parameter) = parameter {
            self.in_head(|generator| {
                let first_temporary = generator.next_temporary();
                let depth = generator.context.scope.scope_environment_depth;
                let value = match parameter.location {
                    Location::Slot(slot) => slot,
                    _ => {
                        let value = generator.temporary();
                        let identifier = generator.intern_identifier(name);
                        generator.emit_get_parameter(value, identifier, depth);
                        value
                    }
                };
                if let Location::Slot(slot) = location {
                    generator.emit_mov(slot, value);
                } else {
                    let identifier = generator.intern_identifier(name);
                    generator.emit_set_variable(identifier, value, depth);
                }
                generator.release_temporaries_from(first_temporary);
            });
        } else if let Location::Slot(slot) = location {
            // NB: A forward reference can reserve the slot before we see the function declaration.
            let local = &mut self.context.scope.locals[slot.index() as usize];
            local.starts_undefined = true;
            local.var_initialization = VarInitialization::Pending(self.current_source_offset);
        }
        let scope = &mut self.context.scope;
        if let Some(parameter) = parameter
            && let Some(binding) = scope.binding_of(name)
            && scope.binding(binding).location == parameter.location
        {
            scope.bindings[binding.0 as usize].in_parameters = false;
        }
        let shadowed = scope.binding_of(name);
        scope.add_binding(Binding {
            shadowed,
            is_parameter: parameter.is_some_and(|parameter| parameter.is_parameter),
            ..Binding::new(name, location, Some(DeclarationKind::Var))
        })
    }

    fn create_lexical_variable(&mut self, binding: ScopeBinding) {
        let identifier = self.intern_identifier(binding.name);
        let kind = match binding.kind {
            BindingKind::Const => LexicalBindingKind::StrictImmutable,
            BindingKind::Let | BindingKind::Plain => LexicalBindingKind::Mutable,
        };
        self.create_lexical_binding(identifier, kind);
    }

    /// Allocate a lexical binding, either from the early bindings summary or at its declaration.
    fn add_lexical_binding(&mut self, binding: ScopeBinding, shadowed: Option<BindingId>) -> BindingId {
        if binding.is_captured {
            self.create_lexical_variable(binding);
        }
        self.context.scope.add_scope_binding(binding, shadowed)
    }

    /// Whether the next binding that the code declares is one that nested functions capture.
    #[inline(always)]
    fn next_binding_is_captured(&mut self) -> bool {
        let scope = &mut self.context.scope;
        let bit = scope.next_bit;
        scope.next_bit += 1;
        let at = scope.bitmap_start + bit / 8;
        at < scope.bitmap_end && self.tree.script.index.summaries[at] & (1 << (bit % 8)) != 0
    }

    /// Works out what the parameters bind, and makes the `arguments` object if the code asks for one. `names` is what
    /// they bind, in the order of the source, and `shapes` says what each is unless they are all just names. Anything
    /// that takes code to get a value is up to whoever goes through the code of the parameters.
    pub(super) fn declare_parameters(&mut self, names: &[Name], shapes: &[ParameterShape]) {
        let flags = self.context.scope.flags;
        let is_simple = flags & function_flag::SIMPLE_PARAMETERS != 0;
        let mentions_arguments = flags & function_flag::ARROW == 0
            && flags & (function_flag::MIGHT_NEED_ARGUMENTS | function_flag::USES_ARGUMENTS) != 0;
        if is_simple && !mentions_arguments {
            for (index, &name) in names.iter().enumerate() {
                self.declare_parameter(name, u32_from_usize(index));
            }
            return;
        }
        let is_named_arguments = names.iter().any(|name| name.0 == N_ARGUMENTS);
        let mut needs_arguments_object =
            mentions_arguments && !is_named_arguments && !self.context.scope.has_lexical_arguments;
        let mut reads_arguments_from_frame = needs_arguments_object && self.context.scope.may_read_arguments_from_frame;
        if reads_arguments_from_frame && !is_simple {
            needs_arguments_object = false;
        }
        let is_mapped = needs_arguments_object && !self.strict && is_simple;
        if !is_simple {
            let has_expressions = shapes.iter().any(|shape| shape.has_expression);
            self.context.scope.has_parameter_scope = true;
            self.context.scope.has_parameter_expressions = has_expressions;
            self.context.scope.current_parameter = Some(0);
            if self.contains_direct_call_to_eval_in_non_strict_mode && has_expressions {
                // NB: What an `eval` in the parameters declares stays out of the environment of the parameters.
                self.note_creates_environment();
                self.context.scope.has_parameter_expressions_with_eval = true;
                self.in_head(|generator| {
                    generator.push_new_lexical_environment();
                });
            }
            let mut first_name = 0;
            for (index, shape) in shapes.iter().enumerate() {
                let end = first_name + shape.name_count as usize;
                self.declare_complex_parameter(&names[first_name..end], shape.is_name, u32_from_usize(index));
                first_name = end;
            }
            if needs_arguments_object {
                self.create_arguments_object(flags, false);
            }
            if reads_arguments_from_frame {
                self.read_arguments_from_frame(ArgumentsKind::Unmapped);
            }
            return;
        }

        let forces_environment = is_mapped && flags & function_flag::ARGUMENTS_ACCESS != 0;
        let parameter_names = names;
        let mut names = std::mem::take(&mut self.context.scope.simple_parameters);
        names.clear();
        let first_parameter_binding = self.context.scope.bindings.len();
        let first_parameter = self.context.scope.parameters.len();
        for (index, &name) in parameter_names.iter().enumerate() {
            let first = self.context.scope.binding_of(name);
            // NB: A name that comes up again is the one binding, of which the summary knows once.
            let is_captured = match first {
                Some(first) => self.context.scope.binding(first).location == Location::Environment,
                None => self.next_binding_is_captured() || (forces_environment && !reads_arguments_from_frame),
            };
            names.push(SimpleParameter {
                name,
                is_captured,
                is_first: first.is_none(),
            });
            let location = if is_captured {
                Location::Environment
            } else {
                Location::Slot(Operand::argument(u32_from_usize(index)))
            };
            let scope = &mut self.context.scope;
            scope.parameters.push((name, !is_captured));
            scope.add_binding(Binding {
                has_value_from_start: true,
                ..Binding::new(name, location, None)
            });
        }
        if reads_arguments_from_frame {
            // NB: The frame has the values of the parameters that a mapped arguments object aliases only while none of
            //     them is in the environment.
            if is_mapped && names.iter().any(|parameter| parameter.is_captured) {
                reads_arguments_from_frame = false;
                if forces_environment {
                    let scope = &mut self.context.scope;
                    for parameter in &mut names {
                        parameter.is_captured = true;
                    }
                    for binding in &mut scope.bindings[first_parameter_binding..] {
                        binding.location = Location::Environment;
                    }
                    for (_, is_local) in &mut scope.parameters[first_parameter..] {
                        *is_local = false;
                    }
                }
            } else {
                needs_arguments_object = false;
            }
        }
        let mut has_environment_parameters = false;
        for parameter in &names {
            if parameter.is_captured && parameter.is_first {
                has_environment_parameters = true;
                let identifier = self.intern_identifier(parameter.name);
                self.create_lexical_binding(identifier, LexicalBindingKind::Mutable);
            }
        }
        if needs_arguments_object {
            self.create_arguments_object(flags, is_mapped);
        }
        if reads_arguments_from_frame {
            self.read_arguments_from_frame(if self.strict {
                ArgumentsKind::Unmapped
            } else {
                ArgumentsKind::Mapped
            });
        }
        if has_environment_parameters {
            self.in_head(|generator| {
                // OPTIMIZATION: No code can observe the initial undefined of duplicate
                // parameters before the first argument is stored. Later occurrences
                // assign to the same binding, in source order.
                for (index, parameter) in names.iter().enumerate() {
                    if !parameter.is_captured {
                        continue;
                    }
                    let identifier = generator.intern_identifier(parameter.name);
                    let argument = Operand::argument(u32_from_usize(index));
                    if parameter.is_first {
                        emit_initialize_lexical_binding(generator, identifier, argument);
                    } else {
                        emit_set_lexical_binding(generator, identifier, argument, true);
                    }
                }
            });
        }
        let scope = &mut self.context.scope;
        scope.has_mapped_parameters = is_mapped && needs_arguments_object;
        scope.simple_parameters = names;
    }

    /// A parameter that is just a name, in a function that does not care about what that means for `arguments`.
    pub(super) fn declare_parameter(&mut self, name: Name, index: u32) {
        let first = self.context.scope.binding_of(name);
        let is_duplicate = first.is_some();
        // NB: A name that comes up again is the one binding, of which the summary knows once.
        let is_captured = match first {
            Some(first) => self.context.scope.binding(first).location == Location::Environment,
            None => self.next_binding_is_captured(),
        };
        let location = if is_captured {
            self.in_head(|generator| {
                let identifier = generator.intern_identifier(name);
                if is_duplicate {
                    emit_set_lexical_binding(generator, identifier, Operand::argument(index), true);
                    return;
                }
                generator.create_lexical_binding(identifier, LexicalBindingKind::Mutable);
                emit_initialize_lexical_binding(generator, identifier, Operand::argument(index));
            });
            Location::Environment
        } else {
            Location::Slot(Operand::argument(index))
        };
        let scope = &mut self.context.scope;
        scope.parameters.push((name, !is_captured));
        scope.add_binding(Binding {
            has_value_from_start: true,
            ..Binding::new(name, location, None)
        });
    }

    /// A parameter that is more than a name: everything it binds exists from the start, and has no value yet.
    fn declare_complex_parameter(&mut self, names: &[Name], is_name: bool, index: u32) {
        let argument = is_name.then_some(index);
        for &name in names {
            self.declare_complex_parameter_name(name, argument);
        }
        if argument.is_none() {
            let scope = &mut self.context.scope;
            scope.parameters.push((Name(N_DOT_UNBOUND), false));
        }
    }

    fn declare_complex_parameter_name(&mut self, name: Name, argument: Option<u32>) {
        let is_captured = self.next_binding_is_captured();
        let location = if is_captured {
            let identifier = self.intern_identifier(name);
            self.create_lexical_binding(identifier, LexicalBindingKind::Mutable);
            Location::Environment
        } else if let Some(index) = argument {
            Location::Slot(Operand::argument(index))
        } else {
            Location::Slot(self.context.scope.add_local(name, BindingKind::Let))
        };
        let scope = &mut self.context.scope;
        if argument.is_some() {
            scope.parameters.push((name, !is_captured));
        }
        scope.add_binding(Binding {
            in_parameters: true,
            is_parameter: true,
            ..Binding::new(name, location, None)
        });
    }

    /// The arguments object of a static block, which FunctionDeclarationInstantiation gives it like any other function.
    /// `arguments` is an early error in the block, so only an `eval` can see it.
    pub(super) fn create_arguments_object_of_static_block(&mut self) {
        let flags = self.context.scope.flags;
        if flags & function_flag::CONTAINS_EVAL != 0 {
            self.create_arguments_object(flags, false);
        }
    }

    /// Binds `arguments` to what the frame answers for an arguments object of `kind`, which nothing creates.
    fn read_arguments_from_frame(&mut self, kind: ArgumentsKind) {
        let scope = &mut self.context.scope;
        scope.arguments_from_frame = Some(kind);
        let in_parameters = scope.has_parameter_scope;
        scope.add_binding(Binding {
            in_parameters,
            ..Binding::new(Name(N_ARGUMENTS), Location::Frame, Some(DeclarationKind::Var))
        });
    }

    /// What the frame answers for the arguments object at this point of the code, if `arguments` means that.
    pub(super) fn arguments_from_frame(&mut self) -> Option<ArgumentsKind> {
        let kind = self.context.scope.arguments_from_frame?;
        if self.context.scope.with_depth != 0 {
            return None;
        }
        let binding = self.context.scope.binding_of(Name(N_ARGUMENTS))?;
        (self.context.scope.binding(binding).location == Location::Frame).then_some(kind)
    }

    fn create_arguments_object(&mut self, flags: u32, is_mapped: bool) {
        let name = Name(N_ARGUMENTS);
        let is_captured = flags & (function_flag::CAPTURES_ARGUMENTS | function_flag::CONTAINS_EVAL) != 0
            || self.context.scope.var_of_arguments_is_captured;
        let kind = if is_mapped {
            ArgumentsKind::Mapped
        } else {
            ArgumentsKind::Unmapped
        };
        let location = if is_captured {
            Location::Environment
        } else {
            Location::Slot(self.context.scope.add_local(name, BindingKind::Plain))
        };
        let dst = match location {
            Location::Slot(slot) => Some(slot),
            _ => None,
        };
        self.in_head(|generator| {
            if dst.is_none() {
                let identifier = generator.intern_identifier(name);
                let kind = if generator.strict {
                    LexicalBindingKind::Immutable
                } else {
                    LexicalBindingKind::Mutable
                };
                generator.create_lexical_binding(identifier, kind);
            }
            generator.put(op::CreateArguments { dst, kind: kind as u8 });
        });
        let in_parameters = self.context.scope.has_parameter_scope;
        self.context.scope.add_binding(Binding {
            in_parameters,
            ..Binding::new(name, location, Some(DeclarationKind::Var))
        });
    }

    /// The code of the parameters is done, and nothing looks at them in their dead zone anymore. What the body starts with
    /// comes after this. If something could see the bindings of the body from the parameters, they get an environment.
    pub(super) fn end_of_parameters(&mut self) {
        let scope = &mut self.context.scope;
        scope.current_parameter = None;
        scope.is_in_parameters = false;
        // NB: The functions in the parameters do not see what the body declares, which comes after this.
        let function_count = scope.nested_functions.len();
        for nested in 0..function_count {
            self.note_function_resolutions(nested);
        }
        let scope = &mut self.context.scope;
        scope.parameter_function_count = u32_from_usize(function_count);
        let Some((early_start, early_end)) = scope.deferred_early_bindings.take() else {
            return;
        };
        let has_parameter_scope = scope.has_parameter_scope;
        if has_parameter_scope {
            self.begin_body_head();
        }
        let has_body_bindings = (self.contains_direct_call_to_eval_in_non_strict_mode
            || self.context.scope.has_parameter_expressions)
            && self.body_has_captured_bindings(early_start, early_end);
        let scope = &self.context.scope;

        // 10.2.11 FunctionDeclarationInstantiation ( func, argList ), https://tc39.es/ecma262/#sec-functiondeclarationinstantiation
        // 30. Else,
        //     a. NOTE: A separate Environment Record is needed to ensure that closures created by expressions in the formal parameter list do not have visibility of declarations in the function body.
        //     b. Let variableEnv be NewDeclarativeEnvironment(envRecord).
        // OPTIMIZATION: Share the record if the parameters only use the frame.
        // Even without a closure, a free name (e.g. through with) must not find
        // a body binding in the middle of evaluating a parameter expression.
        let needs_variable_environment = scope.has_parameter_expressions_with_eval
            || (scope.has_parameter_expressions
                && has_body_bindings
                && (function_count != 0
                    || scope.flags & function_flag::CONTAINS_EVAL != 0
                    || scope
                        .bindings
                        .iter()
                        .any(|binding| matches!(binding.location, Location::Environment | Location::Outer { .. }))));
        if needs_variable_environment {
            self.note_creates_environment();
            self.keeps_own_environments = true;
            let environment = self.held_register();
            self.in_head(|generator| generator.create_variable_environment(environment));
        }
        if self.contains_direct_call_to_eval_in_non_strict_mode && has_body_bindings {
            // NB: The lexical declarations are apart from the variables, for a `var` from an `eval` to clash with.
            self.note_creates_environment();
            self.in_head(|generator| {
                generator.push_new_lexical_environment();
            });
        }
        self.declare_early_bindings(early_start, early_end);
    }

    /// Whether the remaining bindings of the function include one in an environment.
    fn body_has_captured_bindings(&self, mut early_start: usize, early_end: usize) -> bool {
        let summaries = &self.tree.script.index.summaries;
        let scope = &self.context.scope;
        while early_start < early_end {
            if read_varint(summaries, &mut early_start) & 1 != 0 {
                return true;
            }
        }
        let first = scope.bitmap_start + scope.next_bit / 8;
        first < scope.bitmap_end
            && (summaries[first] >> (scope.next_bit % 8) != 0
                || summaries[first + 1..scope.bitmap_end].iter().any(|&byte| byte != 0))
    }

    /// A declaration of `name` came up.
    pub(super) fn declare_binding(&mut self, name: Name, kind: DeclarationKind) -> Identifier {
        let existing = self.context.scope.binding_of(name);
        let block = self.context.scope.current_block;
        if self.context.scope.program.is_some() {
            // NB: Declaration instantiation sees to what the top level declares.
            if kind == DeclarationKind::Var {
                return self.identifier_of(name);
            }
            if block == BlockId::default() {
                return Identifier::Environment {
                    name,
                    initialized: false,
                };
            }
        }
        if kind == DeclarationKind::Var {
            return self.declare_var(name, existing);
        }
        if let Some(index) = existing {
            let binding = self.context.scope.binding(index);
            // NB: This one got its place when the code around it started.
            if binding.block == block && !binding.location.is_outer() && binding.kind == Some(kind) {
                return self.identifier_of_binding(index);
            }
        }
        let binding = ScopeBinding {
            name,
            kind: if kind == DeclarationKind::Const {
                BindingKind::Const
            } else {
                BindingKind::Let
            },
            is_captured: block == BlockId::default() && self.next_binding_is_captured(),
        };
        let index = self.add_lexical_binding(binding, existing);
        self.identifier_of_binding(index)
    }

    /// A `var` goes to the function, whatever scope it comes up in. What it writes is what its name means at that point,
    /// which is a parameter of a `catch` around it if there is one of the same name.
    fn declare_var(&mut self, name: Name, existing: Option<BindingId>) -> Identifier {
        let mut innermost_inner_binding = None;
        let mut next = existing;
        while let Some(index) = next {
            let binding = self.context.scope.binding(index);
            if binding.block == BlockId::default() {
                if !binding.location.is_outer() {
                    if binding.in_parameters {
                        let is_captured = self.next_binding_is_captured();
                        let var = self.add_var_of_parameter(index, is_captured);
                        let Some(inner) = innermost_inner_binding else {
                            return self.identifier_of_binding(var);
                        };
                        let scope = &mut self.context.scope;
                        let inner: BindingId = inner;
                        scope.bindings[inner.0 as usize].shadowed = Some(var);
                        let generation = scope.generation.current();
                        *scope.entry(name) = NameEntry {
                            generation,
                            binding: existing,
                        };
                    }
                    return self.identifier_of_binding(existing.unwrap_or(index));
                }
                break;
            }
            innermost_inner_binding = Some(index);
            next = binding.shadowed;
        }
        let is_captured = self.next_binding_is_captured();
        let index = self.add_var_binding(name, is_captured, None);
        let Some(last_inner_binding) = innermost_inner_binding else {
            return self.identifier_of_binding(index);
        };
        let scope = &mut self.context.scope;
        scope.bindings[last_inner_binding.0 as usize].shadowed = Some(index);
        let generation = scope.generation.current();
        let innermost = existing.expect("something was found");
        *scope.entry(name) = NameEntry {
            generation,
            binding: Some(innermost),
        };
        self.identifier_of_binding(innermost)
    }

    #[inline(always)]
    fn identifier_of_binding(&self, id: BindingId) -> Identifier {
        let scope = &self.context.scope;
        let binding = scope.binding(id);
        let name = binding.name;
        let initialized = binding.kind == Some(DeclarationKind::Var)
            || ((matches!(binding.location, Location::Slot(_)) || !scope.is_in_with())
                && (binding.has_value_from_start || scope.is_initialized_at(id, scope.nested_functions.len())));
        match binding.location {
            Location::Slot(slot) => Identifier::Local {
                name,
                slot,
                is_const: binding.kind == Some(DeclarationKind::Const),
                initialized,
            },
            Location::Outer { is_global: true } if !scope.is_in_with() => Identifier::Global(name),
            location => {
                debug_assert!(
                    location != Location::Frame,
                    "the frame only answers for arguments.length and arguments[key]"
                );
                Identifier::Environment { name, initialized }
            }
        }
    }

    /// What a reference to `name` is at this point of the code.
    #[inline(always)]
    pub(super) fn identifier_of(&mut self, name: Name) -> Identifier {
        let index = match self.context.scope.binding_of(name) {
            Some(index) => index,
            None => self.resolve_free_name(name),
        };
        self.identifier_of_binding(index)
    }

    /// What a name means that nothing binds at the top level of a program.
    fn resolve_free_name_of_program(&mut self, name: Name, kind: ProgramKind) -> BindingId {
        let is_global = match kind {
            ProgramKind::WithoutGlobals => false,
            ProgramKind::Script => !self.has_direct_eval() && !self.tree.script.is_global_name_used_in_with(name),
            ProgramKind::Module => {
                let identifier = self.intern_identifier(name);
                !self.has_direct_eval()
                    && !self.tree.script.is_global_name_used_in_with(name)
                    && !self.knows_binding_of_identifier(identifier)
            }
        };
        self.context
            .scope
            .add_binding(Binding::new(name, Location::Outer { is_global }, None))
    }

    fn resolve_free_name(&mut self, name: Name) -> BindingId {
        if let Some(kind) = self.context.scope.program {
            return self.resolve_free_name_of_program(name, kind);
        }
        let tree = self.tree;
        let script = &tree.script;
        let outer = if name.0 == N_ARGUMENTS
            || script.index.is_declared_anywhere(name.0)
            || script.is_global_name_used_in_with(name)
        {
            self.code_around_function()
                .resolution_in_function(script, self.context.scope.row, name)
        } else {
            self.unbound_resolution()
        };
        // NB: The name a function expression has for itself is in an environment that goes unnoticed from out there.
        let unshadowed =
            !outer.is_inside_scope_with_eval() && !self.is_own_function_name(name) && !self.has_direct_eval();
        let location = Location::Outer {
            is_global: unshadowed && outer.is_global(),
        };
        self.context.scope.add_binding(Binding {
            has_value_from_start: unshadowed && outer.is_initialized(),
            ..Binding::new(name, location, outer.declaration_kind())
        })
    }

    fn code_around_function(&self) -> &Arc<EnclosingCode> {
        self.enclosing_code.as_ref().expect("a function is nested in some code")
    }

    fn unbound_resolution(&mut self) -> Resolution {
        if let Some(unbound) = self.context.scope.unbound {
            return unbound;
        }
        let row = self.context.scope.row;
        let unbound = self
            .code_around_function()
            .resolution_in_function(&self.tree.script, row, Name(N_DOT_UNBOUND));
        self.context.scope.unbound = Some(unbound);
        unbound
    }

    /// Whether an `eval` in the code can make any name mean something else.
    pub(super) fn has_direct_eval(&self) -> bool {
        self.context.scope.flags & function_flag::DIRECT_EVAL != 0
    }

    fn is_own_function_name(&self, name: Name) -> bool {
        let scope = &self.context.scope;
        scope.flags & function_flag::NAMED_EXPRESSION != 0 && self.tree.script.index.name[scope.row as usize] == name.0
    }

    /// A function declaration, at the top level of the function.
    pub(super) fn function_declaration(&mut self, name: Name, row: u32) {
        if self.context.scope.program.is_some() {
            return;
        }
        let ident = self.declare_binding(name, DeclarationKind::Var);
        let index = self.register_nested_function(row, None);
        self.context.scope.nested_functions[index as usize].is_hoisted = true;
        self.in_head(|generator| {
            if let Identifier::Local { slot, .. } = ident {
                if slot.is_local() {
                    generator.context.scope.locals[slot.index() as usize].var_initialization = VarInitialization::None;
                }
                generator.put_new_function(slot, index, None);
            } else {
                let first_temporary = generator.next_temporary();
                let function = generator.temporary();
                generator.put_new_function(function, index, None);
                let identifier = generator.intern_identifier(name);
                let inner_depth = generator.context.scope.scope_environment_depth;
                generator.emit_set_variable(identifier, function, inner_depth);
                generator.release_temporaries_from(first_temporary);
            }
        });
    }

    fn register_nested_function(&mut self, row: u32, name: Option<ak::Utf16FlyString>) -> u32 {
        let is_in_block = self.context.scope.is_in_block();
        let scope = &mut self.context.scope;
        let is_eager = std::mem::take(&mut scope.next_function_is_eager);
        if scope.with_depth != 0 {
            self.note_resolutions_in_with(row);
        } else if is_in_block {
            self.note_scope_resolutions(row);
        }
        // NB: What a function in the parameters sees is what is there by now, whatever environment the body gets.
        let scope = &self.context.scope;
        let environment = (scope.scope_environment_depth != 0 || scope.is_in_parameters)
            .then(|| self.capture_environment_coordinate_scopes())
            .flatten();
        let nested_functions = &mut self.context.scope.nested_functions;
        nested_functions.push(NestedFunction {
            row,
            name,
            class_field_initializer_name: None,
            instance_elements: None,
            environment,
            is_eager,
            is_hoisted: false,
        });
        u32_from_usize(nested_functions.len()) - 1
    }

    /// Whatever the function at `row` refers to goes through a `with` around it, so that nothing is known of any name.
    fn note_resolutions_in_with(&mut self, row: u32) {
        let index = &self.tree.script.index;
        let captures = index.capture_start[row as usize] as usize;
        let capture_count = index.capture_count[row as usize] as usize;
        let mut resolution = Resolution::default();
        resolution.set_is_inside_scope_with_eval();
        let names = index.capture_names[captures..captures + capture_count]
            .iter()
            .map(|&capture| Name(capture & !libjs_parser::base::USE_IN_WITH))
            .chain(std::iter::once(Name(N_DOT_UNBOUND)));
        for name in names {
            self.context
                .scope
                .scope_resolutions
                .push(crate::parser::outer_entry(row, name, resolution));
        }
    }

    /// Resolve function-scoped names once all declarations are known.
    fn note_function_resolutions(&mut self, nested: usize) {
        let function = &self.context.scope.nested_functions[nested];
        let row = function.row;
        let is_hoisted = function.is_hoisted;
        let has_direct_eval = self.has_direct_eval();
        let unbound = self.unbound_resolution();
        let tree: &SyntaxTree<'_> = self.tree;
        let index = &tree.script.index;
        let captures = index.capture_start[row as usize] as usize;
        let capture_count = index.capture_count[row as usize] as usize;
        for &capture in &index.capture_names[captures..captures + capture_count] {
            let name = Name(capture & !libjs_parser::base::USE_IN_WITH);
            if matches!(name.0, N_DOT_THIS | N_DOT_NEW_TARGET | N_DOT_SUPER) {
                continue;
            }
            if self.is_own_function_name(name) {
                let mut resolution = Resolution::default();
                resolution.set_is_inside_scope_with_eval();
                self.context
                    .scope
                    .scope_resolutions
                    .push(crate::parser::outer_entry(row, name, resolution));
                continue;
            }
            let scope = &mut self.context.scope;
            let binding = scope
                .binding_of(name)
                .filter(|&id| !scope.binding(id).location.is_outer());
            let Some(binding) = binding else {
                if has_direct_eval {
                    let mut resolution = Resolution::default();
                    resolution.set_is_inside_scope_with_eval();
                    scope
                        .scope_resolutions
                        .push(crate::parser::outer_entry(row, name, resolution));
                }
                continue;
            };
            let resolution = scope.capture_resolution(binding, nested, is_hoisted);
            scope
                .scope_resolutions
                .push(crate::parser::outer_entry(row, name, resolution));
        }
        let mut resolution = Resolution::default();
        if unbound.is_inside_scope_with_eval() || has_direct_eval {
            resolution.set_is_inside_scope_with_eval();
        }
        if has_direct_eval {
            resolution.set_is_inside_tree_scope_with_eval();
        }
        if unbound.is_global() && !unbound.is_inside_scope_with_eval() && !has_direct_eval {
            resolution.set_is_global();
        }
        self.context
            .scope
            .scope_resolutions
            .push(crate::parser::outer_entry(row, Name(N_DOT_UNBOUND), resolution));
    }

    /// What the function at `row` captures of scopes inside this function has to be noted while those are around.
    fn note_scope_resolutions(&mut self, row: u32) {
        let index = &self.tree.script.index;
        let captures = index.capture_start[row as usize] as usize;
        let capture_count = index.capture_count[row as usize] as usize;
        for &capture in &index.capture_names[captures..captures + capture_count] {
            let name = Name(capture & !libjs_parser::base::USE_IN_WITH);
            let scope = &mut self.context.scope;
            let Some(binding) = scope.binding_of(name) else {
                continue;
            };
            if scope.binding(binding).block == BlockId::default() {
                continue;
            }
            let resolution = scope.capture_resolution(binding, scope.nested_functions.len(), false);
            scope
                .scope_resolutions
                .push(crate::parser::outer_entry(row, name, resolution));
        }
    }

    /// The function at `row`, which takes `name` if it has one and whose `super` goes by `home_object` if it has one.
    pub(super) fn value_of_function_with_text_name(
        &mut self,
        row: u32,
        name: Option<ak::Utf16FlyString>,
        home_object: Option<Operand>,
    ) {
        let index = self.register_nested_function(row, name);
        self.value_of_function(index, home_object);
    }

    /// The function expression at `row`, which sees `name` as a binding of its own, in an environment only it sees.
    pub(super) fn value_of_named_function_at_row(&mut self, row: u32, name: Name) {
        let first_temporary = self.next_temporary();
        let dst = self.temporary();
        let environment = self.open_scope_environment(false);
        let identifier = self.intern_identifier(name);
        self.create_lexical_binding(identifier, LexicalBindingKind::Immutable);
        let shared_function_data_index = self.register_nested_function(row, None);
        self.put_new_function(dst, shared_function_data_index, None);
        emit_initialize_lexical_binding(self, identifier, dst);
        self.leave_scope_environment(environment);
        self.push_value(dst, first_temporary);
    }

    /// `name` is what a `catch` clause calls its value.
    pub(super) fn note_catch_parameter(&mut self, name: Name) {
        let scope = &mut self.context.scope;
        if let Some(binding) = scope.binding_of(name) {
            scope.bindings[binding.0 as usize].is_catch_parameter = true;
        }
    }

    /// A function that a block declares, which exists from the start of the block, at `row` of the index. Only a later
    /// one of a name finds that the binding has a value.
    pub(super) fn instantiate_function_of_block(&mut self, name: Name, row: u32) {
        let scope = &mut self.context.scope;
        let existing = scope.binding_of(name);
        let block = scope.current_block;
        let binding = match existing.filter(|&binding| scope.binding(binding).block == block) {
            Some(binding) => binding,
            None => scope.add_scope_binding(
                ScopeBinding {
                    name,
                    kind: BindingKind::Plain,
                    is_captured: false,
                },
                existing,
            ),
        };
        let location = scope.binding(binding).location;
        let is_first_of_name = !scope.is_initialized_at(binding, scope.nested_functions.len());
        let index = self.register_nested_function(row, None);
        if let Location::Slot(slot) = location {
            self.put_new_function(slot, index, None);
        } else {
            let dst = self.temporary();
            self.put_new_function(dst, index, None);
            let identifier = self.intern_identifier(name);
            if is_first_of_name {
                emit_initialize_lexical_binding(self, identifier, dst);
            } else {
                emit_set_lexical_binding(self, identifier, dst, true);
            }
            self.end_of_statement();
        }
        self.context.scope.mark_initialized(name);
    }

    /// A function declaration of a block comes up, which got evaluated when the block started. In code that is not strict
    /// a `var` of a plain function gets the value from here on, unless a lexical binding is in the way.
    pub(super) fn function_declaration_in_block(&mut self, name: Name, kind: FunctionKind) {
        let scope = &mut self.context.scope;
        let block = scope.current_block;
        let inner = scope
            .binding_of(name)
            .filter(|&binding| scope.binding(binding).block == block)
            .expect("the block binds its functions");
        // B.3.2 Block-Level Function Declarations Web Legacy Compatibility Semantics, https://tc39.es/ecma262/#sec-block-level-function-declarations-web-legacy-compatibility-semantics
        // NB: Only a FunctionDeclaration gets a var binding, not a generator or async function declaration.
        if self.strict || kind != FunctionKind::Normal {
            return;
        }
        // NB: Only the parameter of a `catch` is no reason for a function not to hoist out of a block.
        let mut next = self.context.scope.binding(inner).shadowed;
        while let Some(index) = next {
            let binding = self.context.scope.binding(index);
            if binding.block == BlockId::default() || !binding.is_catch_parameter {
                break;
            }
            next = binding.shadowed;
        }
        if self.context.scope.program.is_some() {
            // NB: Which names hoist at all is known from the first parse.
            let is_in_the_way = next.is_some_and(|index| self.context.scope.binding(index).block != BlockId::default());
            if !is_in_the_way
                && let Some(candidate) = self
                    .context
                    .annexb_function_names
                    .iter()
                    .position(|&candidate| candidate == name)
            {
                let inner_ident = self.identifier_of_binding(inner);
                self.value_of_identifier(inner_ident);
                let (value, _) = self.pop_operand();
                let identifier = self.intern_identifier(name);
                self.put(op::SetVariableBindingOfBlockFunction {
                    identifier,
                    src: value,
                    candidate: u32_from_usize(candidate),
                });
                self.end_of_statement();
            }
            return;
        }
        let Some(outer) = next else {
            return;
        };
        let outer_binding = self.context.scope.binding(outer);
        if outer_binding.block != BlockId::default()
            || outer_binding.location.is_outer()
            || outer_binding.is_parameter
            || !matches!(outer_binding.kind, Some(DeclarationKind::Var))
        {
            return;
        }
        let inner_ident = self.identifier_of_binding(inner);
        self.value_of_identifier(inner_ident);
        let (value, _) = self.pop_operand();
        let outer_ident = self.identifier_of_binding(outer);
        if matches!(outer_ident, Identifier::Local { .. }) {
            self.store_declared(outer_ident, value, DeclarationKind::Var);
        } else {
            let identifier = self.intern_identifier(name);
            self.emit_set_variable(identifier, value, 0);
        }
        self.end_of_statement();
    }

    /// The initializer of a field of a class, which `NewClass` makes from its index.
    pub(super) fn register_field_initializer(
        &mut self,
        row: u32,
        name: Option<ak::Utf16String>,
        is_private: bool,
    ) -> u32 {
        let index = self.register_nested_function(row, Some(ak::Utf16FlyString::from_utf8("field")));
        self.context.scope.nested_functions[index as usize].class_field_initializer_name =
            name.map(|name| Box::new((name, is_private)));
        index
    }

    /// The function at `row` of a class, which `NewClass` makes from its index.
    pub(super) fn register_function_of_class(&mut self, row: u32) -> u32 {
        self.register_nested_function(row, None)
    }

    pub(super) fn is_derived_constructor(&self) -> bool {
        self.context.scope.flags & function_flag::DERIVED_CONSTRUCTOR != 0
    }

    /// The constructor at `row` of a class, which `NewClass` makes from its index.
    pub(super) fn register_class_constructor(&mut self, row: u32, instance_elements: InstanceElements) -> u32 {
        let index = self.register_nested_function(row, None);
        self.context.scope.nested_functions[index as usize].instance_elements =
            (!instance_elements.is_empty()).then(|| Box::new(instance_elements));
        index
    }

    /// The scope of a class starts, whose name is a binding of its own that everything in the class sees.
    pub(super) fn begin_class_scope(&mut self, name: Name) -> ScopeEnvironment {
        let environment = self.open_scope_environment(false);
        self.context.scope.block_begin();
        let binding = ScopeBinding {
            name,
            kind: BindingKind::Const,
            is_captured: true,
        };
        self.create_lexical_variable(binding);
        let scope = &mut self.context.scope;
        let shadowed = scope.binding_of(name);
        scope.add_scope_binding(binding, shadowed);
        self.push_control(Control::Block {
            environment: Some(environment),
        });
        environment
    }

    /// The scope of a class ends, whose environment lives on in what the class is made of.
    pub(super) fn end_class_scope(&mut self, environment: ScopeEnvironment) {
        let Some(Control::Block { environment: Some(_) }) = self.pop_control() else {
            unreachable!("the scope of a class is what is going on");
        };
        self.pop_lexical_environment();
        let scope = &mut self.context.scope;
        scope.scope_environment_depth -= 1;
        scope.block_end();
        let parent = environment.parent;
        self.restore_lexical_environment(parent);
    }

    fn emit_var_initializers(&mut self) {
        self.in_head(|generator| {
            for index in 0..generator.context.scope.local_count() {
                let local = &generator.context.scope.locals[index as usize];
                if let VarInitialization::Required(offset) = local.var_initialization {
                    generator.current_source_offset = offset;
                    let undefined = generator.context.constants.add_undefined();
                    generator.emit_mov(Operand::local(index), undefined);
                }
            }
        });
    }

    /// Assembles the bytecode and the tables used to link it, including the functions nested in this code.
    pub(super) fn finish_executable(&mut self) -> ExecutableData {
        let tree: &SyntaxTree<'_> = self.tree;
        let script = &tree.script;
        let index = &script.index;
        let row = self.context.scope.row;
        let is_program = self.context.scope.program.is_some();
        let has_direct_eval = self.has_direct_eval();

        let nested_count = self.context.scope.nested_functions.len();
        // NB: All bindings are known by now, so the nested functions can share the enclosing scope.
        let enclosing_environment_scope = (nested_count != 0)
            .then(|| self.capture_environment_coordinate_scopes())
            .flatten();
        self.end_environment_coordinate_scopes();
        // NB: What the functions of a program see of its top level is known from the parse.
        if !is_program {
            for nested in self.context.scope.parameter_function_count as usize..nested_count {
                self.note_function_resolutions(nested);
            }
        }
        let parent = self.enclosing_code.clone();
        let entries = &mut self.context.scope.scope_resolutions;
        let enclosing_code = (nested_count != 0).then(|| EnclosingCode::new(row, entries, parent, has_direct_eval));
        self.emit_var_initializers();
        self.seal_stream();
        self.create_function_environment_lazily();
        let scope = &self.context.scope;
        let variable_name_count = scope.locals.len() + scope.parameters.len();
        let other_tables_size = self.context.names.room_for_tables()
            + SliceBlock::room_for::<ak::Utf16FlyString>(variable_name_count)
            + SliceBlock::room_for::<LocalVariableMetadata>(scope.locals.len())
            + SliceBlock::room_for::<TemplateStrings>(self.template_strings.len());
        let (assembled, mut block) = self.finish_stream(other_tables_size);
        let flags = self.context.scope.flags;
        // A default derived constructor returns the object from super() directly.
        // Another can fall off the end with undefined, in which case [[Construct]]
        // returns the same object if the constructor has bound this.
        let returns_object_from_super = flags & function_flag::DERIVED_CONSTRUCTOR != 0
            && (flags & function_flag::DEFAULT_CONSTRUCTOR != 0
                || (!self.tracks_completion()
                    && assembled.exception_handlers.is_empty()
                    && binds_this_before_falling_through(&assembled.bytecode)));
        // SAFETY: The slices and the block end up in an ExecutableData, which drops the slices first.
        let mut link_block = unsafe {
            SliceBlock::builder(
                SliceBlock::room_for::<PendingSharedFunctionData>(nested_count)
                    + SliceBlock::room_for::<PendingClassBlueprint>(self.class_blueprints.len())
                    + SliceBlock::room_for::<ConstantValue>(self.context.constants.values.len())
                    + SliceBlock::room_for::<Option<Arc<EnvironmentLayout>>>(self.context.environment_layouts.len())
                    + self.context.names.room_for_link_tables(),
            )
        };
        let shared_function_data = link_block.slice((0..nested_count).map(|nested| {
            let nested_function = &mut self.context.scope.nested_functions[nested];
            let row = nested_function.row;
            let is_eager = nested_function.is_eager;
            let name_override = nested_function.name.take();
            let field_name = nested_function.class_field_initializer_name.take();
            let instance_elements = nested_function.instance_elements.take();
            let environment = nested_function
                .environment
                .take()
                .or_else(|| enclosing_environment_scope.clone());
            let own_name = index.name[row as usize];
            let is_method = index.flags[row as usize] & function_flag::METHOD != 0;
            let name = name_override.or_else(|| {
                (own_name != NONE && !is_method).then(|| self.context.names.fly_string_of(tree, Name(own_name)))
            });
            PendingSharedFunctionData {
                description: SharedFunctionDescription::new(
                    script,
                    FunctionRow(row),
                    name.unwrap_or_default(),
                    environment,
                    enclosing_code.as_ref().expect("a function is nested in this code"),
                    instance_elements,
                ),
                class_field_initializer_name: field_name,
                should_eager_compile: is_eager,
            }
        }));

        let (identifier_table, property_key_table, string_table) =
            self.context.names.take_tables(tree, &mut block, &mut link_block);
        let context = &mut *self.context;
        let constants = link_block.slice(context.constants.values.drain(..));
        let scope = &context.scope;
        let local_variable_metadata = block.slice(scope.locals.iter().map(|local| {
            let (start, end) = local
                .block_range
                .unwrap_or((SourceOffset::NONE.0, SourceOffset::NONE.0));
            LocalVariableMetadata {
                is_mutable: local.is_mutable,
                starts_undefined: local.starts_undefined,
                scope_start: SourceOffset(start),
                scope_end: SourceOffset(end),
            }
        }));
        let local_names = scope.locals.iter().map(|local| (local.name, true));
        let variable_names = block.slice_of_length(
            variable_name_count,
            local_names
                .chain(scope.parameters.iter().copied())
                .map(|(name, has_name)| {
                    if has_name {
                        context.names.fly_string_of(tree, name)
                    } else {
                        ak::Utf16FlyString::default()
                    }
                }),
        );
        let outer_binding_stores = &mut context.outer_binding_stores;
        outer_binding_stores.sort_unstable_by_key(|(layout, index)| (Arc::as_ptr(layout).addr(), *index));
        outer_binding_stores.dedup_by(|(a, a_index), (b, b_index)| a_index == b_index && Arc::ptr_eq(a, b));
        let class_blueprints = link_block.slice(std::mem::take(&mut self.class_blueprints).into_iter());
        ExecutableData {
            bytecode: assembled.bytecode,
            source_map: assembled.source_map,
            number_of_registers: assembled.number_of_registers,
            number_of_arguments: assembled.number_of_arguments,
            is_strict: self.strict,
            rest_parameter_is_only_forwarded: assembled.rest_parameter_is_only_forwarded,
            returns_object_from_super,
            cache_counts: self.cache_counts,
            identifier_table,
            variable_names,
            local_variable_metadata,
            rare_data: RareExecutableData {
                exception_handlers: assembled.exception_handlers,
                strict_ranges: assembled.strict_ranges,
                string_table,
                binding_names: assembled.binding_names,
                template_strings: block.slice(self.template_strings.drain(..)),
                object_property_iterator_cache_count: self.object_property_iterator_cache_count,
                environment_layouts: link_block.slice(context.environment_layouts.drain(..)),
                outer_binding_stores: context.outer_binding_stores.drain(..).collect(),
                lazy_environment: context.scope.lazy_environment.take(),
            }
            .boxed_if_any(),
            property_key_table,
            constants,
            shared_function_data,
            class_blueprints,
            position_source: script.positions.clone(),
            tables: block.finish(),
            link_tables: link_block.finish(),
        }
    }

    pub(super) fn finish_function(&mut self) -> PrecompiledFunction {
        let executable = Arc::new(self.finish_executable());
        let creates_own_environment = executable.lazy_environment().is_some();
        let context = &mut *self.context;
        let scope = &context.scope;
        let flags = scope.flags;
        assert!(scope.has_function_environment || context.function_environment_layout.is_none());
        let parameter_names: Box<[ak::Utf16FlyString]> = if scope.has_mapped_parameters {
            scope
                .simple_parameters
                .iter()
                .map(|parameter| context.names.fly_string_of(self.tree, parameter.name))
                .collect()
        } else {
            Box::default()
        };
        let this_from_environment = this_comes_from_environment(flags);
        // NB: The frame has the this value of a function whose calls get no environment.
        let this_value_needs_environment_resolution =
            this_from_environment && !(creates_own_environment && scope.function_environment_binds_this());
        PrecompiledFunction {
            executable,
            metadata: FunctionSfdMetadata {
                parameter_names,
                uses_this: this_from_environment
                    || self.instance_elements.is_some()
                    || flags & (function_flag::SCOPE_USES_THIS | function_flag::INSIGHT_USES_THIS) != 0,
                this_value_needs_environment_resolution,
                function_environment_needed: scope.has_function_environment && !creates_own_environment,
                function_environment_layout: context.function_environment_layout.take(),
                contains_eval: flags & function_flag::CONTAINS_EVAL != 0,
            },
        }
    }
}

/// Without exception handlers, a binding in the first basic block must
/// run on every normal path. An explicit return anywhere in the function
/// still needs the derived constructor's return value checks.
fn binds_this_before_falling_through(bytecode: &[u8]) -> bool {
    use crate::bytecode::instruction::{OpCode, instruction_is_terminator_from_opcode, instruction_length_from_bytes};

    let mut at = 0;
    let mut binds_this = false;
    while at < bytecode.len() {
        let opcode = bytecode[at];
        if opcode == OpCode::Return as u8 || (!binds_this && instruction_is_terminator_from_opcode(opcode)) {
            return false;
        }
        if opcode == OpCode::BindThisFromSuperCall as u8 {
            binds_this = true;
        }
        at += instruction_length_from_bytes(opcode, bytecode, at).expect("a valid instruction");
    }
    binds_this
}

/// Reads the part of a summary that says what the scopes in the code bind, which starts at `at` of `summary`, which is at
/// `summary_start` of the pool.
fn read_scope_bindings(scopes: &mut Vec<ScopeBindings>, summary: &[u8], summary_start: usize, at: &mut usize) {
    let scope_count = read_varint(summary, at);
    let mut position = 0;
    for _ in 0..scope_count {
        position += read_varint(summary, at);
        let count = read_varint(summary, at);
        let start = u32_from_usize(summary_start + *at);
        let mut captured_count = 0;
        for _ in 0..count {
            captured_count += read_varint(summary, at) & 1;
        }
        scopes.push(ScopeBindings {
            position,
            start,
            count,
            captured_count,
        });
    }
}
