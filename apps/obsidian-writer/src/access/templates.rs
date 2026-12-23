//! Read only the known settings in the private replica. Never expose their
//! contents or interpret a template, a regex, or a setting as a glob.
use cap_std::fs::Dir;
use obsidian_edits::Result;
use obsidian_fs::{open_child, open_file, open_root, open_settings, visible_path};
use serde::Deserialize;
use std::{
    io::{self, Read},
    path::Path,
};

const INVALID: &str = "Cannot verify template exclusions. Check synced settings before editing";

#[derive(Default)]
pub(super) struct Templates {
    folders: Vec<String>,
    files: Vec<String>,
    pub core: bool,
    pub daily: bool,
    pub templater: bool,
}

#[derive(Deserialize)]
struct Core {
    #[serde(default)]
    folder: String,
}
#[derive(Deserialize)]
struct Rule {
    #[serde(default)]
    template: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Hotkey {
    Legacy(String),
    Entry { template: String },
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Templater {
    templates_folder: String,
    user_scripts_folder: String,
    folder_templates: Vec<Rule>,
    file_templates: Vec<Rule>,
    startup_templates: Vec<String>,
    enabled_templates_hotkeys: Vec<Hotkey>,
}

// Only absence means unconfigured. Symlinks, malformed JSON and oversized
// files fail closed, including dangling links at intermediate directories.
fn exists(dir: &Dir, name: &str) -> Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(INVALID),
    }
}

fn settings<T: serde::de::DeserializeOwned>(dir: &Dir, name: &str) -> Result<Option<T>> {
    if !exists(dir, name)? {
        return Ok(None);
    }
    let (file, _) = open_file(dir, name).map_err(|_| INVALID)?;
    let mut data = String::new();
    file.take(262145)
        .read_to_string(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() > 262144
        || !data
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('{')
    {
        return Err(INVALID);
    }
    serde_json::from_str(data.trim_start_matches('\u{feff}'))
        .map(Some)
        .map_err(|_| INVALID)
}

impl Templates {
    pub fn load(root: &Path) -> Result<Self> {
        let mut result = Self::default();
        let root = open_root(root).map_err(|_| INVALID)?;
        if !exists(&root, ".obsidian")? {
            return Ok(result);
        }
        let dir = open_settings(&root).map_err(|_| INVALID)?;
        if let Some(core) = settings::<Core>(&dir, "templates.json")? {
            result.core = true;
            result.folder(&core.folder)?;
        }
        if let Some(daily) = settings::<Rule>(&dir, "daily-notes.json")? {
            result.daily = true;
            result.file(&daily.template)?;
        }
        let mut plugin = dir;
        for name in ["plugins", "templater-obsidian"] {
            if !exists(&plugin, name)? {
                return Ok(result);
            }
            plugin = open_child(&plugin, name).map_err(|_| INVALID)?;
        }
        if let Some(t) = settings::<Templater>(&plugin, "data.json")? {
            result.templater = true;
            result.folder(&t.templates_folder)?;
            result.folder(&t.user_scripts_folder)?;
            for rule in t.folder_templates.iter().chain(&t.file_templates) {
                result.file(&rule.template)?;
            }
            for path in t.startup_templates {
                result.file(&path)?;
            }
            for hotkey in t.enabled_templates_hotkeys {
                let (Hotkey::Legacy(path) | Hotkey::Entry { template: path }) = hotkey;
                result.file(&path)?;
            }
        }
        Ok(result)
    }

    fn folder(&mut self, raw: &str) -> Result<()> {
        if !raw.is_empty() {
            let folder = raw.trim_matches('/');
            if !folder.is_empty() && !visible_path(folder) {
                return Err(INVALID);
            }
            self.folders.push(folder.to_lowercase());
        }
        Ok(())
    }

    fn file(&mut self, raw: &str) -> Result<()> {
        if !raw.is_empty() {
            let file = raw.trim_start_matches('/');
            if !visible_path(file) {
                return Err(INVALID);
            }
            let mut file = file.to_lowercase();
            if !file.ends_with(".md") {
                file.push_str(".md");
            }
            self.files.push(file);
        }
        Ok(())
    }

    pub fn excludes(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        self.folders.iter().any(|folder| {
            folder.is_empty()
                || path
                    .strip_prefix(folder)
                    .is_some_and(|s| s.starts_with('/'))
        }) || self
            .files
            .iter()
            .any(|file| path == *file || path.strip_suffix(file).is_some_and(|s| s.ends_with('/')))
    }
}
