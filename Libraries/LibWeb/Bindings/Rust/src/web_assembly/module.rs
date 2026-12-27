/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Module, https://webassembly.github.io/spec/js-api/#modules

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, MarkedVec, Realm, Trace, Value, Vm};
use libwasm_engine::module::{ExternalKind, ImportDescription};

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::environment_settings_object::{current_settings_object, settings_object_of_realm};
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::web_assembly::builtins::{import_refers_to_a_builtin, validate_builtins_and_imported_strings};
use crate::web_assembly::errors::{WebAssemblyError, throw_webassembly_error};
use crate::web_assembly::web_assembly::WebAssemblyCompileOptions;
use crate::web_assembly::{
    CompiledModule, compile_a_webassembly_module, host_ensure_can_compile_wasm_bytes, implementation_of_value,
    stable_bytes_of,
};

/// The current Realm's corresponding agent cluster, as the ID it has if it has one.
fn current_agent_cluster() -> Option<u64> {
    current_settings_object(Vm::of_this_thread()).agent_cluster()
}

fn agent_cluster_of_realm(realm: Gc<Realm>) -> Option<u64> {
    settings_object_of_realm(Vm::of_this_thread(), realm).agent_cluster()
}

/// https://webassembly.github.io/spec/js-api/#enumdef-importexportkind
#[derive(Clone, Copy)]
pub(crate) enum ImportExportKind {
    Function,
    Table,
    Memory,
    Global,
    Tag,
}

/// https://webassembly.github.io/spec/js-api/#dictdef-moduleexportdescriptor
pub(crate) struct ModuleExportDescriptor {
    pub(crate) name: UsvString,
    pub(crate) kind: ImportExportKind,
}

/// https://webassembly.github.io/spec/js-api/#dictdef-moduleimportdescriptor
pub(crate) struct ModuleImportDescriptor {
    pub(crate) module: UsvString,
    pub(crate) name: UsvString,
    pub(crate) kind: ImportExportKind,
}

/// https://webassembly.github.io/spec/js-api/#string-value-of-the-extern-type
fn import_export_kind(kind: ExternalKind) -> ImportExportKind {
    match kind {
        ExternalKind::Function => ImportExportKind::Function,
        ExternalKind::Table => ImportExportKind::Table,
        ExternalKind::Memory => ImportExportKind::Memory,
        ExternalKind::Global => ImportExportKind::Global,
        ExternalKind::Tag => ImportExportKind::Tag,
    }
}

fn kind_of_import(description: &ImportDescription) -> ExternalKind {
    match description {
        ImportDescription::Function(_) => ExternalKind::Function,
        ImportDescription::Table(_) => ExternalKind::Table,
        ImportDescription::Memory(_) => ExternalKind::Memory,
        ImportDescription::Global(_) => ExternalKind::Global,
        ImportDescription::Tag(_) => ExternalKind::Tag,
    }
}

/// A compiled module and the bytes it was compiled from, which the Module objects of every agent of the process that
/// receives it share. A serialized module names it by its id, so that an agent of this process that receives the module
/// does not compile the bytes again.
struct SharedModule {
    module: CompiledModule,
    // NB: The compiled module can't provide these, as the validator quickens the code in its own copy of the bytes.
    bytes: Box<[u8]>,
    /// The id that serialized modules name the module by, which it gets when it is serialized for the first time.
    id: OnceLock<u64>,
}

type SharedModulesById = HashMap<u64, Weak<SharedModule>>;

fn shared_modules_by_id() -> MutexGuard<'static, SharedModulesById> {
    static SHARED_MODULES_BY_ID: LazyLock<Mutex<SharedModulesById>> = LazyLock::new(Mutex::default);
    SHARED_MODULES_BY_ID.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SharedModule {
    fn new(module: CompiledModule, bytes: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            module,
            bytes: bytes.into_boxed_slice(),
            id: OnceLock::new(),
        })
    }

    /// The shared module of this process that `id` names, if there is one.
    fn with_id(id: u64) -> Option<Arc<Self>> {
        shared_modules_by_id().get(&id)?.upgrade()
    }

    fn id(self: &Arc<Self>) -> u64 {
        *self.id.get_or_init(|| {
            // NB: The id is only a hint, as a serialized module can come from another process. The deserialization
            //     steps check that the module was compiled from the bytes of the record.
            static NEXT_ID: AtomicU64 = AtomicU64::new(1);
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            shared_modules_by_id().insert(id, Arc::downgrade(self));
            id
        })
    }
}

impl Drop for SharedModule {
    fn drop(&mut self) {
        if let Some(id) = self.id.get() {
            shared_modules_by_id().remove(id);
        }
    }
}

#[derive(Trace)]
pub(crate) struct Module {
    // [[Module]] and [[Bytes]]
    #[gc(untraced)]
    shared: Arc<SharedModule>,
    // [[BuiltinSets]]
    #[gc(untraced)]
    builtin_sets: Vec<UsvString>,
    // [[ImportedStringModule]]
    #[gc(untraced)]
    imported_string_module: Option<UsvString>,
}

impl Wrappable for Module {
    const OWNS_EXTERNAL_MEMORY: bool = true;
    // NB: The shared module never changes.
    const RECORDS_EXTERNAL_MEMORY_SIZE: bool = true;

    fn external_memory_size(&self) -> usize {
        // NB: The compiled module has a copy of the bytes of its own.
        2 * self.shared.bytes.len()
    }

    fn external_memory_size_when_allocated(&self) -> usize {
        // NB: A clone of a module adds nothing to what the modules it shares with have.
        if Arc::strong_count(&self.shared) == 1 {
            self.external_memory_size()
        } else {
            0
        }
    }
}

impl Module {
    /// https://webassembly.github.io/spec/js-api/#construct-a-webassembly-module-object
    pub(crate) fn new(
        module: CompiledModule,
        bytes: Vec<u8>,
        builtin_sets: Vec<UsvString>,
        imported_string_module: Option<UsvString>,
    ) -> Self {
        // 1. Let moduleObject be a new Module.
        // 2. Set moduleObject.[[Module]] to module.
        // 3. Set moduleObject.[[Bytes]] to bytes.
        // 4. Set moduleObject.[[BuiltinSets]] to builtinSetNames.
        // 5. Set moduleObject.[[ImportedStringModule]] to importedStringModule.
        // 6. Return moduleObject.
        Self {
            shared: SharedModule::new(module, bytes),
            builtin_sets,
            imported_string_module,
        }
    }

    // https://webassembly.github.io/spec/js-api/#dom-module-module
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        bytes: BufferSource,
        options: WebAssemblyCompileOptions,
    ) -> WebIdlResult<Self> {
        // 1. Let stableBytes be a copy of the bytes held by the buffer bytes.
        let stable_bytes = stable_bytes_of(bytes);

        // 2. Compile the WebAssembly module stableBytes and store the result as module.
        // 3. If module is error, throw a CompileError exception.
        let module = compile_a_webassembly_module(cx.vm(), cx.realm(), &stable_bytes)?;

        // 4. Let builtinSetNames be options["builtins"].
        let builtin_set_names = options.builtins;

        // 5. Let importedStringModule be options["importedStringConstants"].
        let imported_string_module = options.imported_string_constants;

        // 6. If validating builtins and imported strings for module with builtinSetNames and importedStringModule returns
        //    false, throw a CompileError exception.
        if !validate_builtins_and_imported_strings(
            cx.vm(),
            &module,
            &builtin_set_names,
            imported_string_module.as_ref(),
        ) {
            return Err(throw_webassembly_error(
                cx.vm(),
                cx.realm(),
                WebAssemblyError::Compile,
                "Invalid builtin or imported string",
            )
            .into());
        }

        // 7. Set this.[[Module]] to module.
        // 8. Set this.[[Bytes]] to stableBytes.
        // 9. Set this.[[BuiltinSets]] to builtinSetNames.
        // 10. Set this.[[ImportedStringModule]] to importedStringModule.
        Ok(Self::new(
            module,
            stable_bytes,
            builtin_set_names,
            imported_string_module,
        ))
    }

    pub(crate) fn from_value(value: Value) -> Option<Ref<Self>> {
        implementation_of_value(value)
    }

    pub(crate) fn compiled_module(&self) -> &CompiledModule {
        &self.shared.module
    }

    pub(crate) fn builtin_sets(&self) -> &[UsvString] {
        &self.builtin_sets
    }

    pub(crate) fn imported_string_module(&self) -> Option<&UsvString> {
        self.imported_string_module.as_ref()
    }

    // https://webassembly.github.io/spec/js-api/#dom-module-exports
    pub(crate) fn exports(
        _: &BrandedCallContext<'_>,
        module_object: Ref<Self>,
    ) -> WebIdlResult<Vec<ModuleExportDescriptor>> {
        // 1. Let module be moduleObject.[[Module]].
        // 2. Let exports be « ».
        // 3. For each (name, type) of module_exports(module),
        let exports = module_object
            .shared
            .module
            .exports
            .iter()
            .map(|export| {
                // 3.1. Let kind be the string value of the extern type type.
                let kind = import_export_kind(export.kind);

                // 3.2. Let obj be «[ "name" → name, "kind" → kind ]».
                // 3.3. Append obj to exports.
                ModuleExportDescriptor {
                    name: UsvString::from_utf8(&export.name),
                    kind,
                }
            })
            .collect();

        // 4. Return exports.
        Ok(exports)
    }

    // https://webassembly.github.io/spec/js-api/#dom-module-imports
    pub(crate) fn imports(
        _: &BrandedCallContext<'_>,
        module_object: Ref<Self>,
    ) -> WebIdlResult<Vec<ModuleImportDescriptor>> {
        // 1. Let module be moduleObject.[[Module]].
        let module = &module_object.shared.module;

        // 2. Let builtinSetNames be moduleObject.[[BuiltinSets]].
        let builtin_set_names = &module_object.builtin_sets;

        // 3. Let importedStringModule be moduleObject.[[ImportedStringModule]].
        let imported_string_module = module_object.imported_string_module.as_ref().map(UsvString::to_utf8);

        // 4. Let imports be « ».
        // 5. For each (moduleName, name, type) of module_imports(module),
        let imports = module
            .imports
            .iter()
            .filter_map(|import| {
                // 1. If find a builtin for (moduleName, name, type) and builtinSetNames is not null, then continue.
                if import_refers_to_a_builtin(import, builtin_set_names) {
                    return None;
                }

                // 2. If importedStringModule is not null and moduleName equals importedStringModule, then continue.
                if imported_string_module.as_ref() == Some(&import.module) {
                    return None;
                }

                // 3. Let kind be the string value of the extern type type.
                let kind = import_export_kind(kind_of_import(&import.description));

                // 4. Let obj be «[ "module" → moduleName, "name" → name, "kind" → kind ]».
                // 5. Append obj to imports.
                Some(ModuleImportDescriptor {
                    module: UsvString::from_utf8(&import.module),
                    name: UsvString::from_utf8(&import.name),
                    kind,
                })
            })
            .collect();

        // 6. Return imports.
        Ok(imports)
    }

    // https://webassembly.github.io/threads/js-api/index.html#dom-module-customsections
    pub(crate) fn custom_sections<'vm>(
        cx: &BrandedCallContext<'vm>,
        module_object: Ref<Self>,
        section_name: Utf16String,
    ) -> WebIdlResult<MarkedVec<'vm, Gc<ArrayBuffer>>> {
        // 1. Let bytes be moduleObject.[[Bytes]].
        // 2. Let customSections be « ».
        let module = &module_object.shared.module;
        let custom_sections = MarkedVec::new(cx.vm());

        // 3. For each custom section customSection of bytes, interpreted according to the module grammar,
        for section in &module.custom_sections {
            if Utf16String::from_utf8(&section.name) != section_name {
                continue;
            }
            // 3.3.1. Append a new ArrayBuffer containing a copy of the bytes in bytes for the range matched by this customsec production to customSections.
            let contents = &module.bytes[section.contents.start as usize..section.contents.end as usize];
            custom_sections.push(ArrayBuffer::create_from_bytes(
                cx.vm(),
                cx.realm(),
                contents,
                ArrayBufferShared::No,
            ));
        }

        // 4. Return customSections.
        Ok(custom_sections)
    }
}

impl Serializable for Module {
    // https://webassembly.github.io/spec/web-api/#ref-for-serialization-steps
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. If forStorage is true, throw a "DataCloneError" DOMException.
        if for_storage {
            return Err(Exception::Dom(
                "DataCloneError",
                Utf16String::from_utf8("WebAssembly Module instances may not be serialized for storage"),
            ));
        }

        // 2. Set serialized.[[Bytes]] to the sub-serialization of value.[[Bytes]].
        serialized.write_bytes(&self.shared.bytes);

        // 3. Set serialized.[[AgentCluster]] to the current Realm’s corresponding agent cluster.
        serialized.write_optional_u64(current_agent_cluster());

        // AD-HOC: Recompiling needs the options the module was compiled with, or its builtins and imported strings
        //         would turn into ordinary imports.
        serialized.write_u64(self.builtin_sets.len() as u64);
        for builtin_set in &self.builtin_sets {
            serialized.write_utf16_string(builtin_set.as_utf16_string());
        }
        serialized.write_bool(self.imported_string_module.is_some());
        if let Some(imported_string_module) = &self.imported_string_module {
            serialized.write_utf16_string(imported_string_module.as_utf16_string());
        }

        // AD-HOC: An agent of this process that receives the module shares the compiled module, if it still exists,
        //         rather than compiling the bytes again, which takes time, and memory for each agent that a large
        //         module needs a lot of. Other agents compile the bytes.
        serialized.write_u64(self.shared.id());

        Ok(())
    }

    // https://webassembly.github.io/spec/web-api/#ref-for-deserialization-steps
    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Let bytes be the sub-deserialization of serialized.[[Bytes]].
        // 2. Set value.[[Bytes]] to bytes.
        let bytes = serialized.read_borrowed_bytes()?;

        // 3. If targetRealm’s corresponding agent cluster is not serialized.[[AgentCluster]], then throw a "DataCloneError" DOMException.
        let agent_cluster = serialized.read_optional_u64()?;
        if agent_cluster.is_none() || agent_cluster != agent_cluster_of_realm(cx.realm()) {
            return Err(Exception::Dom(
                "DataCloneError",
                Utf16String::from_utf8("Cannot deserialize WebAssembly Module outside its agent cluster"),
            ));
        }

        // AD-HOC: See the serialization steps.
        let builtin_set_count = serialized.read_u64()?;
        let mut builtin_sets = Vec::new();
        for _ in 0..builtin_set_count {
            builtin_sets.push(UsvString::from_utf16_string(&serialized.read_utf16_string()?));
        }
        let imported_string_module = if serialized.read_bool()? {
            Some(UsvString::from_utf16_string(&serialized.read_utf16_string()?))
        } else {
            None
        };

        // AD-HOC: See the serialization steps. Compiling the bytes would give the module that was compiled from the
        //         same bytes. The realm may still not allow it.
        let shared = SharedModule::with_id(serialized.read_u64()?).filter(|shared| *shared.bytes == *bytes);
        if let Some(shared) = shared {
            host_ensure_can_compile_wasm_bytes(cx.vm(), cx.realm())?;
            return Ok(Self {
                shared,
                builtin_sets,
                imported_string_module,
            });
        }

        // 4. Compile a WebAssembly module from bytes and set value.[[Module]] to the result.
        let module = compile_a_webassembly_module(cx.vm(), cx.realm(), bytes)?;
        let bytes = serialized.copy_of_bytes(bytes)?;
        Ok(Self::new(module, bytes, builtin_sets, imported_string_module))
    }
}
