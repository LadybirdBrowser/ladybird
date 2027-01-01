/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Functions, and the sources that they are in.
//!
//! The file has the text of each source once. A function is the number that it has among all functions of its source, with
//! those of the functions around it. To run, it needs to know where the variables of the code around it are, which only
//! comes out as that code is compiled. So the loader compiles the code around each function, from the outside in. The
//! function itself is compiled when it is called, like any other.
//!
//! Compiled code finds the variables of the code around it by counting environments and bindings. So each environment has
//! its bindings in the order in which the code that made it has them, and a function whose code expects others than it
//! gets is refused.

use core::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use ak::{Utf16FlyString, Utf16String};
use foldhash::fast::RandomState;
use libjs_parser::base::ctx;
use libjs_parser::columns::NONE;
use libsnapshot_rust::Snapshot;
use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{Field, Kind, Loader, Refusal, SnapshotField, Wire, Writer};

use super::embedder::read_cell_with_class;
use super::expect;
use super::fields::write_reference;
use super::kinds::{KindWithHead, header, name_module};
use super::loader::{RealmLoader, next_cell};
use super::writer::{Numbered, RealmWriter};
use crate::ast::ProgramType;
use crate::bytecode::executable::Executable;
use crate::bytecode::executable_data::EnvironmentLayout;
use crate::compile::{
    EvalContext, SharedFunctionDescription, compile_eval, compile_module, compile_script, parse,
    parse_checked_dynamic_function,
};
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::foreign::ForeignCellSlot;
use crate::interpreter::vm::Vm;
use crate::layout::cell::CellHeader;
use crate::layout::cell::Gc;
use crate::layout::environment::{Environment, EnvironmentShape};
use crate::layout::execution_context::ScriptOrModule;
use crate::layout::realm::Realm;
use crate::parser::ScriptData;
use crate::runtime::array::Array;
use crate::runtime::cyclic_module::CyclicModule;
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::function_environment::FunctionEnvironment;
use crate::runtime::global_environment::GlobalEnvironment;
use crate::runtime::module_environment::ModuleEnvironment;
use crate::runtime::shared_function_instance_data::SharedFunctionInstanceData;
use crate::runtime::source_text_module::SourceTextModule;
use crate::source_code::SourceCode;

/// What a source was parsed as, which decides together with its text what functions there are in it.
#[derive(Clone, Copy)]
enum SourceGoal {
    Script,
    Module,
    /// The text that a Function constructor put together.
    DynamicFunction,
    Eval(EvalContext),
}

mod goal_choice {
    pub const SCRIPT: u8 = 0;
    pub const MODULE: u8 = 1;
    pub const DYNAMIC_FUNCTION: u8 = 2;
    pub const EVAL: u8 = 3;
}

impl SourceGoal {
    fn of(script: &ScriptData) -> Self {
        let context = &script.program_context;
        let allows = |flag| context.context & flag != 0;
        if script.program_type == ProgramType::Module {
            Self::Module
        } else if context.initiated_by_eval {
            Self::Eval(EvalContext {
                starts_in_strict_mode: context.starts_in_strict_mode,
                in_eval_function_context: allows(ctx::NEW_TARGET),
                allow_super_property_lookup: allows(ctx::SUPER_PROPERTY),
                allow_super_constructor_call: allows(ctx::SUPER_CALL),
                in_class_field_initializer: allows(ctx::NO_ARGUMENTS),
            })
        } else if context.has_no_globals {
            Self::DynamicFunction
        } else {
            Self::Script
        }
    }

    fn write(self, file: &mut ByteWriter) {
        file.byte(match self {
            Self::Script => goal_choice::SCRIPT,
            Self::Module => goal_choice::MODULE,
            Self::DynamicFunction => goal_choice::DYNAMIC_FUNCTION,
            Self::Eval(_) => goal_choice::EVAL,
        });
        if let Self::Eval(context) = self {
            file.boolean(context.starts_in_strict_mode);
            file.boolean(context.in_eval_function_context);
            file.boolean(context.allow_super_property_lookup);
            file.boolean(context.allow_super_constructor_call);
            file.boolean(context.in_class_field_initializer);
        }
    }

    fn read(file: &mut ByteReader<'_>) -> Result<Self, Refusal> {
        Ok(match file.byte()? {
            goal_choice::SCRIPT => Self::Script,
            goal_choice::MODULE => Self::Module,
            goal_choice::DYNAMIC_FUNCTION => Self::DynamicFunction,
            goal_choice::EVAL => Self::Eval(EvalContext {
                starts_in_strict_mode: file.boolean()?,
                in_eval_function_context: file.boolean()?,
                allow_super_property_lookup: file.boolean()?,
                allow_super_constructor_call: file.boolean()?,
                in_class_field_initializer: file.boolean()?,
            }),
            _ => return Err(Refusal::unknown_choice()),
        })
    }
}

struct SourceToWrite {
    source: Rc<SourceCode>,
    /// None as long as only the module was met that the source is of, and none of its functions.
    script: Option<Arc<ScriptData>>,
}

/// The sources and the layouts of environments that a file has.
#[derive(Default)]
pub struct CodeToWrite {
    // NB: The entries keep what has these addresses.
    sources: Numbered<*const SourceCode, SourceToWrite>,
    layouts: Numbered<*const EnvironmentLayout, Arc<EnvironmentLayout>>,
}

impl CodeToWrite {
    fn number_of_source(&mut self, source: &Rc<SourceCode>, script: Option<&Arc<ScriptData>>) -> u32 {
        let number = self.sources.number_of(Rc::as_ptr(source), || SourceToWrite {
            source: source.clone(),
            script: None,
        });
        let known_script = &mut self.sources.entries[number as usize].script;
        *known_script = known_script.take().or_else(|| script.cloned());
        number
    }

    /// Writes the number of a layout, or 0 for an environment that started out without bindings.
    fn write_layout(&mut self, shape: Option<Gc<EnvironmentShape>>, file: &mut ByteWriter) {
        file.unsigned(shape.map_or(0, |shape| {
            let layout = &shape.storage;
            let number = self.layouts.number_of(Arc::as_ptr(layout), || layout.clone());
            u64::from(number) + 1
        }));
    }

    pub fn write(&self, file: &mut ByteWriter, number_of_name: impl Fn(&Utf16FlyString) -> u32) {
        file.unsigned(self.sources.entries.len() as u64);
        for SourceToWrite { source, script } in &self.sources.entries {
            let script = script.as_ref();
            script
                .map_or(SourceGoal::Module, |script| SourceGoal::of(script))
                .write(file);
            file.unsigned(script.map_or(1, |script| u64::from(script.positions.initial_line_number())));
            file.text(source.filename().as_units());
            file.boolean(source.is_named_by_its_code());
            file.boolean(source.has_muted_errors());
            file.text(source.code().as_units());
        }
        file.unsigned(self.layouts.entries.len() as u64);
        for layout in &self.layouts.entries {
            file.boolean(layout.is_catch_environment);
            file.unsigned(layout.names.len() as u64);
            for (name, &flags) in layout.names.iter().zip(&layout.flags) {
                file.unsigned(u64::from(number_of_name(name)));
                file.byte(flags);
            }
        }
    }
}

struct LoadedSource {
    goal: SourceGoal,
    initial_line_number: u32,
    source: Rc<SourceCode>,
    module: OnceCell<Gc<SourceTextModule>>,
    top_level_is_compiled: OnceCell<()>,
}

type SharedFunctions<'a> = HashMap<(u32, u32), Gc<SharedFunctionInstanceData>, RandomState>;

/// The functions of a file that was loaded, and what it took to find them.
pub struct LoadedCode<'a> {
    vm: &'a Vm,
    realm: Gc<Realm>,
    sources: Deferred<'a, Vec<LoadedSource>>,
    /// The functions in all code that was compiled so far, by the numbers of the source and of the function.
    functions: RefCell<Deferred<'a, SharedFunctions<'a>>>,
    functions_to_drop_code_of: RefCell<Deferred<'a, HashSet<Gc<SharedFunctionInstanceData>, RandomState>>>,
    shapes: Deferred<'a, Vec<Gc<EnvironmentShape>>>,
    /// The shapes of the environments that compiled code makes, by the addresses of their layouts.
    shapes_of_code: RefCell<Deferred<'a, HashMap<*const EnvironmentLayout, Gc<EnvironmentShape>, RandomState>>>,
}

impl<'a> LoadedCode<'a> {
    pub fn read(
        vm: &'a Vm,
        defer_gc: &'a DeferGc<'a>,
        realm: Gc<Realm>,
        file: &mut ByteReader<'a>,
        names: &[Utf16FlyString],
    ) -> Result<Self, Refusal> {
        let sources = (0..file.count()?).map(|_| {
            let (goal, initial_line_number) = (SourceGoal::read(file)?, file.index()?);
            let filename: Utf16String = file.text()?;
            let (is_named_by_its_code, has_muted_errors) = (file.boolean()?, file.boolean()?);
            let text = file.text()?;
            let source = match is_named_by_its_code {
                true => SourceCode::create_for_dynamic_code(Some(filename), &text),
                false => SourceCode::create(filename, text),
            };
            source.set_has_muted_errors(has_muted_errors);
            Ok(LoadedSource {
                goal,
                initial_line_number,
                source,
                module: OnceCell::new(),
                top_level_is_compiled: OnceCell::new(),
            })
        });
        let sources = defer_gc.cover(sources.collect::<Result<_, Refusal>>()?);
        let mut shapes = defer_gc.cover(Vec::new());
        for _ in 0..file.count()? {
            let mut layout = EnvironmentLayout::default();
            let is_catch_environment = file.boolean()?;
            for _ in 0..file.count()? {
                let name = names.get(file.index()? as usize);
                let name = name.ok_or_else(|| Refusal::damaged("a name is out of bounds"))?;
                expect(!layout.names.contains(name), "an environment has a binding twice")?;
                layout.add_binding(name.clone(), file.byte()?);
            }
            layout.is_catch_environment = is_catch_environment;
            shapes.push(EnvironmentShape::create(vm, &Arc::new(layout)));
        }
        Ok(Self {
            vm,
            realm,
            sources,
            functions: RefCell::new(defer_gc.cover(HashMap::default())),
            functions_to_drop_code_of: RefCell::new(defer_gc.cover(HashSet::default())),
            shapes,
            shapes_of_code: RefCell::new(defer_gc.cover(HashMap::default())),
        })
    }

    fn source(&self, number: u32) -> Result<&LoadedSource, Refusal> {
        let source = self.sources.get(number as usize);
        source.ok_or_else(|| Refusal::damaged("a source is out of bounds"))
    }

    fn read_layout(&self, file: &mut ByteReader<'_>) -> Result<Option<Gc<EnvironmentShape>>, Refusal> {
        let Some(number) = file.index()?.checked_sub(1) else {
            return Ok(None);
        };
        let shape = self.shapes.get(number as usize).copied();
        shape
            .map(Some)
            .ok_or_else(|| Refusal::damaged("a layout is out of bounds"))
    }

    fn add_functions(&self, source: u32, functions: impl Iterator<Item = Gc<SharedFunctionInstanceData>>) {
        let mut known = self.functions.borrow_mut();
        for function in functions {
            let payload = function.payload().expect("a new function knows how to compile");
            known.entry((source, payload.row.0)).or_insert(function);
        }
    }

    fn compile_top_level(&self, number: u32) -> Result<(), Refusal> {
        let LoadedSource {
            goal,
            initial_line_number,
            source,
            module,
            ..
        } = self.source(number)?;
        let has_syntax_error = || Refusal::damaged("a source has a syntax error");
        let text = source.code();
        let create = |function: &SharedFunctionDescription, is_strict| {
            SharedFunctionInstanceData::create(self.vm, function, is_strict, Some(source))
        };
        let parse_program = |goal| {
            let parsed = parse(&text, goal, *initial_line_number as usize);
            (!parsed.has_errors()).then_some(parsed).ok_or_else(has_syntax_error)
        };
        let executable = match goal {
            SourceGoal::Script => {
                let script = compile_script(parse_program(ProgramType::Script)?);
                let declared = script.declarations.functions_to_initialize.iter();
                self.add_functions(number, declared.map(|it| create(it, script.executable.is_strict)));
                script.executable
            }
            SourceGoal::Module => {
                let compiled = compile_module(parse_program(ProgramType::Module)?);
                let host_defined = ForeignCellSlot::empty();
                let record = SourceTextModule::create(self.vm, self.realm, "", compiled, source.clone(), host_defined);
                record.for_each_function(|function| self.add_functions(number, core::iter::once(function)));
                let of_module = record
                    .function_of_whole_module()
                    .map(|function| ((number, NONE), function));
                self.functions.borrow_mut().extend(of_module);
                module.set(record).expect("the top level is compiled once");
                return Ok(());
            }
            SourceGoal::Eval(context) => {
                let eval = compile_eval(&text, *context).map_err(|_| has_syntax_error())?;
                let declared = eval.declarations.functions_to_initialize.iter();
                self.add_functions(number, declared.map(|it| create(it, eval.is_strict)));
                eval.executable
            }
            SourceGoal::DynamicFunction => {
                let parsed = parse_checked_dynamic_function(&text).map_err(|_| has_syntax_error())?;
                let function = create(&parsed.description, false);
                function.set_source_text_owner(text);
                self.add_functions(number, core::iter::once(function));
                return Ok(());
            }
        };
        let executable = Executable::create_with_source_code(self.vm, executable, Some(source));
        self.add_functions(number, executable.shared_function_data_slice().iter().copied());
        Ok(())
    }

    fn compile_top_level_once(&self, source: u32) -> Result<(), Refusal> {
        match self.source(source)?.top_level_is_compiled.set(()) {
            Ok(()) => self.compile_top_level(source),
            Err(()) => Ok(()),
        }
    }

    fn module(&self, source: u32) -> Result<Gc<SourceTextModule>, Refusal> {
        self.compile_top_level_once(source)?;
        let module = self.source(source)?.module.get().copied();
        module.ok_or_else(|| Refusal::damaged("the source of a module is no module"))
    }

    /// The function with a number among those of a source. `around` has the numbers of the functions that it is in, from
    /// the outside in.
    fn function(&self, source: u32, around: &[u32], number: u32) -> Result<Gc<SharedFunctionInstanceData>, Refusal> {
        let find = |number| self.functions.borrow().get(&(source, number)).copied();
        if let Some(function) = find(number) {
            return Ok(function);
        }
        let innermost_known = around.iter().rposition(|&number| find(number).is_some());
        if innermost_known.is_none() {
            self.compile_top_level_once(source)?;
        }
        let no_such_function = || Refusal::damaged("a source has no such function");
        for &number in &around[innermost_known.unwrap_or(0)..] {
            let executable = self.compile(find(number).ok_or_else(no_such_function)?)?;
            self.add_functions(source, executable.shared_function_data_slice().iter().copied());
        }
        find(number).ok_or_else(no_such_function)
    }

    pub fn compile(&self, function: Gc<SharedFunctionInstanceData>) -> Result<Gc<Executable>, Refusal> {
        if let Some(executable) = function.executable() {
            return Ok(executable);
        }
        let executable = SharedFunctionInstanceData::compile_function(self.vm, function, false);
        let executable = executable.map_err(|_| Refusal::new("compiling a function runs out of stack"))?;
        function.set_executable(Some(executable));
        self.functions_to_drop_code_of.borrow_mut().insert(function);
        Ok(executable)
    }

    /// The code that a paused function goes on in, which it shares with later calls of the function.
    pub fn compile_paused(&self, function: Gc<SharedFunctionInstanceData>) -> Result<Gc<Executable>, Refusal> {
        let executable = self.compile(function)?;
        self.functions_to_drop_code_of.borrow_mut().remove(&function);
        Ok(executable)
    }

    pub fn modules(&self) -> impl Iterator<Item = Gc<SourceTextModule>> {
        self.sources.iter().filter_map(|source| source.module.get().copied())
    }

    pub fn find_imports_again(&self, loader: &RealmLoader<'_>) -> Result<(), Refusal> {
        self.modules().try_for_each(|module| module.find_imports_again(loader))
    }

    /// Most of the code was only compiled to find functions in it.
    pub fn drop_executables(&self) {
        for function in self.functions_to_drop_code_of.borrow().iter() {
            function.drop_executable_that_did_not_run();
        }
    }

    /// Has an environment share its layout with those that its code is going to make.
    pub fn adopt_layout(&self, environment: &Environment, layout: &Arc<EnvironmentLayout>) {
        let mut shapes = self.shapes_of_code.borrow_mut();
        let shape = shapes.entry(Arc::as_ptr(layout));
        let shape = shape.or_insert_with(|| EnvironmentShape::create(self.vm, layout));
        environment.shape.set(Some(*shape));
    }
}

/// Whether environments with the two layouts have the same bindings in the same places.
pub fn is_same_layout(one: &Arc<EnvironmentLayout>, other: &Arc<EnvironmentLayout>) -> bool {
    Arc::ptr_eq(one, other)
        || (one.is_catch_environment == other.is_catch_environment
            && one.flags == other.flags
            && one.names.iter().eq(other.names.iter()))
}

/// Whether code that expects the layout finds its variables in the environment.
pub fn has_layout(environment: &Environment, layout: Option<&Arc<EnvironmentLayout>>) -> bool {
    match (environment.shape.get(), layout) {
        (None, None) => true,
        (Some(shape), Some(layout)) => is_same_layout(&shape.storage, layout),
        _ => false,
    }
}

/// Compares the environments around a function with those that its code expects. `adopt` gets each whose layout is not the
/// very one of the code.
pub fn compare_environments(
    function: Gc<SharedFunctionInstanceData>,
    environment: Gc<Environment>,
    adopt: impl Fn(&Environment, &Arc<EnvironmentLayout>),
) -> Result<(), Refusal> {
    let Some(payload) = function.payload() else {
        return Ok(());
    };
    let misfit = || Refusal::damaged("the code of a function expects other variables around it");
    let (mut scope, mut environment) = (payload.enclosing_environment_scope.as_deref(), Some(environment));
    while let Some(expected) = scope {
        let is_global = |environment: &Gc<Environment>| environment.downcast::<GlobalEnvironment>().is_some();
        let current = environment.filter(|it| !is_global(it)).ok_or_else(misfit)?;
        if !has_layout(&current, expected.layout()) {
            return Err(misfit());
        }
        if let (Some(layout), Some(shape)) = (expected.layout(), current.shape.get()) {
            if Arc::ptr_eq(layout, &shape.storage) {
                // NB: What is further out was compared when this one got its layout.
                break;
            }
            adopt(&current, layout);
        }
        (scope, environment) = (expected.parent(), current.outer.get());
    }
    Ok(())
}

/// The code of a function, which all that it makes have in common.
pub static FUNCTION_CODE: Kind = Kind {
    name: "ECMAScriptCode",
    fields: || {
        vec![
            Field::new("[[ScriptOrModule]]", ScriptOrModule::wire()),
            Field::new("template objects", Vec::<(u32, Gc<Array>)>::wire()),
            Field::new("functions with template objects", Wire::list(Wire::Reference)),
        ]
    },
    write: |cell, writer| {
        let function = function_code(header(cell));
        if place_of_code(&function).is_none() {
            writer.refuse("a function whose source text is not known");
        }
        writer.enter_field("[[ScriptOrModule]]");
        function.script_or_module.get().write(writer);
        let defer_gc = RealmWriter::of(writer).defer_gc;
        let (template_objects, functions) = function.with_parts_that_outlive_a_flush(|functions, caches| {
            let objects = caches.iter().map(|cache| cache.cached_template_object());
            let objects = (0u32..)
                .zip(objects)
                .filter_map(|(index, object)| Some((index, object?)));
            let functions = functions.iter().filter(|function| has_template_objects(function));
            (
                defer_gc.cover(objects.collect::<Vec<_>>()),
                defer_gc.cover(functions.copied().collect::<Vec<_>>()),
            )
        });
        writer.enter_field("template objects");
        template_objects.write(writer);
        writer.enter_field("functions with template objects");
        functions.write(writer);
    },
    holds_weakly: false,
    make: |loader| next_cell(loader, &FUNCTION_CODE),
    read: |cell, loader| {
        let function = function_code(header(cell));
        let code = &RealmLoader::of(loader).code;
        function.script_or_module.set(ScriptOrModule::read(loader)?);
        for _ in 0..loader.read_count()? {
            let (index, object) = <(u32, Gc<Array>)>::read(loader)?;
            let executable = code.compile(function)?;
            let cache = executable.template_object_caches_slice().get(index as usize);
            let cache = cache.ok_or_else(|| Refusal::damaged("a function has no such template literal"))?;
            cache.set_cached_template_object(object);
        }
        for _ in 0..loader.read_count()? {
            Gc::<SharedFunctionInstanceData>::read(loader)?;
        }
        Ok(())
    },
    after_load: |_, _| Ok(()),
};

/// Where the code of a function is.
struct PlaceOfCode {
    source: Rc<SourceCode>,
    script: Option<Arc<ScriptData>>,
    /// The numbers of the functions that it is in, from the outside in.
    around: Vec<u32>,
    /// Its own number, or NONE for a whole module, which is a function if it waits for something.
    number: u32,
}

fn place_of_code(function: &SharedFunctionInstanceData) -> Option<PlaceOfCode> {
    if function.is_module_wrapper()
        && let ScriptOrModule::Module(module) = function.script_or_module.get()
    {
        return Some(PlaceOfCode {
            source: module.downcast::<SourceTextModule>()?.source_code().clone(),
            script: None,
            around: Vec::new(),
            number: NONE,
        });
    }
    let payload = function.payload()?;
    let mut around: Vec<_> = payload.enclosing_code.rows().collect();
    around.reverse();
    Some(PlaceOfCode {
        source: function.source_code()?,
        script: Some(payload.script.clone()),
        around,
        number: payload.row.0,
    })
}

/// Whether the code made one or has a function that did. Making it again would give another object.
fn has_template_objects(function: &SharedFunctionInstanceData) -> bool {
    function.with_parts_that_outlive_a_flush(|functions, caches| {
        caches.iter().any(|cache| cache.cached_template_object().is_some())
            || functions.iter().any(|function| has_template_objects(function))
    })
}

fn function_code(cell: Gc<CellHeader>) -> Gc<SharedFunctionInstanceData> {
    cell.downcast().expect("the kind is the one of the code of functions")
}

pub const FUNCTION_CODE_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &FUNCTION_CODE,
    write_head: |cell, context, output| {
        let function = function_code(cell);
        let place = place_of_code(&function).expect("a page with any other function is refused");
        let source = context
            .code
            .borrow_mut()
            .number_of_source(&place.source, place.script.as_ref());
        output.unsigned(u64::from(source));
        output.unsigned(place.around.len() as u64);
        for number in place.around.into_iter().chain([place.number]) {
            output.unsigned(u64::from(number));
        }
    },
    make: |loader, input| {
        let source = input.index()?;
        let around = (0..input.count()?)
            .map(|_| input.index())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(loader.code.function(source, &around, input.index()?)?.upcast())
    },
};

pub static DECLARATIVE_ENVIRONMENT: Kind =
    Kind::of::<DeclarativeEnvironment>(|loader| next_cell(loader, &DECLARATIVE_ENVIRONMENT));

pub const DECLARATIVE_ENVIRONMENT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &DECLARATIVE_ENVIRONMENT,
    write_head: write_layout_of_environment,
    make: |loader, input| {
        let shape = loader.code.read_layout(input)?;
        Ok(DeclarativeEnvironment::create_with_shape(loader.vm, None, shape).upcast())
    },
};

pub static FUNCTION_ENVIRONMENT: Kind =
    Kind::of::<FunctionEnvironment>(|loader| next_cell(loader, &FUNCTION_ENVIRONMENT));

pub const FUNCTION_ENVIRONMENT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &FUNCTION_ENVIRONMENT,
    write_head: write_layout_of_environment,
    make: |loader, input| {
        let shape = loader.code.read_layout(input)?;
        Ok(FunctionEnvironment::create(loader.vm, None, shape).upcast())
    },
};

pub static MODULE_ENVIRONMENT: Kind = Kind::of::<ModuleEnvironment>(|loader| next_cell(loader, &MODULE_ENVIRONMENT));

pub const MODULE_ENVIRONMENT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &MODULE_ENVIRONMENT,
    write_head: write_layout_of_environment,
    make: |loader, input| {
        let shape = loader.code.read_layout(input)?;
        Ok(ModuleEnvironment::create_with_shape(loader.vm, None, shape).upcast())
    },
};

pub static SOURCE_TEXT_MODULE: Kind = Kind {
    write: |cell, writer| {
        name_module(cell, writer);
        // SAFETY: The caller passes a cell of this kind.
        unsafe { cell.cast::<SourceTextModule>().as_ref() }.write_state(writer);
    },
    read: |cell, loader| {
        // SAFETY: The caller passes a module that `make` made.
        unsafe { SourceTextModule::read_state(cell.cast().as_ptr(), loader) }?;
        let module: Gc<CyclicModule> = header(cell).downcast().expect("the kind is one of modules");
        // NB: Finding an import goes on through the modules that export it from others.
        expect(
            module.has_loaded_every_requested_module(),
            "a module did not load all that it imports",
        )
    },
    ..Kind::of::<SourceTextModule>(|loader| next_cell(loader, &SOURCE_TEXT_MODULE))
};

pub const SOURCE_TEXT_MODULE_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &SOURCE_TEXT_MODULE,
    write_head: |cell, context, output| {
        let module: Gc<SourceTextModule> = cell.downcast().expect("the kind is one of modules");
        let source = context.code.borrow_mut().number_of_source(module.source_code(), None);
        output.unsigned(u64::from(source));
    },
    make: |loader, input| Ok(loader.code.module(input.index()?)?.upcast()),
};

fn write_layout_of_environment(cell: Gc<CellHeader>, context: &RealmWriter<'_>, output: &mut ByteWriter) {
    let environment: Gc<Environment> = cell.downcast().expect("the kind is one of environments");
    context.code.borrow_mut().write_layout(environment.shape.get(), output);
}

impl SnapshotField for ScriptOrModule {
    fn wire() -> Wire {
        Wire::optional(Wire::Reference)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let record: Option<Gc<CellHeader>> = match self {
            Self::Empty => None,
            Self::Script(script) => Some(script.upcast()),
            Self::Module(module) => Some(module.upcast()),
        };
        writer.write_boolean(record.is_some());
        if let Some(record) = record {
            write_reference(record, writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        if !loader.read_boolean()? {
            return Ok(Self::Empty);
        }
        let record = read_cell_with_class(loader)?;
        let script = record.downcast().map(Self::Script);
        let module = || record.downcast().map(Self::Module);
        script
            .or_else(module)
            .ok_or_else(|| Refusal::damaged("a [[ScriptOrModule]] is neither"))
    }
}
