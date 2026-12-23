/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// https://developer.chrome.com/docs/extensions/reference/api/userScripts
use super::profile_files::FileLock;
use super::*;

const USER_SCRIPTS_FILE: &str = "user-scripts.json";

pub struct UserScripts {
    file: Option<PathBuf>,
    version: String,
    ownership: ProfileOwnership,
    pub world: Value,
    registrations: Vec<Value>,
    scripts: Vec<ContentScript>,
    matchers: ContentScripts,
}

impl UserScripts {
    pub fn load(
        directory: Option<PathBuf>,
        version: &str,
        ownership: ProfileOwnership,
        files: &dyn ExtensionFileSource,
    ) -> Self {
        let file = directory.map(|path| path.join(USER_SCRIPTS_FILE));
        let mut result = Self {
            file,
            version: version.to_owned(),
            ownership,
            world: json!({}),
            registrations: Vec::new(),
            scripts: Vec::new(),
            matchers: ContentScripts::new([]),
        };
        if let Some(saved) = result
            .file
            .as_deref()
            .and_then(|path| read_saved(path, version, ownership))
        {
            result.restore(saved, files);
        }
        result
    }

    fn restore(&mut self, (scripts, world): SavedScripts, files: &dyn ExtensionFileSource) {
        self.world = json!({});
        self.registrations.clear();
        self.scripts.clear();
        self.rebuild_matchers();
        if let Some(world) = world {
            let Ok(world) = self.configure(&world) else {
                return;
            };
            self.world = world;
        }
        let mut budget = MAX_FILES_LENGTH;
        for object in scripts
            .iter()
            .filter_map(Value::as_object)
            .take(MAX_REGISTERED_CONTENT_SCRIPTS)
        {
            let Ok((registration, script)) = Self::parse(object, files, &mut budget) else {
                continue;
            };
            if self.registrations.iter().any(|entry| entry["id"] == registration["id"]) {
                continue;
            }
            self.registrations.push(registration);
            self.scripts.push(script);
        }
        self.rebuild_matchers();
    }

    /// Locks the file for a change, which then applies to what another browser of the profile saved meanwhile.
    fn lock_and_reread(&mut self, files: &dyn ExtensionFileSource) -> Result<Option<FileLock>, String> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        let lock = profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Create)?;
        if let Some(Some(saved)) = read_version(file, &self.version)
            && (saved.0 != self.registrations || saved.1.as_ref().unwrap_or(&json!({})) != &self.world)
        {
            self.restore(saved, files);
        }
        Ok(Some(lock))
    }

    pub fn forget_other_versions(directory: &Path, version: &str, ownership: ProfileOwnership) {
        read_saved(&directory.join(USER_SCRIPTS_FILE), version, ownership);
    }

    fn configure(&self, value: &Value) -> Result<Value, String> {
        let object = value.as_object().ok_or("Expected a world configuration")?;
        if object.contains_key("worldId") {
            return Err("Named user script worlds are not supported".into());
        }
        let mut world = self.world.clone();
        if let Some(csp) = optional_string(object, "csp")? {
            world["csp"] = json!(csp);
        }
        if let Some(messaging) = optional_bool(object, "messaging")? {
            world["messaging"] = json!(messaging);
        }
        Ok(world)
    }

    fn parse(
        object: &Map<String, Value>,
        files: &dyn ExtensionFileSource,
        budget: &mut u64,
    ) -> Result<(Value, ContentScript), String> {
        let id = id_of(object)?;
        if object.contains_key("worldId") {
            return Err("Named user script worlds are not supported".into());
        }
        let world = optional_string(object, "world")?.unwrap_or("USER_SCRIPT");
        if !matches!(world, "MAIN" | "USER_SCRIPT") {
            return Err("Invalid user script world".into());
        }
        let mut options = Map::new();
        for key in [
            "matches",
            "excludeMatches",
            "includeGlobs",
            "excludeGlobs",
            "js",
            "allFrames",
            "runAt",
        ] {
            if let Some(value) = object.get(key).filter(|v| !v.is_null()) {
                options.insert(key.into(), value.clone());
            }
        }
        if world == "MAIN" {
            options.insert("world".into(), json!(world));
        }
        options.entry("matches").or_insert(json!([]));
        let (script, _) =
            RegisteredContentScripts::content_script_of_options(&options, files, budget, Registrar::UserScripts)?;
        if script.js.is_empty() {
            return Err("A user script needs JavaScript".into());
        }
        if script.entry.matches.is_empty() && script.entry.include_globs.as_ref().is_none_or(Vec::is_empty) {
            return Err("A user script needs matches or includeGlobs".into());
        }
        options.insert("id".into(), json!(id));
        options.insert("world".into(), json!(world));
        options.entry("allFrames").or_insert(json!(false));
        options.entry("runAt").or_insert(json!("document_idle"));
        Ok((Value::Object(options), script))
    }

    fn register(&mut self, argument: &Value, files: &dyn ExtensionFileSource) -> Result<(), String> {
        let objects = RegisteredContentScripts::objects_of(argument)?;
        let _lock = self.lock_and_reread(files)?;
        if objects.len() + self.scripts.len() > MAX_REGISTERED_CONTENT_SCRIPTS {
            return Err("Too many user scripts".into());
        }
        let mut budget = MAX_FILES_LENGTH
            - self
                .scripts
                .iter()
                .flat_map(|s| &s.js)
                .map(|file| counted_length(&file.contents, Registrar::UserScripts))
                .sum::<u64>();
        let mut registrations = self.registrations.clone();
        let mut scripts = Vec::new();
        for object in objects {
            let id = id_of(object)?;
            if registrations.iter().any(|entry| entry["id"] == id) {
                return Err(format!("A user script with ID {id} is already registered"));
            }
            let (registration, script) = Self::parse(object, files, &mut budget)?;
            registrations.push(registration);
            scripts.push(script);
        }
        self.save(&registrations, &self.world)?;
        self.registrations = registrations;
        self.scripts.extend(scripts);
        self.rebuild_matchers();
        Ok(())
    }

    pub fn for_each_file_of_document(
        &self,
        url: &str,
        is_top_level: bool,
        on_file: impl FnMut(ContentScriptInjection, ContentScriptWorld, &ContentScriptFile),
    ) {
        self.matchers
            .for_each_file_of_document(&self.scripts, url, None, None, is_top_level, on_file);
    }

    fn rebuild_matchers(&mut self) {
        self.matchers = ContentScripts::of_user_scripts(self.scripts.iter().map(|script| &script.entry));
    }

    /// Keeps the scripts in the file, unless the browser that owns the profile runs another version of the extension,
    /// whose scripts the file has. The caller holds the lock of the file.
    fn save(&self, registrations: &[Value], world: &Value) -> Result<(), String> {
        let data = json!({"version":self.version,"scripts":registrations,"world":world}).to_string();
        if data.len() as u64 > MAX_SAVED_LENGTH {
            return Err("The user scripts are too long".into());
        }
        if let Some(file) = &self.file
            && (self.ownership == ProfileOwnership::Owner || !matches!(read_version(file, &self.version), Some(None)))
        {
            profile_files::replace(file, data.as_bytes(), MissingDirectory::Create)
                .map_err(|error| format!("Could not save user scripts: {error}"))?;
        }
        Ok(())
    }

    pub fn handle(
        &mut self,
        function: &str,
        arguments: &[Value],
        files: &dyn ExtensionFileSource,
    ) -> Result<String, String> {
        if arguments.len() > 1 {
            return Err("Wrong number of arguments".into());
        }
        let argument = arguments.first().unwrap_or(&Value::Null);
        match function {
            "configureWorld" => {
                let _lock = self.lock_and_reread(files)?;
                let world = self.configure(argument)?;
                self.save(&self.registrations, &world)?;
                self.world = world;
            }
            "register" => self.register(argument, files)?,
            "getScripts" | "unregister" => {
                let ids = RegisteredContentScripts::ids_of(argument)?;
                let selected = |entry: &Value| {
                    ids.as_ref()
                        .is_none_or(|ids| ids.iter().any(|id| entry["id"] == id.as_str()))
                };
                if function == "getScripts" {
                    let entries: Vec<_> = self.registrations.iter().filter(|entry| selected(entry)).collect();
                    return Ok(json!(entries).to_string());
                }
                let _lock = self.lock_and_reread(files)?;
                if let Some(ids) = &ids {
                    for id in ids {
                        if !self.registrations.iter().any(|entry| entry["id"] == id.as_str()) {
                            return Err(format!("No user script has ID {id}"));
                        }
                    }
                }
                let kept: Vec<_> = self
                    .registrations
                    .iter()
                    .filter(|entry| !selected(entry))
                    .cloned()
                    .collect();
                self.save(&kept, &self.world)?;
                let mut retain = self.registrations.iter().map(|entry| !selected(entry));
                self.scripts.retain(|_| retain.next().unwrap());
                self.registrations = kept;
                self.rebuild_matchers();
            }
            _ => return Err(format!("userScripts.{function}() is not supported")),
        }
        Ok("null".into())
    }
}
