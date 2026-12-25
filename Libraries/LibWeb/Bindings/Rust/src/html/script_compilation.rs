/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Compiling the source text of fetched classic scripts and JavaScript modules into the programs that their records are
//! created from, and the cache of compiled scripts of this agent.
//!
//! The script fetching algorithms (fetching.rs) decide where the steps of a ScriptCompilation run: they start one on the
//! main thread, which may find the program in the cache, compile it on the thread pool otherwise, finish it on the main
//! thread, and hand it to the steps that create the script's record (scripts.rs) in a task of the script's global.
//!
//! A ScriptCompilation holds no source code until it finishes, so that the steps before may run on any thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use ak::{Utf16String, Utf16StringUnits};
use libjs_rust::api::{EmbedderCompiledProgram, EmbedderProgram, HintSource, ProgramType, SourceCode};

use crate::bindings::lent_string::LentUtf16String;

const COMPILED_SCRIPT_CACHE_SIZE_LIMIT: usize = 8 * 1024 * 1024;

/// What tells the source text of an entry apart from other text, without keeping the text.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    sha256_digest: [u8; 32],
    length_in_code_units: usize,
    // NB: The same text in another storage width only misses the cache.
    is_wide: bool,
}

impl Fingerprint {
    fn of(source_text: &Utf16String) -> Self {
        let (bytes, is_wide): (&[u8], bool) = match source_text.as_units() {
            Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => (units, false),
            // SAFETY: The code units are plain data, whose bytes the slice covers exactly.
            Utf16StringUnits::Utf16(units) => (
                unsafe { ak::slice_from_raw_parts(units.as_ptr().cast::<u8>(), size_of_val(units)) },
                true,
            ),
        };
        let digest =
            libcrypto_rust::sha_digest(libcrypto_rust::ShaHashKind::Sha256, bytes).expect("SHA-256 digests any input");
        Self {
            sha256_digest: digest.try_into().expect("a SHA-256 digest has 32 bytes"),
            length_in_code_units: source_text.length_in_code_units(),
            is_wide,
        }
    }
}

/// What a compiled script is stored under. The filename, base URL and muted errors of a script belong to one load of it
/// and are not part of its compiled code.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    partition: Vec<u16>,
    url_without_fragment: Vec<u16>,
    is_module: bool,
    line_number_offset: usize,
}

impl CacheKey {
    fn new(
        partition: &Utf16String,
        url_without_fragment: &Utf16String,
        is_module: bool,
        line_number_offset: usize,
    ) -> Self {
        Self {
            partition: partition.to_utf16().into_owned(),
            url_without_fragment: url_without_fragment.to_utf16().into_owned(),
            is_module,
            line_number_offset,
        }
    }
}

struct Entry {
    fingerprint: Fingerprint,
    program: EmbedderCompiledProgram,
    touch_serial: u64,
    /// The source code of the records that the program was linked into.
    linked_source_codes: Vec<Weak<SourceCode>>,
}

impl Entry {
    fn is_linked(&mut self) -> bool {
        self.linked_source_codes.retain(|linked| linked.strong_count() > 0);
        !self.linked_source_codes.is_empty()
    }

    fn release(&self) {
        // NB: Realms that still run the program have no use for keeping the functions they compile from here on.
        self.program.set_retains_compiled_functions(false);
    }
}

struct Hit {
    program: EmbedderCompiledProgram,
    /// A live source code that the program was linked into, whose code a new load shares, if there is one.
    source_code_to_share: Option<Rc<SourceCode>>,
}

/// The compiled scripts of this agent, which a script that loads again links into its own realm instead of being
/// parsed and compiled again. Entries are found after a fetch completed, by the decoded source text the fetch came up
/// with, so they answer nothing that the checks of a fetch decide, and can not stand in for different source text.
/// Entries hold a SHA-256 digest of the text and not the text itself, so that the text goes once LibJS parks it.
///
/// The size limit is for the programs that only the cache keeps alive. A program that a live document runs stays in
/// memory with or without its entry, so it counts for nothing until no document runs it anymore, and an entry that the
/// limit evicts is the one that no document runs and that was used the longest time ago.
#[derive(Default)]
struct CompiledScriptCache {
    entries: HashMap<CacheKey, Entry>,
    next_touch_serial: u64,
}

thread_local! {
    static COMPILED_SCRIPT_CACHE: RefCell<CompiledScriptCache> = RefCell::default();
}

impl CompiledScriptCache {
    fn with<R>(f: impl FnOnce(&mut CompiledScriptCache) -> R) -> R {
        COMPILED_SCRIPT_CACHE.with(|cache| f(&mut cache.borrow_mut()))
    }

    fn next_touch_serial(&mut self) -> u64 {
        self.next_touch_serial += 1;
        self.next_touch_serial
    }

    fn find(&mut self, key: &CacheKey, fingerprint: &Fingerprint) -> Option<Hit> {
        let touch_serial = self.next_touch_serial();
        let entry = self.entries.get_mut(key)?;
        if entry.fingerprint != *fingerprint {
            return None;
        }
        entry.touch_serial = touch_serial;
        // NB: Loads of one script share one text, which LibJS parks for all of them at once.
        let hit = Hit {
            program: entry.program.clone(),
            source_code_to_share: entry.linked_source_codes.iter().find_map(Weak::upgrade),
        };

        // NB: Entries grow as their functions compile, which no store sees.
        self.evict_until_within_limit(Some(key));
        Some(hit)
    }

    /// From here on, the program keeps the functions that get compiled for it. Replaces what the key held before.
    fn store(&mut self, key: CacheKey, fingerprint: Fingerprint, program: &EmbedderCompiledProgram) {
        if let Some(entry) = self.entries.remove(&key) {
            entry.release();
        }

        // NB: Do not pin multi-megabyte bundles in the cache; their top-level code and precompiled IIFE bytecode would
        //     otherwise stay alive even after the page finishes executing them and code flushing runs.
        if program.size_as_compiled() > COMPILED_SCRIPT_CACHE_SIZE_LIMIT {
            return;
        }

        program.set_retains_compiled_functions(true);
        let touch_serial = self.next_touch_serial();
        self.entries.insert(
            key.clone(),
            Entry {
                fingerprint,
                program: program.clone(),
                touch_serial,
                linked_source_codes: Vec::new(),
            },
        );
        self.evict_until_within_limit(Some(&key));
    }

    /// Records a source code that the program of the key was linked into so subsequent loads can share it.
    fn note_linked(&mut self, key: &CacheKey, source_code: &Rc<SourceCode>) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        entry.linked_source_codes.retain(|linked| linked.strong_count() > 0);
        entry.linked_source_codes.push(Rc::downgrade(source_code));
        // NB: The entry was just linked, so it is never the one to go here, however much it has grown.
        self.evict_until_within_limit(Some(key));
    }

    fn clear(&mut self) {
        for entry in self.entries.values() {
            entry.release();
        }
        self.entries.clear();
    }

    /// An entry that is about to be linked, which no record holds the source code of yet, counts as linked.
    fn evict_until_within_limit(&mut self, about_to_be_linked: Option<&CacheKey>) {
        let can_evict = |key: &CacheKey| about_to_be_linked.is_none_or(|about_to_be_linked| key != about_to_be_linked);

        // NB: Programs can grow on another thread meanwhile, so this adds them up again for every eviction.
        let size = |entries: &HashMap<CacheKey, Entry>| -> usize {
            entries
                .iter()
                .filter(|(key, _)| can_evict(key))
                .map(|(_, entry)| entry.program.memory_size())
                .sum()
        };

        while size(&self.entries) > COMPILED_SCRIPT_CACHE_SIZE_LIMIT {
            let mut victim: Option<(CacheKey, bool, u64)> = None;
            for (key, entry) in &mut self.entries {
                if !can_evict(key) {
                    continue;
                }
                let linked = entry.is_linked();
                // NB: Prefer evicting unlinked entries first, then oldest linked entries so total retained bytecode
                //     stays bounded.
                if let Some((_, victim_is_linked, victim_serial)) = &victim {
                    if linked != *victim_is_linked {
                        if linked {
                            continue;
                        }
                    } else if entry.touch_serial >= *victim_serial {
                        continue;
                    }
                }
                victim = Some((key.clone(), linked, entry.touch_serial));
            }
            let Some((victim_key, _, _)) = victim else {
                break;
            };

            let entry = self.entries.remove(&victim_key).expect("the victim is an entry");
            entry.release();
        }
    }
}

/// The compilation of the source text of a fetched script.
pub(crate) struct ScriptCompilation {
    source_filename: Utf16String,
    source_text: Utf16String,
    program_type: ProgramType,
    line_number_offset: usize,
    /// The key that the compiled program is stored under, if the rules of HTTP caching let a cache store the response
    /// that the source text came from.
    cache_key: Option<CacheKey>,
    program: Option<EmbedderProgram>,
    /// The fingerprint of the source text, if it compiled off the main thread and has a cache key.
    fingerprint: Option<Fingerprint>,
    /// What the program came from, once the compilation finished on the main thread.
    source_code: Option<Rc<SourceCode>>,
}

impl ScriptCompilation {
    /// Starts the compilation of the source text of a classic script or a JavaScript module, whose code reports
    /// `source_filename`, and whose lines count from `line_number_offset`. With a cache key, the partition and the URL
    /// without its fragment, a program that the cache of compiled scripts has for the source text finishes the
    /// compilation right away, and otherwise the compiled program goes there before anything runs it. Only the main
    /// thread may call this.
    pub(crate) fn start(
        source_filename: Utf16String,
        source_text: Utf16String,
        program_type: ProgramType,
        line_number_offset: usize,
        cache_key: Option<(Utf16String, Utf16String)>,
    ) -> Box<Self> {
        let cache_key = cache_key.map(|(partition, url_without_fragment)| {
            CacheKey::new(
                &partition,
                &url_without_fragment,
                matches!(program_type, ProgramType::Module),
                line_number_offset,
            )
        });
        let mut compilation = Box::new(Self {
            source_filename,
            source_text,
            program_type,
            line_number_offset,
            cache_key,
            program: None,
            fingerprint: None,
            source_code: None,
        });

        // NB: Text that the cache has no entry for is fingerprinted on the thread pool, beside its compilation.
        if let Some(cache_key) = &compilation.cache_key {
            let hit = CompiledScriptCache::with(|cache| {
                if !cache.entries.contains_key(cache_key) {
                    return None;
                }
                cache.find(cache_key, &Fingerprint::of(&compilation.source_text))
            });
            if let Some(hit) = hit {
                compilation.program = Some(EmbedderProgram::from_compiled(hit.program));
                compilation.finish_with(hit.source_code_to_share);
            }
        }

        compilation
    }

    /// Whether the compilation still has to parse and compile its source text, or found its program in the cache.
    pub(crate) fn needs_compiling(&self) -> bool {
        self.program.is_none()
    }

    pub(crate) fn compile(&mut self) {
        assert!(self.needs_compiling(), "a compilation compiles once");
        let partition_and_fingerprint = self.cache_key.as_ref().map(|key| {
            let partition: Vec<u8> = key.partition.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            (partition, Fingerprint::of(&self.source_text))
        });
        // NB: What the engine learned about a program outlives its entry in the cache, however large it is.
        let hint_source = partition_and_fingerprint
            .as_ref()
            .map(|(partition, fingerprint)| HintSource {
                partition,
                content_fingerprint: &fingerprint.sha256_digest,
            });
        let program = EmbedderProgram::parse_and_compile(
            &self.source_text,
            self.program_type,
            self.line_number_offset,
            hint_source,
        );
        if program.compiled().is_some() {
            self.fingerprint = partition_and_fingerprint.map(|(_, fingerprint)| fingerprint);
        }
        self.program = Some(program);
    }

    /// Finishes a compilation that compiled, storing its program in the cache of compiled scripts if it has a cache
    /// key, unless another load of the script stored it while this one compiled, whose program it then takes. Does
    /// nothing for a compilation that finished already. Only the main thread may call this.
    pub(crate) fn finish(&mut self) {
        if self.source_code.is_some() {
            return;
        }
        let mut source_code_to_share = None;
        if let (Some(cache_key), Some(fingerprint)) = (&self.cache_key, self.fingerprint) {
            let compiled = self
                .program
                .as_ref()
                .and_then(EmbedderProgram::compiled)
                .expect("a fingerprinted compilation compiled");
            // NB: Another load of the script may have stored it while this one compiled.
            let hit = CompiledScriptCache::with(|cache| {
                let hit = cache.find(cache_key, &fingerprint);
                if hit.is_none() {
                    cache.store(cache_key.clone(), fingerprint, compiled);
                }
                hit
            });
            if let Some(hit) = hit {
                self.program = Some(EmbedderProgram::from_compiled(hit.program));
                source_code_to_share = hit.source_code_to_share;
            }
        }
        self.finish_with(source_code_to_share);
    }

    fn finish_with(&mut self, source_code_to_share: Option<Rc<SourceCode>>) {
        let source_filename = core::mem::take(&mut self.source_filename);
        let source_text = core::mem::take(&mut self.source_text);
        let source_code = match source_code_to_share {
            Some(other) => SourceCode::create_sharing_code(source_filename, &other),
            None => SourceCode::create(source_filename, source_text),
        };
        // NB: The record that is created from the compilation holds the source code, and so does every function of it.
        if let Some(cache_key) = &self.cache_key
            && self
                .program
                .as_ref()
                .is_some_and(|program| program.compiled().is_some())
        {
            CompiledScriptCache::with(|cache| cache.note_linked(cache_key, &source_code));
        }
        self.source_code = Some(source_code);
    }

    /// The program and the source code it came from, once the compilation finished.
    pub(crate) fn into_program(self) -> (EmbedderProgram, Rc<SourceCode>) {
        (
            self.program.expect("a finished compilation has a program"),
            self.source_code.expect("a finished compilation has source code"),
        )
    }
}

/// Parses the source text of a compilation that needs compiling, compiles it if it has no syntax errors, and
/// fingerprints it if the compilation has a cache key. Any thread may call this.
///
/// # Safety
///
/// `compilation` must be a live compilation that needs compiling, which no other thread uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_compilation_compile(compilation: *mut ScriptCompilation) {
    assert!(!compilation.is_null(), "C++ passes a compilation");
    // SAFETY: The caller passes a live compilation.
    unsafe { &mut *compilation }.compile();
}

/// Destroys a compilation that the caller owns, on the main thread, or on any thread if it did not finish.
///
/// # Safety
///
/// `compilation` must be null or a live compilation, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_compilation_destroy(compilation: *mut ScriptCompilation) {
    if !compilation.is_null() {
        // SAFETY: The caller gives up a live compilation, which is boxed.
        drop(unsafe { Box::from_raw(compilation) });
    }
}

/// Whether the cache of compiled scripts has an entry for the key. Lends both strings.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_compiled_script_cache_contains(
    partition: LentUtf16String,
    url_without_fragment: LentUtf16String,
    is_module: bool,
    line_number_offset: usize,
) -> bool {
    let key = CacheKey::new(
        &partition.to_utf16_string(),
        &url_without_fragment.to_utf16_string(),
        is_module,
        line_number_offset,
    );
    CompiledScriptCache::with(|cache| cache.entries.contains_key(&key))
}

/// Forgets every entry of the cache of compiled scripts.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_compiled_script_cache_clear() {
    CompiledScriptCache::with(CompiledScriptCache::clear);
}
