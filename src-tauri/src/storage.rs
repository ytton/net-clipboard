use crate::models::{epoch_ms, is_safe_id, AppSettings, ClipboardItem, ItemKind};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Storage {
    pub data_dir: PathBuf,
    pub images_dir: PathBuf,
    pub thumbs_dir: PathBuf,
    pub texts_dir: PathBuf,
    pub received_dir: PathBuf,
    history_path: PathBuf,
    settings_path: PathBuf,
    inner: Mutex<StorageInner>,
}

struct StorageInner {
    items: Vec<ClipboardItem>,
    settings: AppSettings,
}

impl Storage {
    pub fn new() -> Self {
        let data_dir = resolve_data_dir();
        let images_dir = data_dir.join("images");
        let thumbs_dir = data_dir.join("thumbs");
        let texts_dir = data_dir.join("texts");
        let received_dir = data_dir.join("received");
        let _ = fs::create_dir_all(&images_dir);
        let _ = fs::create_dir_all(&thumbs_dir);
        let _ = fs::create_dir_all(&texts_dir);
        let _ = fs::create_dir_all(&received_dir);

        let history_path = data_dir.join("history.json");
        let settings_path = data_dir.join("settings.json");

        let mut settings = fs::read_to_string(&settings_path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default();

        if settings.device_id.trim().is_empty() {
            settings.device_id = crate::models::random_hex(12);
        }
        if settings.device_name.trim().is_empty() {
            settings.device_name = crate::models::get_computer_name();
        }
        if settings.retention_hours == 0 {
            settings.retention_hours = 168;
        }
        if settings.max_unpinned_items < 10 {
            settings.max_unpinned_items = 100;
        }
        if settings.max_cache_mb < 10 {
            settings.max_cache_mb = 200;
        }
        if settings.hotkey.trim().is_empty() {
            settings.hotkey = "Alt+V".to_string();
        }

        let items = fs::read_to_string(&history_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<ClipboardItem>>(&s).ok())
            .unwrap_or_default();

        let storage = Self {
            data_dir,
            images_dir,
            thumbs_dir,
            texts_dir,
            received_dir,
            history_path,
            settings_path,
            inner: Mutex::new(StorageInner { items, settings }),
        };

        storage.save_settings();
        storage.cleanup_expired();
        storage.cleanup_orphans();
        storage
    }

    pub fn sha256_hex(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let res = hasher.finalize();
        crate::models::hex_encode(&res)
    }

    pub fn settings(&self) -> AppSettings {
        self.inner.lock().unwrap().settings.clone()
    }

    pub fn update_settings<F: FnOnce(&mut AppSettings)>(&self, f: F) -> AppSettings {
        let snap = {
            let mut g = self.inner.lock().unwrap();
            f(&mut g.settings);
            g.settings.clone()
        };
        self.save_settings();
        snap
    }

    pub fn items(&self) -> Vec<ClipboardItem> {
        self.inner.lock().unwrap().items.clone()
    }

    pub fn get_item(&self, id: &str) -> Option<ClipboardItem> {
        self.inner
            .lock()
            .unwrap()
            .items
            .iter()
            .find(|i| i.id == id)
            .cloned()
    }

    pub fn save_settings(&self) {
        let json = {
            let g = self.inner.lock().unwrap();
            serde_json::to_string_pretty(&g.settings).unwrap_or_default()
        };
        if !json.is_empty() {
            let _ = write_atomic(&self.settings_path, json.as_bytes());
        }
    }

    pub fn save_history(&self) {
        let json = {
            let g = self.inner.lock().unwrap();
            serde_json::to_string(&g.items).unwrap_or_default()
        };
        if !json.is_empty() {
            let _ = write_atomic(&self.history_path, json.as_bytes());
        }
    }

    pub fn read_full_text(&self, item: &ClipboardItem) -> String {
        if !item.text_file.is_empty() && is_safe_id(item.text_file.trim_end_matches(".txt")) {
            let p = self.texts_dir.join(&item.text_file);
            if let Ok(s) = fs::read_to_string(p) {
                return s;
            }
        }
        item.text_preview.clone()
    }

    pub fn read_image_bytes(&self, item_id: &str) -> Option<Vec<u8>> {
        if !is_safe_id(item_id) {
            return None;
        }
        let item = self.get_item(item_id)?;
        if item.image_file.is_empty() {
            return None;
        }
        fs::read(self.images_dir.join(&item.image_file)).ok()
    }

    pub fn read_thumb_bytes(&self, item_id: &str) -> Option<Vec<u8>> {
        if !is_safe_id(item_id) {
            return None;
        }
        let item = self.get_item(item_id)?;
        if !item.thumb_file.is_empty() {
            if let Ok(b) = fs::read(self.thumbs_dir.join(&item.thumb_file)) {
                return Some(b);
            }
        }
        if !item.image_file.is_empty() {
            if let Ok(b) = fs::read(self.images_dir.join(&item.image_file)) {
                return Some(b);
            }
        }
        None
    }

    /// Inserts a new item or bumps an existing item with the same kind + hash to the top.
    /// Returns (final_item, is_brand_new).
    pub fn add_or_bump(
        &self,
        mut incoming: ClipboardItem,
        full_text: Option<&str>,
        image_bytes: Option<&[u8]>,
        thumb_bytes: Option<&[u8]>,
    ) -> (ClipboardItem, bool) {
        let (result, is_new) = {
            let mut g = self.inner.lock().unwrap();
            let existing_idx = if !incoming.hash.is_empty() {
                g.items
                    .iter()
                    .position(|it| it.kind == incoming.kind && it.hash == incoming.hash)
            } else {
                None
            };

            if let Some(idx) = existing_idx {
                let mut ex = g.items.remove(idx);
                ex.updated_at = epoch_ms();
                if !incoming.source_app.is_empty() {
                    ex.source_app = incoming.source_app;
                }
                // Upgrade remote metadata -> local copy if we now have local files
                if ex.is_remote && !incoming.is_remote && incoming.kind != ItemKind::Text {
                    ex.origin_device_id = incoming.origin_device_id;
                    ex.origin_device_name = incoming.origin_device_name;
                    ex.is_remote = false;
                    ex.needs_download = false;
                    if !incoming.files.is_empty() {
                        ex.files = incoming.files;
                    }
                }
                g.items.insert(0, ex.clone());
                (ex, false)
            } else {
                if incoming.kind == ItemKind::Text {
                    if let Some(txt) = full_text {
                        if txt.chars().count() > 400 {
                            let fname = format!("{}.txt", incoming.id);
                            if fs::write(self.texts_dir.join(&fname), txt.as_bytes()).is_ok() {
                                incoming.text_file = fname;
                            }
                        } else {
                            incoming.text_preview = txt.to_string();
                        }
                    }
                }

                if let Some(bytes) = image_bytes {
                    if !bytes.is_empty() {
                        let fname = format!("{}.png", incoming.id);
                        if fs::write(self.images_dir.join(&fname), bytes).is_ok() {
                            incoming.image_file = fname;
                            incoming.byte_size = bytes.len() as u64;
                        }
                    }
                }

                if let Some(bytes) = thumb_bytes {
                    if !bytes.is_empty() {
                        let fname = format!("{}.png", incoming.id);
                        if fs::write(self.thumbs_dir.join(&fname), bytes).is_ok() {
                            incoming.thumb_file = fname;
                        }
                    }
                }

                g.items.insert(0, incoming.clone());
                (incoming, true)
            }
        };

        self.cleanup_expired();
        self.save_history();
        (result, is_new)
    }

    pub fn update_item<F: FnOnce(&mut ClipboardItem)>(&self, id: &str, f: F) -> Option<ClipboardItem> {
        let out = {
            let mut g = self.inner.lock().unwrap();
            let it = g.items.iter_mut().find(|x| x.id == id)?;
            f(it);
            it.clone()
        };
        self.save_history();
        Some(out)
    }

    pub fn toggle_pin(&self, id: &str) -> Option<ClipboardItem> {
        self.update_item(id, |it| it.is_pinned = !it.is_pinned)
    }

    pub fn delete_item(&self, id: &str) -> bool {
        let removed = {
            let mut g = self.inner.lock().unwrap();
            if let Some(pos) = g.items.iter().position(|x| x.id == id) {
                Some(g.items.remove(pos))
            } else {
                None
            }
        };
        if let Some(it) = removed {
            self.delete_item_files(&it);
            self.save_history();
            true
        } else {
            false
        }
    }

    pub fn clear_unpinned(&self) -> usize {
        let mut removed = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            let mut kept = Vec::with_capacity(g.items.len());
            for it in g.items.drain(..) {
                if it.is_pinned {
                    kept.push(it);
                } else {
                    removed.push(it);
                }
            }
            g.items = kept;
        }
        let n = removed.len();
        for it in removed {
            self.delete_item_files(&it);
        }
        if n > 0 {
            self.save_history();
        }
        n
    }

    pub fn cleanup_expired(&self) -> usize {
        let mut removed = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            let retention_ms = (g.settings.retention_hours.max(1) as i64) * 3600 * 1000;
            let cutoff = epoch_ms() - retention_ms;
            let max_unpinned = g.settings.max_unpinned_items.max(10);
            let max_bytes = g.settings.max_cache_mb.max(10) * 1024 * 1024;

            // 1. Age expiration (never remove pinned)
            let mut kept = Vec::with_capacity(g.items.len());
            for it in g.items.drain(..) {
                if !it.is_pinned && it.updated_at < cutoff {
                    removed.push(it);
                } else {
                    kept.push(it);
                }
            }

            // 2. Max unpinned count (items are newest-first)
            let mut unpinned_seen = 0usize;
            let mut kept2 = Vec::with_capacity(kept.len());
            for it in kept {
                if it.is_pinned {
                    kept2.push(it);
                } else {
                    unpinned_seen += 1;
                    if unpinned_seen > max_unpinned {
                        removed.push(it);
                    } else {
                        kept2.push(it);
                    }
                }
            }

            // 3. Max disk cache size (evict oldest unpinned blobs)
            let mut used: u64 = kept2.iter().map(|it| self.item_disk_size(it)).sum();
            if used > max_bytes {
                let mut keep_flags = vec![true; kept2.len()];
                for i in (0..kept2.len()).rev() {
                    if used <= max_bytes {
                        break;
                    }
                    if kept2[i].is_pinned {
                        continue;
                    }
                    let sz = self.item_disk_size(&kept2[i]);
                    if sz > 0 {
                        used = used.saturating_sub(sz);
                        keep_flags[i] = false;
                    }
                }
                let mut kept3 = Vec::with_capacity(kept2.len());
                for (it, keep) in kept2.into_iter().zip(keep_flags.into_iter()) {
                    if keep {
                        kept3.push(it);
                    } else {
                        removed.push(it);
                    }
                }
                g.items = kept3;
            } else {
                g.items = kept2;
            }
        }

        let n = removed.len();
        for it in removed {
            self.delete_item_files(&it);
        }
        if n > 0 {
            self.save_history();
        }
        n
    }

    fn item_disk_size(&self, it: &ClipboardItem) -> u64 {
        let mut sum = 0u64;
        if !it.image_file.is_empty() {
            sum += fs::metadata(self.images_dir.join(&it.image_file))
                .map(|m| m.len())
                .unwrap_or(0);
        }
        if !it.thumb_file.is_empty() {
            sum += fs::metadata(self.thumbs_dir.join(&it.thumb_file))
                .map(|m| m.len())
                .unwrap_or(0);
        }
        if !it.text_file.is_empty() {
            sum += fs::metadata(self.texts_dir.join(&it.text_file))
                .map(|m| m.len())
                .unwrap_or(0);
        }
        let recv_dir = self.received_dir.join(&it.id);
        if recv_dir.exists() {
            sum += dir_size(&recv_dir);
        }
        sum
    }

    fn delete_item_files(&self, it: &ClipboardItem) {
        if !it.image_file.is_empty() {
            let _ = fs::remove_file(self.images_dir.join(&it.image_file));
        }
        if !it.thumb_file.is_empty() {
            let _ = fs::remove_file(self.thumbs_dir.join(&it.thumb_file));
        }
        if !it.text_file.is_empty() {
            let _ = fs::remove_file(self.texts_dir.join(&it.text_file));
        }
        if is_safe_id(&it.id) {
            let recv = self.received_dir.join(&it.id);
            if recv.exists() {
                let _ = fs::remove_dir_all(recv);
            }
        }
    }

    fn cleanup_orphans(&self) {
        let (imgs, thumbs, texts, ids): (
            HashSet<String>,
            HashSet<String>,
            HashSet<String>,
            HashSet<String>,
        ) = {
            let g = self.inner.lock().unwrap();
            (
                g.items
                    .iter()
                    .filter(|i| !i.image_file.is_empty())
                    .map(|i| i.image_file.clone())
                    .collect(),
                g.items
                    .iter()
                    .filter(|i| !i.thumb_file.is_empty())
                    .map(|i| i.thumb_file.clone())
                    .collect(),
                g.items
                    .iter()
                    .filter(|i| !i.text_file.is_empty())
                    .map(|i| i.text_file.clone())
                    .collect(),
                g.items.iter().map(|i| i.id.clone()).collect(),
            )
        };

        delete_orphans_in(&self.images_dir, &imgs);
        delete_orphans_in(&self.thumbs_dir, &thumbs);
        delete_orphans_in(&self.texts_dir, &texts);

        if let Ok(entries) = fs::read_dir(&self.received_dir) {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if !ids.contains(&name) {
                    let _ = fs::remove_dir_all(ent.path());
                }
            }
        }
    }

    pub fn disk_usage_bytes(&self) -> u64 {
        dir_size(&self.images_dir)
            + dir_size(&self.thumbs_dir)
            + dir_size(&self.texts_dir)
            + dir_size(&self.received_dir)
    }

    pub fn received_item_dir(&self, item_id: &str) -> PathBuf {
        let p = self.received_dir.join(item_id);
        let _ = fs::create_dir_all(&p);
        p
    }
}

fn resolve_data_dir() -> PathBuf {
    // Prefer portable ./data next to executable when writable, fallback to %LocalAppData%\NetClipboard\data
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("data");
            let test_dir = if candidate.exists() {
                candidate.clone()
            } else if fs::create_dir_all(&candidate).is_ok() {
                candidate.clone()
            } else {
                PathBuf::new()
            };
            if !test_dir.as_os_str().is_empty() {
                let probe = test_dir.join(".write_probe");
                if fs::write(&probe, b"ok").is_ok() {
                    let _ = fs::remove_file(&probe);
                    return test_dir;
                }
            }
        }
    }
    let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    let fallback = PathBuf::from(local).join("NetClipboard").join("data");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
}

fn delete_orphans_in(dir: &Path, keep: &HashSet<String>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if !keep.contains(&name) {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
}

fn dir_size(dir: &Path) -> u64 {
    let mut sum = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            if let Ok(meta) = ent.metadata() {
                if meta.is_file() {
                    sum += meta.len();
                } else if meta.is_dir() {
                    sum += dir_size(&ent.path());
                }
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ItemKind;

    #[test]
    fn cleanup_keeps_pinned_and_prunes_expired_files() {
        let tmp = std::env::temp_dir().join(format!("nclip_test_{}", crate::models::random_hex(6)));
        let _ = fs::remove_dir_all(&tmp);
        let imgs = tmp.join("images");
        let thumbs = tmp.join("thumbs");
        let texts = tmp.join("texts");
        let recv = tmp.join("received");
        fs::create_dir_all(&imgs).unwrap();
        fs::create_dir_all(&thumbs).unwrap();
        fs::create_dir_all(&texts).unwrap();
        fs::create_dir_all(&recv).unwrap();

        let old_ts = epoch_ms() - 48 * 3600 * 1000;
        let fresh_ts = epoch_ms();
        fs::write(imgs.join("old1.png"), b"old-img").unwrap();
        fs::write(imgs.join("pin1.png"), b"pin-img").unwrap();

        let st = Storage {
            history_path: tmp.join("history.json"),
            settings_path: tmp.join("settings.json"),
            data_dir: tmp.clone(),
            images_dir: imgs.clone(),
            thumbs_dir: thumbs,
            texts_dir: texts,
            received_dir: recv,
            inner: Mutex::new(StorageInner {
                items: vec![
                    ClipboardItem {
                        id: "fresh1".into(),
                        kind: ItemKind::Text,
                        hash: "h1".into(),
                        created_at: fresh_ts,
                        updated_at: fresh_ts,
                        is_pinned: false,
                        text_preview: "recent".into(),
                        text_file: String::new(),
                        text_len: 6,
                        is_url: false,
                        image_file: String::new(),
                        thumb_file: String::new(),
                        width: 0,
                        height: 0,
                        byte_size: 6,
                        files: Vec::new(),
                        file_summary: String::new(),
                        total_size: 0,
                        origin_device_id: String::new(),
                        origin_device_name: String::new(),
                        origin_ip: String::new(),
                        origin_port: 0,
                        is_remote: false,
                        needs_download: false,
                        source_app: String::new(),
                    },
                    ClipboardItem {
                        id: "pin1".into(),
                        kind: ItemKind::Image,
                        hash: "h2".into(),
                        created_at: old_ts,
                        updated_at: old_ts,
                        is_pinned: true,
                        text_preview: String::new(),
                        text_file: String::new(),
                        text_len: 0,
                        is_url: false,
                        image_file: "pin1.png".into(),
                        thumb_file: String::new(),
                        width: 10,
                        height: 10,
                        byte_size: 7,
                        files: Vec::new(),
                        file_summary: String::new(),
                        total_size: 7,
                        origin_device_id: String::new(),
                        origin_device_name: String::new(),
                        origin_ip: String::new(),
                        origin_port: 0,
                        is_remote: false,
                        needs_download: false,
                        source_app: String::new(),
                    },
                    ClipboardItem {
                        id: "old1".into(),
                        kind: ItemKind::Image,
                        hash: "h3".into(),
                        created_at: old_ts,
                        updated_at: old_ts,
                        is_pinned: false,
                        text_preview: String::new(),
                        text_file: String::new(),
                        text_len: 0,
                        is_url: false,
                        image_file: "old1.png".into(),
                        thumb_file: String::new(),
                        width: 10,
                        height: 10,
                        byte_size: 7,
                        files: Vec::new(),
                        file_summary: String::new(),
                        total_size: 7,
                        origin_device_id: String::new(),
                        origin_device_name: String::new(),
                        origin_ip: String::new(),
                        origin_port: 0,
                        is_remote: false,
                        needs_download: false,
                        source_app: String::new(),
                    },
                ],
                settings: AppSettings {
                    retention_hours: 24,
                    ..Default::default()
                },
            }),
        };

        let removed = st.cleanup_expired();
        assert_eq!(removed, 1);
        let ids: Vec<String> = st.items().into_iter().map(|i| i.id).collect();
        assert!(ids.contains(&"fresh1".to_string()));
        assert!(ids.contains(&"pin1".to_string()));
        assert!(!ids.contains(&"old1".to_string()));
        assert!(!imgs.join("old1.png").exists());
        assert!(imgs.join("pin1.png").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
