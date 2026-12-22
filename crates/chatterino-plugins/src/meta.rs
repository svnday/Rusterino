//! A plugin's `info.json`, and finding the plugins in the Plugins folder.
//!
//! Ported from `controllers/plugins/PluginMeta.cpp`, `PluginPermission.cpp`
//! and `PluginController::loadPlugins` / `tryLoadFromDir`.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// `qmagicenum::enumName(QJsonValue::Type)`.
fn json_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "Undefined",
        Some(Value::Null) => "Null",
        Some(Value::Bool(_)) => "Bool",
        Some(Value::Number(_)) => "Double",
        Some(Value::String(_)) => "String",
        Some(Value::Array(_)) => "Array",
        Some(Value::Object(_)) => "Object",
    }
}

/// `PluginPermission::Type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    FilesystemRead,
    FilesystemWrite,
    Network,
}

impl Permission {
    /// `PluginPermission::toHtml`.
    pub fn describe(self) -> &'static str {
        match self {
            Permission::FilesystemRead => "Read files in its data directory",
            Permission::FilesystemWrite => "Write to or create files in its data directory",
            Permission::Network => "Make requests over the internet to third party websites",
        }
    }

    /// `PluginPermission(QJsonObject)`: the type, case-insensitive.
    fn parse(obj: &serde_json::Map<String, Value>) -> Result<Self, Vec<String>> {
        let mut errors = Vec::new();
        let ty = obj.get("type");
        if !ty.is_some_and(Value::is_string) {
            errors.push(format!(
                "permission type is defined but is not a string (its type is {})",
                json_type(ty)
            ));
        }
        let name = ty.and_then(Value::as_str).unwrap_or_default();
        let parsed = match name.to_ascii_lowercase().as_str() {
            "filesystemread" => Some(Permission::FilesystemRead),
            "filesystemwrite" => Some(Permission::FilesystemWrite),
            "network" => Some(Permission::Network),
            _ => None,
        };
        match parsed {
            Some(p) if errors.is_empty() => Ok(p),
            Some(_) => Err(errors),
            None => {
                errors.push(format!("permission type is an unknown ({name})"));
                Err(errors)
            }
        }
    }
}

/// `PluginMeta`: a plugin's `info.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginMeta {
    pub name: String,
    pub description: String,
    pub authors: Vec<String>,
    pub homepage: String,
    pub license: String,
    /// The semver version as written; `0.0.0` when it doesn't parse.
    pub version: String,
    pub permissions: Vec<Permission>,
    pub tags: Vec<String>,
    pub errors: Vec<String>,
}

impl PluginMeta {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// `PluginMeta(const QJsonObject &)`.
    pub fn parse(obj: &serde_json::Map<String, Value>) -> Self {
        let mut meta = PluginMeta::default();
        let string = |meta: &mut PluginMeta, key: &str, required: bool| -> String {
            let value = obj.get(key);
            match value {
                Some(Value::String(s)) => s.clone(),
                None if !required => String::new(),
                _ => {
                    let defined = if required { "" } else { "defined but is " };
                    meta.errors.push(format!(
                        "{key} is {defined}not a string (its type is {})",
                        json_type(value)
                    ));
                    String::new()
                }
            }
        };
        meta.homepage = string(&mut meta, "homepage", false);
        meta.name = string(&mut meta, "name", true);
        meta.description = string(&mut meta, "description", true);

        match obj.get("authors") {
            Some(Value::Array(authors)) => {
                for (i, author) in authors.iter().enumerate() {
                    match author.as_str() {
                        Some(a) => meta.authors.push(a.to_owned()),
                        None => {
                            meta.errors.push(format!(
                                "authors element #{i} is not a string (it is a {})",
                                json_type(Some(author))
                            ));
                            break;
                        }
                    }
                }
            }
            other => meta.errors.push(format!(
                "authors is not an array (its type is {})",
                json_type(other)
            )),
        }

        meta.license = string(&mut meta, "license", true);

        match obj.get("version") {
            Some(Value::String(v)) => {
                if is_semver(v) {
                    meta.version = v.clone();
                } else {
                    meta.errors
                        .push("unable to parse version (use semver)".to_owned());
                    meta.version = "0.0.0".to_owned();
                }
            }
            other => {
                meta.errors.push(format!(
                    "version is not a string (its type is {})",
                    json_type(other)
                ));
                meta.version = "0.0.0".to_owned();
            }
        }

        if let Some(perms) = obj.get("permissions") {
            let Some(perms) = perms.as_array() else {
                meta.errors.push(format!(
                    "permissions is not an array (its type is {})",
                    json_type(Some(perms))
                ));
                return meta;
            };
            for (i, perm) in perms.iter().enumerate() {
                let Some(perm) = perm.as_object() else {
                    meta.errors.push(format!(
                        "permissions element #{i} is not an object (its type is {})",
                        json_type(Some(perm))
                    ));
                    return meta;
                };
                match Permission::parse(perm) {
                    Ok(p) => meta.permissions.push(p),
                    Err(errors) => {
                        for err in errors {
                            meta.errors.push(format!("permissions element #{i}: {err}"));
                        }
                    }
                }
            }
        }

        if let Some(tags) = obj.get("tags") {
            let Some(tags) = tags.as_array() else {
                meta.errors.push(format!(
                    "tags is not an array (its type is {})",
                    json_type(Some(tags))
                ));
                return meta;
            };
            for (i, tag) in tags.iter().enumerate() {
                match tag.as_str() {
                    Some(t) => meta.tags.push(t.to_owned()),
                    None => {
                        meta.errors.push(format!(
                            "tags element #{i} is not a string (its type is {})",
                            json_type(Some(tag))
                        ));
                        return meta;
                    }
                }
            }
        }
        meta
    }
}

/// `semver::from_string_noexcept`: `MAJOR.MINOR.PATCH`, optionally with a
/// `-prerelease`. C++ takes leading zeros, and of the prereleases only
/// `alpha`, `beta` and `rc`.
fn is_semver(text: &str) -> bool {
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    parts.len() == 3
        && parts.iter().all(numeric)
        && pre.is_none_or(|pre| {
            !pre.is_empty()
                && pre.split('.').all(|id| {
                    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
}

/// A plugin directory with its metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundPlugin {
    /// The directory name, the plugin's id.
    pub id: String,
    pub dir: PathBuf,
    pub meta: PluginMeta,
}

/// Files made by hand on Windows often start with a byte order mark.
pub(crate) fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// `tryLoadFromDir`: a plugin needs `init.lua` and an `info.json` object.
pub(crate) fn read_dir(dir: &Path) -> Option<FoundPlugin> {
    let id = dir.file_name()?.to_string_lossy().into_owned();
    let found = |meta| {
        Some(FoundPlugin {
            id: id.clone(),
            dir: dir.to_owned(),
            meta,
        })
    };
    if !dir.join("init.lua").exists() {
        // What "Extract All" makes of a zip that has a folder in it.
        // Chatterino leaves the user wondering here.
        if let Some(inner) = nested(dir) {
            return found(PluginMeta {
                name: id.clone(),
                version: "0.0.0".to_owned(),
                errors: vec![format!(
                    "init.lua is in the folder {inner} inside this one. Move {inner} up one level."
                )],
                ..PluginMeta::default()
            });
        }
        tracing::warn!("Missing init.lua in plugin directory: {}", dir.display());
        return None;
    }
    let info = dir.join("info.json");
    if !info.exists() {
        tracing::warn!("Missing info.json in plugin directory {}", dir.display());
        return None;
    }
    let info = std::fs::read(info)
        .inspect_err(|err| tracing::warn!("Could not open info.json in {}: {err}", dir.display()))
        .ok()?;
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(without_bom(&info)) else {
        tracing::warn!("info.json root is not an object {}", dir.display());
        return None;
    };
    found(PluginMeta::parse(&obj))
}

/// The folder in `dir` that holds the plugin, if there is exactly one.
fn nested(dir: &Path) -> Option<String> {
    let mut inner = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().join("init.lua").is_file());
    let name = inner.next()?.file_name().to_string_lossy().into_owned();
    inner.next().is_none().then_some(name)
}

/// `loadPlugins`: every plugin directory, sorted by id like the C++
/// `std::map`. Links to directories count, as they do for Qt.
pub fn find_plugins(dir: &Path) -> Vec<FoundPlugin> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut plugins: Vec<FoundPlugin> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter_map(|path| read_dir(&path))
        .collect();
    plugins.sort_by(|a, b| a.id.cmp(&b.id));
    plugins
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(v: Value) -> PluginMeta {
        PluginMeta::parse(v.as_object().unwrap())
    }

    #[test]
    fn valid_meta() {
        let meta = parse(json!({
            "name": "Test", "description": "does things", "authors": ["a", "b"],
            "homepage": "https://example.com", "license": "MIT", "version": "1.2.3-beta.1",
            "permissions": [{"type": "Network"}, {"type": "filesystemread"}],
            "tags": ["x"]
        }));
        assert!(meta.is_valid(), "{:?}", meta.errors);
        assert_eq!(
            meta.permissions,
            [Permission::Network, Permission::FilesystemRead]
        );
        assert_eq!(meta.version, "1.2.3-beta.1");
    }

    #[test]
    fn errors_match_cpp() {
        let meta = parse(json!({"homepage": 1, "authors": ["a", 2], "version": "1.2"}));
        assert_eq!(
            meta.errors,
            [
                "homepage is defined but is not a string (its type is Double)",
                "name is not a string (its type is Undefined)",
                "description is not a string (its type is Undefined)",
                "authors element #1 is not a string (it is a Double)",
                "license is not a string (its type is Undefined)",
                "unable to parse version (use semver)",
            ]
        );
        assert_eq!(meta.version, "0.0.0");
        let meta = parse(json!({
            "name": "n", "description": "d", "authors": [], "license": "l", "version": "0.1.0",
            "permissions": [{"type": "Root"}]
        }));
        assert_eq!(
            meta.errors,
            ["permissions element #0: permission type is an unknown (Root)"]
        );
    }

    const INFO: &str = r#"{"name": "B", "description": "", "authors": [], "license": "",
        "version": "1.0.0"}"#;

    fn plugin(dir: &Path, init: Option<&str>, info: Option<&[u8]>) {
        std::fs::create_dir_all(dir).unwrap();
        if let Some(init) = init {
            std::fs::write(dir.join("init.lua"), init).unwrap();
        }
        if let Some(info) = info {
            std::fs::write(dir.join("info.json"), info).unwrap();
        }
    }

    #[test]
    fn finds_plugin_dirs() {
        let dir = crate::tests::temp_dir("finds");
        plugin(&dir.join("b"), Some(""), Some(br#"{"name": "B"}"#));
        plugin(&dir.join("a"), Some(""), Some(b"[]"));
        plugin(&dir.join("broken"), Some(""), Some(b"{"));
        plugin(&dir.join("c"), None, Some(b"{}"));
        plugin(&dir.join("d"), Some(""), None);
        plugin(&dir.join("Zoë's Plugin"), Some(""), Some(INFO.as_bytes()));
        std::fs::write(dir.join("readme.txt"), "").unwrap();
        let found = find_plugins(&dir);
        let ids: Vec<&str> = found.iter().map(|p| p.id.as_str()).collect();
        // Sorted by bytes, as `QString` compares.
        assert_eq!(ids, ["Zoë's Plugin", "b"]);
        assert!(found[0].meta.is_valid(), "{:?}", found[0].meta.errors);
        assert_eq!(found[0].dir, dir.join("Zoë's Plugin"));
        assert_eq!(found[1].meta.name, "B");
        assert!(!found[1].meta.is_valid());
    }

    /// Notepad's byte order mark and line ends.
    #[test]
    fn reads_files_written_on_windows() {
        let dir = crate::tests::temp_dir("windows-files");
        let info = format!("\u{feff}{}", INFO.replace('\n', "\r\n"));
        plugin(&dir.join("p"), Some(""), Some(info.as_bytes()));
        let found = find_plugins(&dir);
        assert_eq!(found.len(), 1);
        assert!(found[0].meta.is_valid(), "{:?}", found[0].meta.errors);
    }

    #[test]
    fn a_folder_in_a_folder_says_what_to_do() {
        let dir = crate::tests::temp_dir("nested");
        plugin(&dir.join("p/p-main"), Some(""), Some(INFO.as_bytes()));
        let found = find_plugins(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].meta.errors,
            ["init.lua is in the folder p-main inside this one. Move p-main up one level."]
        );
        assert_eq!(found[0].meta.name, "p");
        // Two of them could be anything.
        plugin(&dir.join("p/other"), Some(""), None);
        assert!(find_plugins(&dir).is_empty());
    }

    #[test]
    fn semver() {
        assert!(is_semver("0.0.1"));
        assert!(is_semver("1.2.3-beta.1"));
        assert!(!is_semver("1.0.x"));
        assert!(!is_semver("1.0"));
    }
}
