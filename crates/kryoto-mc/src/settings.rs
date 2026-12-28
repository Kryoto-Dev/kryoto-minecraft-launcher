//! The launcher's settings: launch defaults every instance starts from, and
//! the look (the same palettes and corners as kryo.to and Kryoto Desktop).

use serde::{Deserialize, Serialize};

use crate::paths::Paths;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// A Java for every instance; `None` uses Mojang's runtime per version.
    pub java_path: Option<String>,
    pub memory_mb: u32,
    pub jvm_args: String,
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    /// What the launcher does once the game is running: "keep", "minimize", "close".
    pub after_launch: String,
    /// Files downloaded at once.
    pub parallel_downloads: u32,
    pub palette: String,
    pub radius: String,
    pub font: String,
    /// Baby mobs walking along the bottom of the window.
    #[serde(alias = "chick")]
    pub mobs: bool,
    /// How many at most.
    pub mob_count: u32,
    /// Leave out the mean ones (baby zombies, piglins, hoglins).
    pub friendly_only: bool,
    pub first_run_done: bool,
    /// How Kryoto connects (kryoto-node docs/CONNECTING.md): "auto" uses the
    /// Kryoto Nodes when GitHub does not answer; "kryoto" (Only Kryoto's
    /// servers) never connects to a player's PC. It replaced `useNodes`: a
    /// launcher with that off reads as "kryoto" (`load`).
    pub connect: String,
    /// The first start asked how Kryoto connects. A launcher from before the
    /// question was given its choice and is never asked (`load`).
    pub connect_chosen: bool,
    /// The https address of a Kryoto Nodes directory; empty uses Kryoto's own.
    pub nodes_directory_url: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            java_path: None,
            memory_mb: default_memory(),
            jvm_args: String::new(),
            width: 854,
            height: 480,
            fullscreen: false,
            after_launch: "keep".into(),
            parallel_downloads: 16,
            palette: "monochrome".into(),
            radius: "pill".into(),
            font: "teletext".into(),
            mobs: true,
            mob_count: 3,
            friendly_only: true,
            first_run_done: false,
            connect: "auto".into(),
            connect_chosen: false,
            nodes_directory_url: String::new(),
        }
    }
}

/// Total memory in MB.
pub fn total_memory_mb() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.total_memory() / (1024 * 1024)
}

/// A quarter of the computer's memory, between 2 and 6 GB: enough for vanilla
/// and a modest mod list without starving the system.
fn default_memory() -> u32 {
    let quarter = total_memory_mb() / 4;
    (quarter.clamp(2048, 6144) / 512 * 512) as u32
}

pub fn load(paths: &Paths) -> Settings {
    std::fs::read(paths.settings()).ok().and_then(|b| from_saved(&b)).unwrap_or_default()
}

/// Saved settings, with a file from before "How Kryoto connects" given its
/// choice: Only Kryoto's servers when its Kryoto Nodes switch (`useNodes`) was
/// off, Automatic otherwise, and not asked on a start (owner: no pop-ups for
/// existing players).
fn from_saved(bytes: &[u8]) -> Option<Settings> {
    let saved: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let mut settings: Settings = serde_json::from_value(saved.clone()).ok()?;
    if saved.get("connect").is_none() {
        let nodes_off = saved.get("useNodes").and_then(serde_json::Value::as_bool) == Some(false);
        settings.connect = if nodes_off { "kryoto" } else { "auto" }.into();
        settings.connect_chosen = true;
    }
    if settings.connect != "kryoto" {
        settings.connect = "auto".into();
    }
    Some(settings)
}

pub fn save(paths: &Paths, settings: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(&paths.root).map_err(|e| e.to_string())?;
    let tmp = paths.settings().with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, paths.settings()).map_err(|e| format!("Couldn't save settings: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_launcher_asks_and_starts_on_automatic() {
        let s = Settings::default();
        assert_eq!((s.connect.as_str(), s.connect_chosen), ("auto", false));
    }

    #[test]
    fn a_launcher_from_before_keeps_its_choice_and_is_not_asked() {
        let s = from_saved(br#"{"memoryMb":4096,"useNodes":true}"#).unwrap();
        assert_eq!((s.connect.as_str(), s.connect_chosen, s.memory_mb), ("auto", true, 4096));
        let s = from_saved(br#"{"firstRunDone":true}"#).unwrap();
        assert_eq!((s.connect.as_str(), s.connect_chosen), ("auto", true));
        // Its Kryoto Nodes switch was off: Only Kryoto's servers.
        let s = from_saved(br#"{"useNodes":false}"#).unwrap();
        assert_eq!((s.connect.as_str(), s.connect_chosen), ("kryoto", true));
    }

    #[test]
    fn a_saved_choice_is_read_as_it_is() {
        let s = from_saved(br#"{"connect":"kryoto","connectChosen":true,"useNodes":true}"#).unwrap();
        assert_eq!((s.connect.as_str(), s.connect_chosen), ("kryoto", true));
        let s = from_saved(br#"{"connect":"auto","connectChosen":false}"#).unwrap();
        assert_eq!((s.connect.as_str(), s.connect_chosen), ("auto", false));
        // Junk is Automatic.
        let s = from_saved(br#"{"connect":"nodes","connectChosen":true}"#).unwrap();
        assert_eq!(s.connect, "auto");
        // A round trip keeps it.
        let back = from_saved(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!((back.connect.as_str(), back.connect_chosen), ("auto", true));
    }
}
