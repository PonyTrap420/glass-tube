use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output_dir: String,
    pub ytdlp_path: String,
    pub ffmpeg_path: String,
    pub filename_template: String,
    pub concurrent: i32,
    pub playlist_subfolder: bool,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub subtitles: bool,
    pub sub_langs: String,
    pub sponsorblock: bool,
    pub remote_solver: bool,
    pub audio_bitrate: usize,
    pub audio_language: usize,
    pub skip_existing: bool,
    pub open_when_done: bool,
    pub audio: bool,
    pub video_format: usize,
    pub audio_format: usize,
    pub quality: usize,
    pub dark: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("YouTube");
        Self {
            output_dir: dir.to_string_lossy().into_owned(),
            ytdlp_path: String::new(),
            ffmpeg_path: String::new(),
            filename_template: "%(title)s [%(id)s].%(ext)s".into(),
            concurrent: 3,
            playlist_subfolder: true,
            embed_thumbnail: true,
            embed_metadata: true,
            subtitles: false,
            sub_langs: "en.*".into(),
            sponsorblock: false,
            remote_solver: false,
            audio_bitrate: 0,
            audio_language: 0,
            skip_existing: false,
            open_when_done: false,
            audio: false,
            video_format: 0,
            audio_format: 0,
            quality: 0,
            dark: true,
        }
    }
}

fn file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("ytdl-glass").join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(f) = file() else { return };
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(f, json);
        }
    }
}
