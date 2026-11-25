use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoItem {
    pub filename: String,
    pub full_path: String,
    pub model_name: String,
    pub costume: String,
    pub size_bytes: u64,
    #[serde(rename = "sizeMB")]
    pub size_mb: String,
    #[serde(default)]
    pub folder_name: String,
    #[serde(default)]
    pub folder_path: String,
    #[serde(default)]
    pub is_encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    #[serde(default)]
    pub studio: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoScanResult {
    pub videos: Vec<VideoItem>,
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn scan_videos(dir_str: &str) -> VideoScanResult {
    scan_videos_multiple(&[dir_str.to_string()])
}

fn collect_videos_in_dir(
    dir: &Path,
    root_folder_name: &str,
    root_dir_str: &str,
    depth: usize,
    seen_paths: &mut std::collections::HashSet<String>,
    valid_videos: &mut Vec<VideoItem>,
) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let file_name_os = entry.file_name();
        let file_name_str = file_name_os.to_string_lossy();
        if file_name_str.starts_with('.') {
            continue;
        }

        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                collect_videos_in_dir(
                    &path,
                    root_folder_name,
                    root_dir_str,
                    depth + 1,
                    seen_paths,
                    valid_videos,
                );
                continue;
            }
        }

        if let Some(ext) = path.extension() {
            let ext_str = ext.to_string_lossy().to_lowercase();
            let is_card = ext_str == "lotuscard";
            if is_card
                || ext_str == "webm"
                || ext_str == "mp4"
                || ext_str == "mov"
                || ext_str == "m4v"
            {
                if let Ok(metadata) = entry.metadata() {
                    let size = metadata.len();
                    if size > 50_000 || (is_card && size > 100) {
                        let full_path = path.to_string_lossy().to_string();
                        if seen_paths.insert(full_path.clone()) {
                            let filename = file_name_str.to_string();
                            let model_raw = path
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| filename.clone());

                            let parts: Vec<&str> = model_raw.split('_').collect();
                            let mut display_name = if parts.len() >= 2 && !parts[1].is_empty() && parts[0].chars().all(|c| c.is_alphanumeric() && (c.is_numeric() || c.is_lowercase())) {
                                parts[1].to_string()
                            } else {
                                model_raw.clone()
                            };
                            let mut costume = if depth > 0 {
                                dir.file_name()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            };
                            let mut card_id = None;
                            let mut studio = String::new();

                            if is_card {
                                if let Ok(header) = crate::lotuscard::read_header(&path) {
                                    if !header.meta.model_name.is_empty() {
                                        display_name = header.meta.model_name;
                                    }
                                    if !header.meta.costume.is_empty() {
                                        costume = header.meta.costume;
                                    }
                                    card_id = Some(header.meta.card_id);
                                    studio = header.meta.studio;
                                }
                            }

                            let size_mb = format!("{:.1}", size as f64 / (1024.0 * 1024.0));

                            valid_videos.push(VideoItem {
                                filename,
                                full_path,
                                model_name: display_name,
                                costume,
                                size_bytes: size,
                                size_mb,
                                folder_name: root_folder_name.to_string(),
                                folder_path: root_dir_str.to_string(),
                                is_encrypted: is_card,
                                card_id,
                                studio,
                            });
                        }
                    }
                }
            }
        }
    }
}

pub fn scan_videos_multiple(dirs: &[String]) -> VideoScanResult {
    let mut valid_videos = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    let mut scanned_folders = Vec::new();

    for dir_str in dirs {
        let dir = Path::new(dir_str);
        if !dir.exists() {
            continue;
        }

        scanned_folders.push(dir_str.clone());

        let folder_name = Path::new(dir_str)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| dir_str.clone());

        collect_videos_in_dir(
            dir,
            &folder_name,
            dir_str,
            0,
            &mut seen_paths,
            &mut valid_videos,
        );
    }

    valid_videos.sort_by(|a, b| a.model_name.cmp(&b.model_name));

    let folder_display = if scanned_folders.is_empty() {
        dirs.first().cloned().unwrap_or_default()
    } else {
        scanned_folders.join(", ")
    };

    VideoScanResult {
        videos: valid_videos,
        folder: folder_display,
        error: if scanned_folders.is_empty() {
            Some("No valid directories found".to_string())
        } else {
            None
        },
    }
}
