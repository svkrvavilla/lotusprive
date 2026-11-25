use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SlotLayout {
    pub left: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CustomPlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub folder_path: String,
    #[serde(default = "default_folder_paths")]
    pub folder_paths: Vec<String>,
    pub scale: f64,
    pub opacity: f64,
    pub floor_snap: bool,
    pub shadow: bool,
    pub auto_advance: bool,
    #[serde(default = "default_download_folder")]
    pub download_folder: String,
    #[serde(default)]
    pub wireguard_conf: String,
    #[serde(default = "default_proxy_mode")]
    pub proxy_mode: String,
    #[serde(default = "default_quality")]
    pub download_quality: String,
    #[serde(default = "default_concurrent")]
    pub max_concurrent: u32,
    #[serde(default)]
    pub show_scrubber: bool,
    #[serde(default)]
    pub chroma_key_enabled: bool,
    #[serde(default = "default_chroma_color")]
    pub chroma_key_color: String,
    #[serde(default = "default_chroma_tolerance")]
    pub chroma_key_tolerance: f64,
    #[serde(default = "default_chroma_smoothness")]
    pub chroma_key_smoothness: f64,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub loop_single: bool,
    #[serde(default)]
    pub dock_snap: bool,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default = "default_volume")]
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub star_ratings: std::collections::HashMap<String, f64>,
    #[serde(default = "default_max_dancers")]
    pub max_dancers: u32,
    #[serde(default)]
    pub allow_duplicate_shows: bool,
    #[serde(default = "default_intermission_delay")]
    pub intermission_delay: u32,
    #[serde(default = "default_show_duration")]
    pub show_duration_limit: u32,
    #[serde(default = "default_show_model_name")]
    pub show_model_name: bool,
    #[serde(default = "default_prevent_upscale")]
    pub prevent_upscale: bool,
    #[serde(default = "default_spatial_theme")]
    pub spatial_theme: String,
    #[serde(default = "default_left_click_action")]
    pub left_click_action: String,
    #[serde(default = "default_zoom_scale")]
    pub zoom_scale: f64,
    #[serde(default)]
    pub hide_others_on_zoom: bool,
    #[serde(default = "default_target_display")]
    pub target_display: usize,
    #[serde(default = "default_stage_overlay")]
    pub stage_overlay: String,
    #[serde(default = "default_custom_theme_bg")]
    pub custom_theme_bg: String,
    #[serde(default = "default_custom_theme_gradient")]
    pub custom_theme_gradient: String,
    #[serde(default)]
    pub custom_theme_use_gradient: bool,
    #[serde(default = "default_custom_theme_accent")]
    pub custom_theme_accent: String,
    #[serde(default = "default_custom_theme_text")]
    pub custom_theme_text: String,
    #[serde(default = "default_glass_translucency")]
    pub glass_translucency: u32,
    #[serde(default)]
    pub slot_layouts: Vec<SlotLayout>,
    #[serde(default)]
    pub custom_playlists: Vec<CustomPlaylist>,
}

fn default_glass_translucency() -> u32 {
    65
}

fn default_left_click_action() -> String {
    "toggleSize".to_string()
}

fn default_zoom_scale() -> f64 {
    1.0
}

fn default_target_display() -> usize {
    0
}

fn default_stage_overlay() -> String {
    "none".to_string()
}

fn default_custom_theme_bg() -> String {
    "#000000".to_string()
}

fn default_custom_theme_gradient() -> String {
    "#b80200".to_string()
}

fn default_custom_theme_accent() -> String {
    "#e0162b".to_string()
}

fn default_custom_theme_text() -> String {
    "#ffffff".to_string()
}

fn default_max_dancers() -> u32 {
    1
}

fn default_intermission_delay() -> u32 {
    0
}

fn default_show_duration() -> u32 {
    0
}

fn default_show_model_name() -> bool {
    true
}

fn default_prevent_upscale() -> bool {
    false
}

fn default_spatial_theme() -> String {
    "obsidian".to_string()
}

fn default_volume() -> f64 {
    1.0
}

pub fn default_download_folder() -> String {
    String::new()
}

pub fn default_folder_paths() -> Vec<String> {
    Vec::new()
}

impl Settings {
    pub fn get_all_folder_paths(&self) -> Vec<String> {
        let mut list: Vec<String> = self
            .folder_paths
            .iter()
            .filter(|p| !p.trim().is_empty())
            .cloned()
            .collect();
        if !self.folder_path.trim().is_empty() && !list.contains(&self.folder_path) {
            list.insert(0, self.folder_path.clone());
        }
        let mut seen = std::collections::HashSet::new();
        list.into_iter().filter(|p| seen.insert(p.clone())).collect()
    }

    pub fn set_folder_paths(&mut self, paths: Vec<String>) {
        if let Some(first) = paths.first() {
            self.folder_path = first.clone();
            self.download_folder = first.clone();
        }
        self.folder_paths = paths;
    }
}

fn default_proxy_mode() -> String {
    "wireguard".to_string()
}

fn default_quality() -> String {
    "1080p".to_string()
}

fn default_concurrent() -> u32 {
    2
}

fn default_chroma_color() -> String {
    "#00FF00".to_string()
}

fn default_chroma_tolerance() -> f64 {
    0.25
}

fn default_chroma_smoothness() -> f64 {
    0.10
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder_path: String::new(),
            folder_paths: default_folder_paths(),
            scale: 1.0,
            opacity: 1.0,
            floor_snap: true,
            shadow: true,
            auto_advance: false,
            download_folder: default_download_folder(),
            wireguard_conf: String::new(),
            proxy_mode: "wireguard".to_string(),
            download_quality: "1080p".to_string(),
            max_concurrent: 2,
            show_scrubber: false,
            chroma_key_enabled: false,
            chroma_key_color: default_chroma_color(),
            chroma_key_tolerance: default_chroma_tolerance(),
            chroma_key_smoothness: default_chroma_smoothness(),
            shuffle: false,
            loop_single: false,
            dock_snap: false,
            favorites: Vec::new(),
            volume: 1.0,
            muted: false,
            star_ratings: std::collections::HashMap::new(),
            max_dancers: 1,
            allow_duplicate_shows: false,
            intermission_delay: 0,
            show_duration_limit: 0,
            show_model_name: true,
            prevent_upscale: false,
            spatial_theme: "obsidian".to_string(),
            left_click_action: default_left_click_action(),
            zoom_scale: default_zoom_scale(),
            hide_others_on_zoom: false,
            target_display: default_target_display(),
            stage_overlay: default_stage_overlay(),
            custom_theme_bg: default_custom_theme_bg(),
            custom_theme_gradient: default_custom_theme_gradient(),
            custom_theme_use_gradient: false,
            custom_theme_accent: default_custom_theme_accent(),
            custom_theme_text: default_custom_theme_text(),
            glass_translucency: default_glass_translucency(),
            slot_layouts: Vec::new(),
            custom_playlists: Vec::new(),
        }
    }
}

pub fn get_app_support_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("LotusPrivé");
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("LotusPrive");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("LotusPrive");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
            return PathBuf::from(xdg).join("LotusPrive");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("LotusPrive");
        }
    }
    PathBuf::from(".")
}

pub fn get_app_cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("LotusPrive");
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local_appdata).join("LotusPrive").join("Cache");
        }
        return std::env::temp_dir().join("LotusPrive").join("Cache");
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
            return PathBuf::from(xdg).join("LotusPrive");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".cache").join("LotusPrive");
        }
    }
    #[cfg(not(target_os = "windows"))]
    PathBuf::from("./.cache")
}

pub fn get_settings_path() -> PathBuf {
    get_app_support_dir().join("settings.json")
}

pub fn load_settings_from_path(path: &Path) -> Result<Settings, String> {
    if path.exists() {
        let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str::<Settings>(&content).map_err(|e| e.to_string())
    } else {
        Err("File not found".into())
    }
}

pub fn load_settings() -> Settings {
    let path = get_settings_path();
    if let Ok(settings) = load_settings_from_path(&path) {
        return settings;
    }
    let default = Settings::default();
    let _ = save_settings(&default);
    default
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Atomically writes settings to disk via unique temporary file + fs::rename.
/// Returns Ok(()) on successful atomic write, or Err(msg) on failure.
pub fn atomic_write_settings_to_path(settings: &Settings, target_path: &Path) -> Result<(), String> {
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {}", e))?;

    let tmp_path = parent.join(format!(
        "settings.tmp.{}.{}.{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));

    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {}", e))?;

    fs::write(&tmp_path, json).map_err(|e| format!("Failed to write temporary file: {}", e))?;

    fs::rename(&tmp_path, target_path).map_err(|e| format!("Failed to rename settings: {}", e))?;

    Ok(())
}

pub fn save_settings(settings: &Settings) -> Result<(), String> {
    atomic_write_settings_to_path(settings, &get_settings_path())
}

struct WriterState {
    pending: Option<Settings>,
    shutdown: bool,
    flushed: bool,
    last_error: Option<String>,
}

pub struct SettingsWriter {
    target_path: PathBuf,
    state: Mutex<WriterState>,
    cvar: Condvar,
}

impl SettingsWriter {
    pub fn new(target_path: PathBuf) -> Arc<Self> {
        let writer = Arc::new(Self {
            target_path,
            state: Mutex::new(WriterState {
                pending: None,
                shutdown: false,
                flushed: true,
                last_error: None,
            }),
            cvar: Condvar::new(),
        });

        let w_clone = Arc::clone(&writer);
        std::thread::Builder::new()
            .name("settings-writer".into())
            .spawn(move || {
                let mut state = w_clone.state.lock().unwrap();
                loop {
                    if state.shutdown {
                        if let Some(s) = state.pending.take() {
                            drop(state);
                            let write_res = atomic_write_settings_to_path(&s, &w_clone.target_path);
                            let mut s_lock = w_clone.state.lock().unwrap();
                            if let Err(e) = write_res {
                                eprintln!("Error during settings shutdown write: {}", e);
                                s_lock.last_error = Some(e);
                                s_lock.flushed = false;
                            } else {
                                s_lock.last_error = None;
                                s_lock.flushed = true;
                            }
                            w_clone.cvar.notify_all();
                            return;
                        }
                        state.flushed = state.last_error.is_none();
                        w_clone.cvar.notify_all();
                        return;
                    }

                    if let Some(s) = state.pending.take() {
                        state.flushed = false;
                        drop(state);

                        // Debounce sleep (50ms) to allow rapid events to coalesce
                        std::thread::sleep(std::time::Duration::from_millis(50));

                        let mut s_lock = w_clone.state.lock().unwrap();
                        let to_write = s_lock.pending.take().unwrap_or(s);
                        drop(s_lock);

                        let write_res = atomic_write_settings_to_path(&to_write, &w_clone.target_path);

                        state = w_clone.state.lock().unwrap();
                        if let Err(e) = write_res {
                            eprintln!("Error saving settings: {}", e);
                            state.last_error = Some(e);
                            state.flushed = false;
                        } else {
                            state.last_error = None;
                            if state.pending.is_none() {
                                state.flushed = true;
                            }
                        }
                        w_clone.cvar.notify_all();
                        continue;
                    }

                    state = w_clone.cvar.wait(state).unwrap();
                }
            })
            .expect("Failed to spawn settings writer thread");

        writer
    }

    pub fn save_async(&self, settings: Settings) {
        let mut state = self.state.lock().unwrap();
        state.pending = Some(settings);
        state.flushed = false;
        state.last_error = None;
        self.cvar.notify_one();
    }

    pub fn shutdown(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        self.cvar.notify_all();
        while !state.flushed && state.last_error.is_none() {
            state = self.cvar.wait(state).unwrap();
        }
        if let Some(ref err) = state.last_error {
            Err(err.clone())
        } else {
            Ok(())
        }
    }
}

static WRITER: OnceLock<Arc<SettingsWriter>> = OnceLock::new();

fn get_writer() -> &'static Arc<SettingsWriter> {
    WRITER.get_or_init(|| SettingsWriter::new(get_settings_path()))
}

/// Thread-safe, non-blocking, race-free settings saver.
/// Updates never drop: new settings always overwrite the pending slot so the latest value survives.
pub fn save_settings_async(settings: Settings) {
    get_writer().save_async(settings);
}

/// Flushes any pending settings synchronously before application exit.
pub fn shutdown_settings_writer() -> Result<(), String> {
    if let Some(writer) = WRITER.get() {
        writer.shutdown()
    } else {
        Ok(())
    }
}
