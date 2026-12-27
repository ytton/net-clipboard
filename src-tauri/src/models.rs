use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: u32 = 1;
pub const UDP_DISCOVERY_PORT: u16 = 45820;
pub const DEFAULT_TCP_PORT: u16 = 45821;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Text,
    Image,
    Video,
    File,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub hash: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub is_pinned: bool,

    // Text
    #[serde(default)]
    pub text_preview: String,
    #[serde(default)]
    pub text_file: String,
    #[serde(default)]
    pub text_len: usize,
    #[serde(default)]
    pub is_url: bool,

    // Image
    #[serde(default)]
    pub image_file: String,
    #[serde(default)]
    pub thumb_file: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub byte_size: u64,

    // Files / Videos
    #[serde(default)]
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub file_summary: String,
    #[serde(default)]
    pub total_size: u64,

    // Origin / LAN sync
    #[serde(default)]
    pub origin_device_id: String,
    #[serde(default)]
    pub origin_device_name: String,
    #[serde(default)]
    pub origin_ip: String,
    #[serde(default)]
    pub origin_port: u16,
    #[serde(default)]
    pub is_remote: bool,
    /// True when remote file/video metadata arrived, but actual file bytes are still on origin peer.
    #[serde(default)]
    pub needs_download: bool,
    #[serde(default)]
    pub source_app: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_retention_hours")]
    pub retention_hours: u32,
    #[serde(default = "default_max_unpinned")]
    pub max_unpinned_items: usize,
    #[serde(default = "default_max_cache_mb")]
    pub max_cache_mb: u64,
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    #[serde(default = "default_theme")]
    pub theme: String, // "auto", "dark", "light"
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub keep_window_open: bool,

    // LAN settings
    #[serde(default = "default_true")]
    pub lan_enabled: bool,
    #[serde(default = "default_true")]
    pub lan_auto_apply: bool,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub group_key: String,
    #[serde(default = "default_max_auto_file_mb")]
    pub lan_auto_file_mb: u64,
    #[serde(default)]
    pub manual_peers: Vec<String>,
    #[serde(default = "default_tcp_port")]
    pub tcp_port: u16,
}

fn default_retention_hours() -> u32 { 168 }
fn default_max_unpinned() -> usize { 100 }
fn default_max_cache_mb() -> u64 { 200 }
fn default_hotkey() -> String { "Alt+V".to_string() }
fn default_theme() -> String { "auto".to_string() }
fn default_true() -> bool { true }
fn default_max_auto_file_mb() -> u64 { 0 }
fn default_tcp_port() -> u16 { DEFAULT_TCP_PORT }

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            retention_hours: default_retention_hours(),
            max_unpinned_items: default_max_unpinned(),
            max_cache_mb: default_max_cache_mb(),
            hotkey: default_hotkey(),
            theme: default_theme(),
            auto_paste: true,
            start_with_windows: false,
            paused: false,
            keep_window_open: false,
            lan_enabled: true,
            lan_auto_apply: true,
            device_id: random_hex(12),
            device_name: get_computer_name(),
            group_key: String::new(),
            lan_auto_file_mb: default_max_auto_file_mb(),
            manual_peers: Vec::new(),
            tcp_port: default_tcp_port(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub device_name: String,
    pub ip: String,
    pub tcp_port: u16,
    pub last_seen: i64,
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStateSnapshot {
    pub items: Vec<ClipboardItem>,
    pub settings: AppSettings,
    pub peers: Vec<PeerInfo>,
    pub local_ips: Vec<String>,
    pub disk_usage_bytes: u64,
    pub hotkey_error: String,
    pub lan_port: u16,
    pub system_dark: bool,
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferProgressEvent {
    pub item_id: String,
    pub file_name: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub status: String, // "downloading" | "done" | "error"
    #[serde(default)]
    pub message: String,
}

pub fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    let _ = getrandom::getrandom(&mut buf);
    hex_encode(&buf)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn get_computer_name() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "Windows-PC".to_string()
}

pub fn is_video_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".mp4", ".mkv", ".mov", ".avi", ".webm", ".wmv", ".flv", ".m4v", ".ts", ".mpg", ".mpeg",
        ".3gp", ".rmvb",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn is_image_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".bmp", ".gif", ".webp", ".tiff", ".tif", ".ico", ".heic", ".avif",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn is_audio_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".mp3", ".wav", ".flac", ".aac", ".m4a", ".ogg", ".opus", ".wma"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub fn is_archive_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".zip", ".rar", ".7z", ".tar", ".gz", ".bz2", ".xz"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub fn is_doc_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".txt", ".md", ".csv", ".json",
        ".xml",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn file_tag(path: &str, is_dir: bool) -> String {
    if is_dir {
        return "文件夹".to_string();
    }
    if is_video_ext(path) {
        return "视频".to_string();
    }
    if is_image_ext(path) {
        return "图片".to_string();
    }
    if is_audio_ext(path) {
        return "音频".to_string();
    }
    if is_archive_ext(path) {
        return "压缩包".to_string();
    }
    if is_doc_ext(path) {
        return "文档".to_string();
    }
    if let Some(pos) = path.rfind('.') {
        let ext = &path[pos + 1..];
        if !ext.is_empty() && ext.len() <= 8 && !ext.contains('\\') && !ext.contains('/') {
            return ext.to_ascii_uppercase();
        }
    }
    "文件".to_string()
}

pub fn looks_like_url(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() > 2048 || t.contains('\n') || t.contains(' ') {
        return false;
    }
    let l = t.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

pub fn make_text_preview(text: &str, max_chars: usize) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "file.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
