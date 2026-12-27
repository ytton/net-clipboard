mod lan;
mod models;
mod storage;
mod win_clip;

use lan::{LanCallbacks, LanManager};
use models::{
    epoch_ms, is_safe_id, make_text_preview, looks_like_url, AppSettings, AppStateSnapshot,
    ClipboardItem, ItemKind, PeerInfo, TransferProgressEvent,
};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use storage::Storage;
use tauri::http::{header, Response, StatusCode};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow};
use win_clip::CapturedClipboard;

struct AppContext {
    storage: Arc<Storage>,
    lan: Arc<LanManager>,
    hotkey_error: Mutex<String>,
}

fn build_snapshot(ctx: &AppContext) -> AppStateSnapshot {
    AppStateSnapshot {
        items: ctx.storage.items(),
        settings: ctx.storage.settings(),
        peers: ctx.lan.list_peers(),
        local_ips: lan::local_ip_strings(),
        disk_usage_bytes: ctx.storage.disk_usage_bytes(),
        hotkey_error: ctx.hotkey_error.lock().unwrap().clone(),
        lan_port: ctx.lan.tcp_port(),
        system_dark: win_clip::is_system_dark_mode(),
        is_admin: win_clip::is_elevated(),
    }
}

fn emit_items(app: &AppHandle, storage: &Storage) {
    let _ = app.emit("items-updated", storage.items());
    let _ = app.emit("disk-usage", storage.disk_usage_bytes());
}

fn resolve_is_dark(settings: &AppSettings) -> bool {
    match settings.theme.as_str() {
        "dark" => true,
        "light" => false,
        _ => win_clip::is_system_dark_mode(),
    }
}

fn apply_native_window_chrome(win: &WebviewWindow, is_dark: bool) {
    if let Ok(hwnd) = win.hwnd() {
        win_clip::apply_window_style(hwnd.0 as _, is_dark);
    }
}

fn position_window_near_cursor(win: &WebviewWindow) {
    let (cx, cy) = win_clip::cursor_pos();
    let win_size = win
        .outer_size()
        .unwrap_or(tauri::PhysicalSize::new(396, 580));
    let w = win_size.width as i32;
    let h = win_size.height as i32;

    // Pick the monitor containing the cursor
    let monitors = win.available_monitors().unwrap_or_default();
    let mut target_pos = PhysicalPosition::new(cx + 12, cy + 12);
    for m in monitors {
        let mp = m.position();
        let ms = m.size();
        let left = mp.x;
        let top = mp.y;
        let right = mp.x + ms.width as i32;
        let bottom = mp.y + ms.height as i32;
        if cx >= left && cx < right && cy >= top && cy < bottom {
            let mut x = cx + 10;
            let mut y = cy + 10;
            if x + w > right - 8 {
                x = cx - w - 10;
            }
            if y + h > bottom - 48 {
                y = bottom - h - 48;
            }
            if x < left + 8 {
                x = left + 8;
            }
            if y < top + 8 {
                y = top + 8;
            }
            target_pos = PhysicalPosition::new(x, y);
            break;
        }
    }
    let _ = win.set_position(target_pos);
}

fn toggle_popup(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let visible = win.is_visible().unwrap_or(false);
        if visible {
            let _ = win.hide();
        } else {
            win_clip::capture_foreground_hwnd();
            position_window_near_cursor(&win);
            let ctx = app.state::<Arc<AppContext>>();
            apply_native_window_chrome(&win, resolve_is_dark(&ctx.storage.settings()));
            let _ = win.show();
            let _ = win.set_focus();
            let _ = app.emit("window-shown", ());
        }
    }
}

fn show_popup(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        win_clip::capture_foreground_hwnd();
        if !win.is_visible().unwrap_or(false) {
            position_window_near_cursor(&win);
        }
        let ctx = app.state::<Arc<AppContext>>();
        apply_native_window_chrome(&win, resolve_is_dark(&ctx.storage.settings()));
        let _ = win.show();
        let _ = win.set_focus();
        let _ = app.emit("window-shown", ());
    }
}

#[tauri::command]
fn get_state(state: tauri::State<Arc<AppContext>>) -> AppStateSnapshot {
    build_snapshot(&state)
}

#[tauri::command]
fn get_item_full_text(state: tauri::State<Arc<AppContext>>, id: String) -> Result<String, String> {
    let item = state.storage.get_item(&id).ok_or("记录不存在")?;
    Ok(state.storage.read_full_text(&item))
}

#[tauri::command]
async fn apply_item(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppContext>>,
    id: String,
    paste: bool,
) -> Result<ClipboardItem, String> {
    let ctx = Arc::clone(&*state);
    let mut item = ctx.storage.get_item(&id).ok_or("记录不存在")?;

    // Download remote file/video first if needed (off the main thread)
    if item.needs_download {
        let lan = Arc::clone(&ctx.lan);
        let dl_id = id.clone();
        item = tauri::async_runtime::spawn_blocking(move || lan.download_remote_files(dl_id))
            .await
            .map_err(|e| e.to_string())??;
        emit_items(&app, &ctx.storage);
    }

    match item.kind {
        ItemKind::Text => {
            let full = ctx.storage.read_full_text(&item);
            win_clip::set_clipboard_text(&full)?;
        }
        ItemKind::Image => {
            if !item.image_file.is_empty() {
                let bytes = ctx
                    .storage
                    .read_image_bytes(&item.id)
                    .ok_or("图片缓存已丢失")?;
                win_clip::set_clipboard_png(&bytes)?;
            } else if !item.files.is_empty() {
                let paths: Vec<String> = item.files.iter().map(|f| f.path.clone()).collect();
                win_clip::set_clipboard_files(&paths)?;
            } else {
                return Err("图片数据不可用".to_string());
            }
        }
        ItemKind::Video | ItemKind::File => {
            let paths: Vec<String> = item
                .files
                .iter()
                .map(|f| f.path.clone())
                .filter(|p| Path::new(p).exists())
                .collect();
            if paths.is_empty() {
                return Err("本地文件已不存在，可能已被移动或删除".to_string());
            }
            win_clip::set_clipboard_files(&paths)?;
        }
    }

    let settings = ctx.storage.settings();
    if paste && !settings.keep_window_open {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
        win_clip::restore_foreground_and_paste(settings.auto_paste);
    }
    Ok(item)
}

#[tauri::command]
async fn download_item(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppContext>>,
    id: String,
) -> Result<ClipboardItem, String> {
    let lan = Arc::clone(&state.lan);
    let storage = Arc::clone(&state.storage);
    let app_clone = app.clone();
    let updated = tauri::async_runtime::spawn_blocking(move || lan.download_remote_files(id))
        .await
        .map_err(|e| e.to_string())??;
    emit_items(&app_clone, &storage);
    Ok(updated)
}

#[tauri::command]
fn toggle_pin(
    app: AppHandle,
    state: tauri::State<Arc<AppContext>>,
    id: String,
) -> Result<ClipboardItem, String> {
    let updated = state.storage.toggle_pin(&id).ok_or("记录不存在")?;
    emit_items(&app, &state.storage);
    Ok(updated)
}

#[tauri::command]
fn delete_item(
    app: AppHandle,
    state: tauri::State<Arc<AppContext>>,
    id: String,
) -> Result<(), String> {
    state.storage.delete_item(&id);
    emit_items(&app, &state.storage);
    Ok(())
}

#[tauri::command]
fn clear_unpinned(app: AppHandle, state: tauri::State<Arc<AppContext>>) -> usize {
    let n = state.storage.clear_unpinned();
    emit_items(&app, &state.storage);
    n
}

#[tauri::command]
fn cleanup_now(app: AppHandle, state: tauri::State<Arc<AppContext>>) -> usize {
    let n = state.storage.cleanup_expired();
    emit_items(&app, &state.storage);
    n
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: tauri::State<Arc<AppContext>>,
    patch: AppSettings,
) -> Result<AppStateSnapshot, String> {
    let prev = state.storage.settings();

    let updated = state.storage.update_settings(|s| {
        s.retention_hours = patch.retention_hours.max(1);
        s.max_unpinned_items = patch.max_unpinned_items.max(10);
        s.max_cache_mb = patch.max_cache_mb.max(10);
        s.hotkey = if patch.hotkey.trim().is_empty() {
            "Alt+V".to_string()
        } else {
            patch.hotkey.trim().to_string()
        };
        s.theme = patch.theme.clone();
        s.auto_paste = patch.auto_paste;
        s.start_with_windows = patch.start_with_windows;
        s.paused = patch.paused;
        s.keep_window_open = patch.keep_window_open;
        s.lan_enabled = patch.lan_enabled;
        s.lan_auto_apply = patch.lan_auto_apply;
        s.device_name = if patch.device_name.trim().is_empty() {
            models::get_computer_name()
        } else {
            patch.device_name.trim().chars().take(32).collect()
        };
        s.group_key = patch.group_key.trim().to_string();
        s.lan_auto_file_mb = patch.lan_auto_file_mb;
        s.manual_peers = patch.manual_peers.clone();
    });

    win_clip::set_paused(updated.paused);

    if prev.hotkey != updated.hotkey {
        win_clip::rebind_hotkey(&updated.hotkey);
        if let Some(tray) = app.tray_by_id("main-tray") {
            let _ = tray.set_tooltip(Some(format!("局域网剪贴板 ({})", updated.hotkey)));
        }
    }
    if prev.start_with_windows != updated.start_with_windows {
        let _ = win_clip::set_startup_enabled(updated.start_with_windows);
    }
    if prev.theme != updated.theme {
        if let Some(win) = app.get_webview_window("main") {
            apply_native_window_chrome(&win, resolve_is_dark(&updated));
        }
    }
    state.lan.seed_manual_peers();
    state.storage.cleanup_expired();
    emit_items(&app, &state.storage);

    Ok(build_snapshot(&state))
}

#[tauri::command]
fn add_manual_peer(
    state: tauri::State<Arc<AppContext>>,
    addr: String,
) -> Result<Vec<PeerInfo>, String> {
    let (ip, port) = lan::normalize_manual_peer(&addr)
        .ok_or("IP 格式无效，请输入如 192.168.1.50 或 192.168.1.50:45821")?;
    let formatted = format!("{}:{}", ip, port);
    state.storage.update_settings(|s| {
        if !s.manual_peers.iter().any(|p| p == &formatted) {
            s.manual_peers.push(formatted);
        }
    });
    state.lan.seed_manual_peers();
    state.lan.ping_peer_addr(&ip, port);
    Ok(state.lan.list_peers())
}

#[tauri::command]
fn remove_manual_peer(
    state: tauri::State<Arc<AppContext>>,
    addr: String,
) -> Vec<PeerInfo> {
    let norm = lan::normalize_manual_peer(&addr)
        .map(|(ip, port)| format!("{}:{}", ip, port))
        .unwrap_or(addr);
    state.storage.update_settings(|s| {
        s.manual_peers.retain(|p| {
            let pn = lan::normalize_manual_peer(p)
                .map(|(ip, port)| format!("{}:{}", ip, port))
                .unwrap_or_else(|| p.clone());
            pn != norm
        });
    });
    state.lan.seed_manual_peers();
    state.lan.list_peers()
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("路径为空".to_string());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    if !Path::new(trimmed).exists() {
        return Err("文件或文件夹不存在".to_string());
    }
    Command::new("explorer.exe")
        .arg(trimmed)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn reveal_in_folder(path: String) -> Result<(), String> {
    let p = Path::new(path.trim());
    if !p.exists() {
        return Err("文件不存在".to_string());
    }
    Command::new("explorer.exe")
        .arg(format!("/select,{}", path.trim()))
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_data_folder(state: tauri::State<Arc<AppContext>>) -> Result<(), String> {
    Command::new("explorer.exe")
        .arg(&state.storage.data_dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn hide_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

#[tauri::command]
fn restart_as_admin(app: AppHandle) -> Result<(), String> {
    win_clip::relaunch_as_admin()?;
    win_clip::stop_monitor();
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    win_clip::stop_monitor();
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Single-instance check via Win32 named mutex
    #[cfg(target_os = "windows")]
    let _single_guard = {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let is_relaunch = std::env::args().any(|a| a == "--relaunch");
        let name: Vec<u16> = OsStr::new("Local\\NetClipboardSingleInstanceV1")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let max_tries = if is_relaunch { 30 } else { 1 };
        let mut handle_val = 0isize;
        for attempt in 0..max_tries {
            unsafe {
                let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
                if GetLastError() != ERROR_ALREADY_EXISTS {
                    handle_val = h as isize;
                    break;
                }
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
            if attempt + 1 < max_tries {
                thread::sleep(Duration::from_millis(100));
            }
        }
        if handle_val == 0 {
            return;
        }
        handle_val
    };

    let storage = Arc::new(Storage::new());
    let storage_for_proto = Arc::clone(&storage);
    let storage_for_setup = Arc::clone(&storage);

    tauri::Builder::default()
        .register_uri_scheme_protocol("clipmedia", move |_ctx, req| {
            let uri = req.uri().path().to_string();
            let trimmed = uri.trim_start_matches('/');
            let mut parts = trimmed.split('/');
            let kind = parts.next().unwrap_or("");
            let id_raw = parts.next().unwrap_or("");
            let id = id_raw.trim_end_matches(".png");

            if !is_safe_id(id) {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Vec::new())
                    .unwrap();
            }

            let bytes = match kind {
                "thumb" => storage_for_proto.read_thumb_bytes(id),
                "image" => storage_for_proto.read_image_bytes(id),
                _ => None,
            };

            match bytes {
                Some(b) => Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "image/png")
                    .header(header::CACHE_CONTROL, "max-age=3600")
                    .body(b)
                    .unwrap(),
                None => Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Vec::new())
                    .unwrap(),
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let storage = Arc::clone(&storage_for_setup);
            let settings = storage.settings();
            win_clip::set_paused(settings.paused);

            // Start LAN manager
            let handle_lan_item = handle.clone();
            let storage_lan_item = Arc::clone(&storage);
            let handle_peers = handle.clone();
            let handle_progress = handle.clone();

            let handle_progress_tray = handle.clone();
            let storage_progress_tray = Arc::clone(&storage);
            let lan = LanManager::start(
                Arc::clone(&storage),
                LanCallbacks {
                    on_item_received: Box::new(move |item| {
                        emit_items(&handle_lan_item, &storage_lan_item);
                        let _ = handle_lan_item.emit("remote-item", item);
                    }),
                    on_peers_changed: Box::new(move |peers| {
                        let _ = handle_peers.emit("peers-updated", peers);
                    }),
                    on_transfer_progress: Box::new(move |ev: TransferProgressEvent| {
                        if let Some(tray) = handle_progress_tray.tray_by_id("main-tray") {
                            if ev.status == "downloading" && ev.total_bytes > 0 {
                                let pct = (ev.done_bytes.saturating_mul(100) / ev.total_bytes).min(100);
                                let _ = tray.set_tooltip(Some(format!(
                                    "局域网剪贴板 · 传输 {} ({}%)",
                                    ev.file_name, pct
                                )));
                            } else {
                                let hk = storage_progress_tray.settings().hotkey;
                                let _ = tray.set_tooltip(Some(format!("局域网剪贴板 ({})", hk)));
                            }
                        }
                        let _ = handle_progress.emit("transfer-progress", ev);
                    }),
                },
            );

            let ctx = Arc::new(AppContext {
                storage: Arc::clone(&storage),
                lan: Arc::clone(&lan),
                hotkey_error: Mutex::new(String::new()),
            });
            app.manage(Arc::clone(&ctx));

            // System tray
            let show_i = MenuItem::with_id(app, "show", "打开剪贴板", true, None::<&str>)?;
            let pause_label = if settings.paused {
                "恢复监听"
            } else {
                "暂停监听"
            };
            let pause_i = MenuItem::with_id(app, "pause", pause_label, true, None::<&str>)?;
            let clear_i =
                MenuItem::with_id(app, "clear", "清空未钉住记录", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_i = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &pause_i, &clear_i, &sep, &quit_i])?;

            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            let pause_i_clone = pause_i.clone();
            let ctx_tray = Arc::clone(&ctx);
            TrayIconBuilder::with_id("main-tray")
                .icon(icon)
                .tooltip(format!("局域网剪贴板 ({})", settings.hotkey))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_popup(tray.app_handle());
                    }
                })
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => show_popup(app),
                    "pause" => {
                        let updated = ctx_tray.storage.update_settings(|s| s.paused = !s.paused);
                        win_clip::set_paused(updated.paused);
                        let _ = pause_i_clone.set_text(if updated.paused {
                            "恢复监听"
                        } else {
                            "暂停监听"
                        });
                        let _ = app.emit("settings-updated", updated);
                    }
                    "clear" => {
                        ctx_tray.storage.clear_unpinned();
                        emit_items(app, &ctx_tray.storage);
                    }
                    "quit" => {
                        ctx_tray.lan.stop();
                        win_clip::stop_monitor();
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            // Apply rounded corners & theme to main window
            if let Some(win) = app.get_webview_window("main") {
                apply_native_window_chrome(&win, resolve_is_dark(&settings));
                let win_blur = win.clone();
                let ctx_blur = Arc::clone(&ctx);
                win.on_window_event(move |ev| match ev {
                    tauri::WindowEvent::Focused(false) => {
                        if !ctx_blur.storage.settings().keep_window_open {
                            let _ = win_blur.hide();
                        }
                    }
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = win_blur.hide();
                    }
                    _ => {}
                });
            }

            // Start Win32 clipboard + hotkey monitor
            let handle_clip = handle.clone();
            let ctx_clip = Arc::clone(&ctx);
            let handle_hk = handle.clone();
            let ctx_hk_status = Arc::clone(&ctx);
            let handle_hk_status = handle.clone();

            let handle_render = handle.clone();
            let ctx_render = Arc::clone(&ctx);
            win_clip::start_monitor(
                settings.hotkey.clone(),
                move |captured| {
                    let s = ctx_clip.storage.settings();
                    if s.paused {
                        return;
                    }
                    let now = epoch_ms();
                    let (item, full_text, img_bytes, thumb_bytes) = match captured {
                        CapturedClipboard::Text { text, source_app } => {
                            let hash = Storage::sha256_hex(text.as_bytes());
                            let preview = make_text_preview(&text, 280);
                            let len = text.chars().count();
                            let url = looks_like_url(&text);
                            let it = ClipboardItem {
                                id: models::random_hex(10),
                                kind: ItemKind::Text,
                                hash,
                                created_at: now,
                                updated_at: now,
                                is_pinned: false,
                                text_preview: preview,
                                text_file: String::new(),
                                text_len: len,
                                is_url: url,
                                image_file: String::new(),
                                thumb_file: String::new(),
                                width: 0,
                                height: 0,
                                byte_size: text.len() as u64,
                                files: Vec::new(),
                                file_summary: String::new(),
                                total_size: 0,
                                origin_device_id: s.device_id.clone(),
                                origin_device_name: s.device_name.clone(),
                                origin_ip: String::new(),
                                origin_port: ctx_clip.lan.tcp_port(),
                                is_remote: false,
                                needs_download: false,
                                source_app,
                            };
                            (it, Some(text), None, None)
                        }
                        CapturedClipboard::Image {
                            png_bytes,
                            thumb_bytes,
                            pixel_hash,
                            width,
                            height,
                            source_app,
                        } => {
                            let hash = pixel_hash;
                            let size = png_bytes.len() as u64;
                            let it = ClipboardItem {
                                id: models::random_hex(10),
                                kind: ItemKind::Image,
                                hash,
                                created_at: now,
                                updated_at: now,
                                is_pinned: false,
                                text_preview: String::new(),
                                text_file: String::new(),
                                text_len: 0,
                                is_url: false,
                                image_file: String::new(),
                                thumb_file: String::new(),
                                width,
                                height,
                                byte_size: size,
                                files: Vec::new(),
                                file_summary: format!("{} × {}", width, height),
                                total_size: size,
                                origin_device_id: s.device_id.clone(),
                                origin_device_name: s.device_name.clone(),
                                origin_ip: String::new(),
                                origin_port: ctx_clip.lan.tcp_port(),
                                is_remote: false,
                                needs_download: false,
                                source_app,
                            };
                            (
                                it,
                                None,
                                Some(png_bytes),
                                if thumb_bytes.is_empty() {
                                    None
                                } else {
                                    Some(thumb_bytes)
                                },
                            )
                        }
                        CapturedClipboard::Files {
                            kind,
                            files,
                            total_size,
                            thumb_bytes,
                            source_app,
                        } => {
                            let mut hash_input = String::new();
                            for f in &files {
                                hash_input.push_str(&f.path);
                                hash_input.push('|');
                                hash_input.push_str(&f.size.to_string());
                                hash_input.push('\n');
                            }
                            let hash = Storage::sha256_hex(hash_input.as_bytes());
                            let summary = if files.len() == 1 {
                                files[0].name.clone()
                            } else {
                                format!("{} 等 {} 项", files[0].name, files.len())
                            };
                            let it = ClipboardItem {
                                id: models::random_hex(10),
                                kind,
                                hash,
                                created_at: now,
                                updated_at: now,
                                is_pinned: false,
                                text_preview: String::new(),
                                text_file: String::new(),
                                text_len: 0,
                                is_url: false,
                                image_file: String::new(),
                                thumb_file: String::new(),
                                width: 0,
                                height: 0,
                                byte_size: total_size,
                                files,
                                file_summary: summary,
                                total_size,
                                origin_device_id: s.device_id.clone(),
                                origin_device_name: s.device_name.clone(),
                                origin_ip: String::new(),
                                origin_port: ctx_clip.lan.tcp_port(),
                                is_remote: false,
                                needs_download: false,
                                source_app,
                            };
                            (
                                it,
                                None,
                                None,
                                if thumb_bytes.is_empty() {
                                    None
                                } else {
                                    Some(thumb_bytes)
                                },
                            )
                        }
                    };

                    let (saved, _is_new) = ctx_clip.storage.add_or_bump(
                        item,
                        full_text.as_deref(),
                        img_bytes.as_deref(),
                        thumb_bytes.as_deref(),
                    );
                    emit_items(&handle_clip, &ctx_clip.storage);
                    ctx_clip.lan.broadcast_item(&saved);
                },
                move || {
                    toggle_popup(&handle_hk);
                },
                move |err_msg| {
                    *ctx_hk_status.hotkey_error.lock().unwrap() = err_msg.clone();
                    let _ = handle_hk_status.emit("hotkey-status", err_msg);
                },
                move |item_id| {
                    // Delayed Ctrl+V paste requested by Windows Explorer / WeChat / any app:
                    // stream the remote file RIGHT NOW over encrypted LAN TCP!
                    let updated = ctx_render.lan.download_remote_files(item_id).ok()?;
                    emit_items(&handle_render, &ctx_render.storage);
                    let paths: Vec<String> = updated
                        .files
                        .iter()
                        .map(|f| f.path.clone())
                        .filter(|p| Path::new(p).exists())
                        .collect();
                    if paths.is_empty() {
                        None
                    } else {
                        Some(paths)
                    }
                },
            );

            // Background auto-cleanup timer (every 5 minutes)
            let storage_clean = Arc::clone(&storage);
            let handle_clean = handle.clone();
            thread::spawn(move || loop {
                thread::sleep(Duration::from_secs(300));
                if storage_clean.cleanup_expired() > 0 {
                    emit_items(&handle_clean, &storage_clean);
                }
            });

            // Show window on manual launch unless started with --hidden
            let hidden = std::env::args().any(|a| a == "--hidden");
            if !hidden {
                if let Some(win) = app.get_webview_window("main") {
                    position_window_near_cursor(&win);
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_item_full_text,
            apply_item,
            download_item,
            toggle_pin,
            delete_item,
            clear_unpinned,
            cleanup_now,
            save_settings,
            add_manual_peer,
            remove_manual_peer,
            open_path,
            reveal_in_folder,
            open_data_folder,
            hide_window,
            restart_as_admin,
            quit_app
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
