//! Tells the browsers where the native messaging host is (`registerNmHost`
//! in `singletons/NativeMessaging.cpp`): a manifest naming this executable,
//! found through the registry on Windows and in the browsers' folders
//! elsewhere.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The host's name, which the extension connects to.
pub const HOST_NAME: &str = "com.chatterino.chatterino";
/// The Chatterino extension in the Chrome Web Store.
pub const CHROME_EXTENSION_ID: &str = "glknmaideaikkmemifbfkhnomoknepka";
/// The Chatterino add-on for Firefox.
pub const FIREFOX_EXTENSION_ID: &str = "chatterino_native@chatterino.com";

/// Which manifest a browser reads (`BrowserManifestFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Chrome,
    Firefox,
}

/// Where one browser looks for the host.
#[derive(Debug, Clone, Copy)]
pub struct Browser {
    pub name: &'static str,
    pub format: Format,
    /// The manifest's file name in the app's `Misc` folder.
    #[cfg_attr(not(windows), allow(dead_code))]
    file_name: &'static str,
    /// The key under `HKEY_CURRENT_USER` whose default value is the
    /// manifest's path.
    #[cfg_attr(not(windows), allow(dead_code))]
    registry_key: &'static str,
}

/// The browsers registered on Windows, as in C++ plus Helium. Other
/// Chromium browsers that also read Chrome's key are covered by it.
pub const WINDOWS_BROWSERS: &[Browser] = &[
    Browser {
        name: "Chrome",
        format: Format::Chrome,
        file_name: "native-messaging-manifest-chrome.json",
        registry_key: r"Software\Google\Chrome\NativeMessagingHosts\com.chatterino.chatterino",
    },
    Browser {
        name: "Firefox",
        format: Format::Firefox,
        file_name: "native-messaging-manifest-firefox.json",
        registry_key: r"Software\Mozilla\NativeMessagingHosts\com.chatterino.chatterino",
    },
    Browser {
        name: "Edge",
        format: Format::Chrome,
        file_name: "native-messaging-manifest-edge.json",
        registry_key: r"Software\Microsoft\Edge\NativeMessagingHosts\com.chatterino.chatterino",
    },
    // Not in C++. Helium (imput) reads only its own key on Windows: its
    // install mode is company "imput", product "Helium"
    // (`chrome/install_static/chromium_install_modes.h`), and its patch that
    // also reads Chrome's hosts is Linux and macOS only.
    Browser {
        name: "Helium",
        format: Format::Chrome,
        file_name: "native-messaging-manifest-helium.json",
        registry_key: r"Software\imput\Helium\NativeMessagingHosts\com.chatterino.chatterino",
    },
];

/// `buildBaseDocument`.
fn base(exe: &Path) -> serde_json::Map<String, Value> {
    let mut obj = serde_json::Map::new();
    obj.insert("name".into(), json!(HOST_NAME));
    obj.insert(
        "description".into(),
        json!("Browser interaction with chatterino."),
    );
    obj.insert("path".into(), json!(exe.to_string_lossy()));
    obj.insert("type".into(), json!("stdio"));
    obj
}

/// The extra extension IDs from the `additionalExtensionIDs` setting,
/// separated by semicolons.
fn extra_ids(extra: &str) -> impl Iterator<Item = &str> {
    extra.split(';').map(str::trim).filter(|id| !id.is_empty())
}

/// `buildChromeManifest` / `buildFirefoxManifest`.
pub fn build(format: Format, exe: &Path, extra: &str) -> Value {
    let mut obj = base(exe);
    match format {
        Format::Chrome => {
            let origins: Vec<String> = std::iter::once(CHROME_EXTENSION_ID)
                .chain(extra_ids(extra))
                .map(|id| format!("chrome-extension://{id}/"))
                .collect();
            obj.insert("allowed_origins".into(), json!(origins));
        }
        Format::Firefox => {
            let ids: Vec<&str> = std::iter::once(FIREFOX_EXTENSION_ID)
                .chain(extra_ids(extra))
                .collect();
            obj.insert("allowed_extensions".into(), json!(ids));
        }
    }
    Value::Object(obj)
}

/// `writeManifestTo`.
fn write_manifest(path: &Path, manifest: &Value) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(manifest).expect("valid JSON");
    std::fs::write(path, text).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

/// Registers the host with every browser (`registerNmHost`). `misc` is
/// the app's `Misc` folder, where the Windows manifests go; `extra` the
/// `additionalExtensionIDs` setting; `custom` the custom manifest path and
/// format (not Windows). Returns what failed, one line per browser.
pub fn register(
    misc: &Path,
    exe: &Path,
    extra: &str,
    custom: Option<(&str, Format)>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    #[cfg(windows)]
    {
        let _ = custom;
        for browser in WINDOWS_BROWSERS {
            let path = misc.join(browser.file_name);
            let result = write_manifest(&path, &build(browser.format, exe, extra))
                .and_then(|()| set_registry(browser.registry_key, &path));
            if let Err(err) = result {
                errors.push(format!("{}: {err}", browser.name));
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = misc;
        for (name, format, dir) in unix_dirs() {
            let path = dir.join(format!("{HOST_NAME}.json"));
            // Only browsers that are installed (their folder exists).
            if dir.parent().is_some_and(Path::exists)
                && let Err(err) = write_manifest(&path, &build(format, exe, extra))
            {
                errors.push(format!("{name}: {err}"));
            }
        }
        if let Some((path, format)) = custom
            && let Some(path) = parse_custom_path(path)
            && let Err(err) = write_manifest(&path, &build(format, exe, extra))
        {
            errors.push(format!("Custom path: {err}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

#[cfg(windows)]
fn set_registry(key: &str, manifest: &Path) -> Result<(), String> {
    windows_registry::CURRENT_USER
        .create(key)
        .and_then(|k| k.set_string("", manifest.to_string_lossy().as_ref()))
        .map_err(|e| format!("Failed to register native messaging host in {key}: {e}"))
}

/// The browsers' own folders for user-level hosts on Linux and macOS.
#[cfg(not(windows))]
fn unix_dirs() -> Vec<(&'static str, Format, PathBuf)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    if cfg!(target_os = "macos") {
        let support = home.join("Library/Application Support");
        vec![
            (
                "Firefox",
                Format::Firefox,
                support.join("Mozilla/NativeMessagingHosts"),
            ),
            (
                "Chrome",
                Format::Chrome,
                support.join("Google/Chrome/NativeMessagingHosts"),
            ),
        ]
    } else {
        vec![
            (
                "Firefox",
                Format::Firefox,
                home.join(".mozilla/native-messaging-hosts"),
            ),
            (
                "Chrome",
                Format::Chrome,
                home.join(".config/google-chrome/NativeMessagingHosts"),
            ),
        ]
    }
}

/// `parseCustomPath`: `~` and, on Linux, `$XDG_CONFIG_HOME` and
/// `$XDG_DATA_HOME` are expanded; the result must be absolute.
pub fn parse_custom_path(path: &str) -> Option<PathBuf> {
    if path.is_empty() {
        return None;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let mut path = path.to_owned();
    if cfg!(target_os = "linux") {
        let xdg = |var: &str, default: &str| {
            std::env::var(var)
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| format!("{home}/{default}"))
        };
        path = path
            .replace("$XDG_CONFIG_HOME", &xdg("XDG_CONFIG_HOME", ".config"))
            .replace("$XDG_DATA_HOME", &xdg("XDG_DATA_HOME", ".local/share"));
    }
    if let Some(rest) = path.strip_prefix('~') {
        path = format!("{home}{rest}");
    }
    path.starts_with('/').then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_manifest() {
        let m = build(Format::Chrome, Path::new("/app/rusterino"), " abc ; ;def");
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["type"], "stdio");
        assert_eq!(m["path"], "/app/rusterino");
        assert_eq!(
            m["allowed_origins"],
            json!([
                "chrome-extension://glknmaideaikkmemifbfkhnomoknepka/",
                "chrome-extension://abc/",
                "chrome-extension://def/"
            ])
        );
        assert!(m.get("allowed_extensions").is_none());
    }

    #[test]
    fn firefox_manifest() {
        let m = build(Format::Firefox, Path::new("/app/rusterino"), "x@y");
        assert_eq!(
            m["allowed_extensions"],
            json!(["chatterino_native@chatterino.com", "x@y"])
        );
    }

    #[test]
    fn helium_is_registered_with_its_own_key() {
        let helium = WINDOWS_BROWSERS
            .iter()
            .find(|b| b.name == "Helium")
            .unwrap();
        assert_eq!(helium.format, Format::Chrome);
        assert!(helium.registry_key.starts_with(r"Software\imput\Helium\"));
        assert!(helium.registry_key.ends_with(HOST_NAME));
    }

    #[cfg(unix)]
    #[test]
    fn custom_paths() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert_eq!(parse_custom_path(""), None);
        assert_eq!(parse_custom_path("relative/x.json"), None);
        assert_eq!(
            parse_custom_path("~/x.json"),
            Some(PathBuf::from(format!("{home}/x.json")))
        );
        assert_eq!(
            parse_custom_path("/abs/x.json"),
            Some(PathBuf::from("/abs/x.json"))
        );
    }
}
