use crate::models::{
    epoch_ms, is_safe_id, sanitize_filename, ClipboardItem, FileEntry, ItemKind, PeerInfo,
    TransferProgressEvent, DEFAULT_TCP_PORT, PROTOCOL_VERSION, UDP_DISCOVERY_PORT,
};
use crate::storage::Storage;
use crate::win_clip;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const PEER_TIMEOUT_MS: i64 = 16_000;
const MAX_FRAME_LEN: usize = 32 * 1024 * 1024; // 32MB max control/image frame
const DEFAULT_GROUP_SEED: &str = "net-clipboard-lan-default-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiscoveryPacket {
    magic: String,
    ver: u32,
    device_id: String,
    device_name: String,
    tcp_port: u16,
    group_tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
enum LanMessage {
    #[serde(rename = "hello")]
    Hello {
        device_id: String,
        device_name: String,
        tcp_port: u16,
    },
    #[serde(rename = "hello_ack")]
    HelloAck {
        device_id: String,
        device_name: String,
        tcp_port: u16,
    },
    #[serde(rename = "push_item")]
    PushItem {
        item: ClipboardItem,
        #[serde(default)]
        full_text: String,
        #[serde(default)]
        image_b64: String,
        #[serde(default)]
        thumb_b64: String,
    },
    #[serde(rename = "file_req")]
    FileReq {
        item_id: String,
        file_index: usize,
    },
    #[serde(rename = "file_resp")]
    FileResp {
        ok: bool,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        name: String,
        #[serde(default)]
        error: String,
    },
}

pub struct LanCallbacks {
    pub on_item_received: Box<dyn Fn(ClipboardItem) + Send + Sync + 'static>,
    pub on_peers_changed: Box<dyn Fn(Vec<PeerInfo>) + Send + Sync + 'static>,
    pub on_transfer_progress: Box<dyn Fn(TransferProgressEvent) + Send + Sync + 'static>,
}

pub struct LanManager {
    storage: Arc<Storage>,
    peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    tcp_port: Arc<AtomicU16>,
    running: Arc<AtomicBool>,
    callbacks: Arc<LanCallbacks>,
}

impl LanManager {
    pub fn start(storage: Arc<Storage>, callbacks: LanCallbacks) -> Arc<Self> {
        let mgr = Arc::new(Self {
            storage,
            peers: Arc::new(Mutex::new(HashMap::new())),
            tcp_port: Arc::new(AtomicU16::new(DEFAULT_TCP_PORT)),
            running: Arc::new(AtomicBool::new(true)),
            callbacks: Arc::new(callbacks),
        });

        mgr.seed_manual_peers();
        mgr.spawn_tcp_server();
        mgr.spawn_udp_listener();
        mgr.spawn_udp_broadcaster();
        mgr
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn tcp_port(&self) -> u16 {
        self.tcp_port.load(Ordering::Relaxed)
    }

    pub fn list_peers(&self) -> Vec<PeerInfo> {
        let now = epoch_ms();
        let g = self.peers.lock().unwrap();
        let mut list: Vec<PeerInfo> = g
            .values()
            .cloned()
            .map(|mut p| {
                p.online = p.manual || (now - p.last_seen <= PEER_TIMEOUT_MS);
                p
            })
            .collect();
        list.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| a.device_name.cmp(&b.device_name))
        });
        list
    }

    pub fn seed_manual_peers(&self) {
        let s = self.storage.settings();
        let mut g = self.peers.lock().unwrap();
        // Remove stale manual peers no longer in settings
        g.retain(|_, p| {
            if p.manual {
                let addr = format!("{}:{}", p.ip, p.tcp_port);
                s.manual_peers.iter().any(|m| {
                    let norm = normalize_manual_peer(m);
                    norm.map(|(ip, port)| format!("{}:{}", ip, port) == addr)
                        .unwrap_or(false)
                })
            } else {
                true
            }
        });
        for m in &s.manual_peers {
            if let Some((ip, port)) = normalize_manual_peer(m) {
                let key = format!("manual-{}-{}", ip, port);
                g.entry(key.clone()).or_insert_with(|| PeerInfo {
                    device_id: key,
                    device_name: format!("手动 ({})", ip),
                    ip,
                    tcp_port: port,
                    last_seen: epoch_ms(),
                    manual: true,
                    online: true,
                });
            }
        }
    }

    fn upsert_peer(
        &self,
        device_id: String,
        device_name: String,
        ip: String,
        tcp_port: u16,
    ) -> bool {
        let mut changed = false;
        let now = epoch_ms();
        {
            let mut g = self.peers.lock().unwrap();
            // Drop placeholder manual entry pointing to same IP:port
            g.retain(|_, p| !(p.manual && p.ip == ip && p.tcp_port == tcp_port));
            match g.entry(device_id.clone()) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(PeerInfo {
                        device_id,
                        device_name,
                        ip,
                        tcp_port,
                        last_seen: now,
                        manual: false,
                        online: true,
                    });
                    changed = true;
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    let p = o.get_mut();
                    if p.ip != ip
                        || p.device_name != device_name
                        || p.tcp_port != tcp_port
                        || !p.online
                    {
                        changed = true;
                    }
                    p.ip = ip;
                    p.device_name = device_name;
                    p.tcp_port = tcp_port;
                    p.last_seen = now;
                    p.online = true;
                }
            }
        }
        if changed {
            (self.callbacks.on_peers_changed)(self.list_peers());
        }
        changed
    }

    pub fn ping_peer_addr(self: &Arc<Self>, ip: &str, port: u16) {
        let s = self.storage.settings();
        if !s.lan_enabled {
            return;
        }
        let mgr = Arc::clone(self);
        let target_ip = ip.to_string();
        let tcp_port = self.tcp_port();
        thread::spawn(move || {
            // 1. Direct unicast UDP discovery probe
            if let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) {
                let pkt = DiscoveryPacket {
                    magic: "NCLIP1".to_string(),
                    ver: PROTOCOL_VERSION,
                    device_id: s.device_id.clone(),
                    device_name: s.device_name.clone(),
                    tcp_port,
                    group_tag: group_tag(&s.group_key),
                };
                if let Ok(bytes) = serde_json::to_vec(&pkt) {
                    let _ = sock.send_to(&bytes, (target_ip.as_str(), UDP_DISCOVERY_PORT));
                }
            }

            // 2. Direct encrypted TCP Hello/HelloAck (works even when UDP broadcast is blocked!)
            let addr_str = format!("{}:{}", target_ip, port);
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                if let Ok(mut stream) = TcpStream::connect_timeout(&sa, Duration::from_secs(3)) {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
                    let key = derive_key(&s.group_key);
                    let hello = LanMessage::Hello {
                        device_id: s.device_id.clone(),
                        device_name: s.device_name.clone(),
                        tcp_port,
                    };
                    if let Ok(plain) = serde_json::to_vec(&hello) {
                        if let Ok(enc) = encrypt_with_key(&plain, &key) {
                            if write_frame(&mut stream, &enc).is_ok() {
                                if let Ok(resp_enc) = read_frame(&mut stream) {
                                    if let Ok(resp_plain) = decrypt_with_key(&resp_enc, &key) {
                                        if let Ok(LanMessage::HelloAck {
                                            device_id,
                                            device_name,
                                            tcp_port: rport,
                                        }) = serde_json::from_slice::<LanMessage>(&resp_plain)
                                        {
                                            if device_id != s.device_id {
                                                mgr.upsert_peer(
                                                    device_id,
                                                    device_name,
                                                    target_ip,
                                                    rport,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    pub fn broadcast_item(&self, item: &ClipboardItem) {
        let s = self.storage.settings();
        if !s.lan_enabled || s.paused || item.is_remote {
            return;
        }
        let peers = self.list_peers();
        let targets: Vec<PeerInfo> = peers
            .into_iter()
            .filter(|p| p.online && p.device_id != s.device_id)
            .collect();
        if targets.is_empty() {
            return;
        }

        let mut payload_item = item.clone();
        payload_item.origin_device_id = s.device_id.clone();
        payload_item.origin_device_name = s.device_name.clone();
        payload_item.origin_port = self.tcp_port();
        payload_item.is_remote = true;
        payload_item.is_pinned = false;
        payload_item.needs_download = matches!(item.kind, ItemKind::File | ItemKind::Video)
            || (item.kind == ItemKind::Image && !item.files.is_empty() && item.image_file.is_empty());

        let full_text = if item.kind == ItemKind::Text {
            self.storage.read_full_text(item)
        } else {
            String::new()
        };
        let image_b64 = if item.kind == ItemKind::Image && !item.image_file.is_empty() {
            self.storage
                .read_image_bytes(&item.id)
                .filter(|b| b.len() <= 20 * 1024 * 1024)
                .map(|b| B64.encode(&b))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let thumb_b64 = self
            .storage
            .read_thumb_bytes(&item.id)
            .filter(|b| b.len() <= 512 * 1024)
            .map(|b| B64.encode(&b))
            .unwrap_or_default();

        // Don't send raw huge texts over 4MB
        if full_text.len() > 4 * 1024 * 1024 {
            return;
        }

        let msg = LanMessage::PushItem {
            item: payload_item,
            full_text,
            image_b64,
            thumb_b64,
        };
        let plain = match serde_json::to_vec(&msg) {
            Ok(b) => b,
            Err(_) => return,
        };
        let group_key = s.group_key.clone();
        let encrypted = match encrypt_packet(&plain, &group_key) {
            Ok(e) => e,
            Err(_) => return,
        };

        for peer in targets {
            let enc_clone = encrypted.clone();
            let addr = format!("{}:{}", peer.ip, peer.tcp_port);
            thread::spawn(move || {
                if let Ok(sa) = addr.parse::<SocketAddr>() {
                    if let Ok(mut stream) = TcpStream::connect_timeout(&sa, Duration::from_secs(3)) {
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
                        let _ = write_frame(&mut stream, &enc_clone);
                    }
                }
            });
        }
    }

    pub fn download_remote_files(
        self: &Arc<Self>,
        item_id: String,
    ) -> Result<ClipboardItem, String> {
        let item = self
            .storage
            .get_item(&item_id)
            .ok_or("记录不存在".to_string())?;
        if !item.needs_download {
            return Ok(item);
        }
        if item.origin_ip.is_empty() || item.origin_port == 0 {
            return Err("未知来源设备地址，请确认对方仍在线".to_string());
        }
        let s = self.storage.settings();
        let key = derive_key(&s.group_key);
        let addr_str = format!("{}:{}", item.origin_ip, item.origin_port);
        let sa: SocketAddr = addr_str
            .parse()
            .map_err(|_| "来源地址格式无效".to_string())?;

        let recv_dir = self.storage.received_item_dir(&item.id);
        let mut updated_files: Vec<FileEntry> = Vec::with_capacity(item.files.len());
        let mut any_downloaded = false;

        for (idx, fe) in item.files.iter().enumerate() {
            if fe.is_dir {
                return Err("暂不支持直接拉取整个文件夹，请压缩后再复制".to_string());
            }
            let safe_name = sanitize_filename(&fe.name);
            let mut stream = TcpStream::connect_timeout(&sa, Duration::from_secs(4))
                .map_err(|e| format!("连接 {} 失败: {}", item.origin_device_name, e))?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

            let req = LanMessage::FileReq {
                item_id: item.id.clone(),
                file_index: idx,
            };
            let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let enc = encrypt_with_key(&req_bytes, &key)?;
            write_frame(&mut stream, &enc)?;

            let resp_enc = read_frame(&mut stream)?;
            let resp_plain = decrypt_with_key(&resp_enc, &key)?;
            let resp: LanMessage =
                serde_json::from_slice(&resp_plain).map_err(|e| e.to_string())?;

            let total_size = match resp {
                LanMessage::FileResp {
                    ok: true, size, ..
                } => size,
                LanMessage::FileResp { ok: false, error, .. } => {
                    return Err(if error.is_empty() {
                        "对方已找不到该文件".to_string()
                    } else {
                        error
                    });
                }
                _ => return Err("收到异常响应".to_string()),
            };

            let target_path = recv_dir.join(&safe_name);
            let tmp_path = recv_dir.join(format!("{}.part", safe_name));
            let mut file = File::create(&tmp_path).map_err(|e| format!("创建文件失败: {}", e))?;

            let mut done: u64 = 0;
            let mut last_emit = epoch_ms();
            let mut seq: u64 = 0;

            (self.callbacks.on_transfer_progress)(TransferProgressEvent {
                item_id: item.id.clone(),
                file_name: safe_name.clone(),
                done_bytes: 0,
                total_bytes: total_size,
                status: "downloading".to_string(),
                message: String::new(),
            });

            while done < total_size {
                let chunk_enc = match read_frame(&mut stream) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = fs::remove_file(&tmp_path);
                        (self.callbacks.on_transfer_progress)(TransferProgressEvent {
                            item_id: item.id.clone(),
                            file_name: safe_name.clone(),
                            done_bytes: done,
                            total_bytes: total_size,
                            status: "error".to_string(),
                            message: e.clone(),
                        });
                        return Err(format!("传输中断: {}", e));
                    }
                };
                let chunk = decrypt_chunk(&chunk_enc, &key, seq)?;
                seq += 1;
                file.write_all(&chunk).map_err(|e| e.to_string())?;
                done += chunk.len() as u64;

                let now = epoch_ms();
                if now - last_emit >= 120 || done >= total_size {
                    last_emit = now;
                    (self.callbacks.on_transfer_progress)(TransferProgressEvent {
                        item_id: item.id.clone(),
                        file_name: safe_name.clone(),
                        done_bytes: done,
                        total_bytes: total_size,
                        status: if done >= total_size {
                            "done".to_string()
                        } else {
                            "downloading".to_string()
                        },
                        message: String::new(),
                    });
                }
            }
            drop(file);
            if target_path.exists() {
                let _ = fs::remove_file(&target_path);
            }
            fs::rename(&tmp_path, &target_path).map_err(|e| e.to_string())?;
            any_downloaded = true;

            updated_files.push(FileEntry {
                path: target_path.to_string_lossy().to_string(),
                name: safe_name,
                size: total_size,
                is_dir: false,
                tag: fe.tag.clone(),
            });
        }

        if !any_downloaded {
            return Err("没有可拉取的文件".to_string());
        }

        let updated = self
            .storage
            .update_item(&item.id, |it| {
                it.files = updated_files.clone();
                it.needs_download = false;
            })
            .ok_or("更新记录失败".to_string())?;

        Ok(updated)
    }

    fn spawn_tcp_server(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        let desired_port = mgr.storage.settings().tcp_port;
        thread::spawn(move || {
            let listener = TcpListener::bind(("0.0.0.0", desired_port))
                .or_else(|_| TcpListener::bind(("0.0.0.0", 0)))
                .ok();
            let listener = match listener {
                Some(l) => l,
                None => return,
            };
            if let Ok(local) = listener.local_addr() {
                mgr.tcp_port.store(local.port(), Ordering::SeqCst);
            }
            let _ = listener.set_nonblocking(false);

            for stream in listener.incoming() {
                if !mgr.running.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(sock) = stream {
                    let mgr2 = Arc::clone(&mgr);
                    thread::spawn(move || {
                        mgr2.handle_tcp_client(sock);
                    });
                }
            }
        });
    }

    fn handle_tcp_client(self: &Arc<Self>, mut stream: TcpStream) {
        let peer_ip = stream
            .peer_addr()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

        let s = self.storage.settings();
        if !s.lan_enabled {
            return;
        }
        let key = derive_key(&s.group_key);

        let enc = match read_frame(&mut stream) {
            Ok(b) => b,
            Err(_) => return,
        };
        let plain = match decrypt_with_key(&enc, &key) {
            Ok(b) => b,
            Err(_) => return, // wrong group key or noise
        };
        let msg: LanMessage = match serde_json::from_slice(&plain) {
            Ok(m) => m,
            Err(_) => return,
        };

        match msg {
            LanMessage::Hello {
                device_id,
                device_name,
                tcp_port,
            } => {
                if device_id != s.device_id {
                    self.upsert_peer(device_id, device_name, peer_ip, tcp_port);
                }
                let ack = LanMessage::HelloAck {
                    device_id: s.device_id,
                    device_name: s.device_name,
                    tcp_port: self.tcp_port(),
                };
                if let Ok(b) = serde_json::to_vec(&ack) {
                    if let Ok(enc_r) = encrypt_with_key(&b, &key) {
                        let _ = write_frame(&mut stream, &enc_r);
                    }
                }
            }
            LanMessage::HelloAck { .. } => {}
            LanMessage::PushItem {
                mut item,
                full_text,
                image_b64,
                thumb_b64,
            } => {
                if s.paused || item.origin_device_id == s.device_id {
                    return;
                }
                if !is_safe_id(&item.id) {
                    return;
                }
                item.is_remote = true;
                item.is_pinned = false;
                item.origin_ip = peer_ip;
                item.created_at = epoch_ms();
                item.updated_at = item.created_at;

                let img_bytes = if !image_b64.is_empty() {
                    B64.decode(image_b64.as_bytes()).ok()
                } else {
                    None
                };
                let thumb_bytes = if !thumb_b64.is_empty() {
                    B64.decode(thumb_b64.as_bytes()).ok()
                } else {
                    None
                };

                let text_opt = if item.kind == ItemKind::Text {
                    Some(full_text.as_str())
                } else {
                    None
                };

                // Clear local filenames from sender before storing
                item.text_file.clear();
                item.image_file.clear();
                item.thumb_file.clear();

                let (saved, is_new) = self.storage.add_or_bump(
                    item,
                    text_opt,
                    img_bytes.as_deref(),
                    thumb_bytes.as_deref(),
                );

                // Notify UI
                (self.callbacks.on_item_received)(saved.clone());

                // Auto-apply text/image directly to local system clipboard if enabled
                if is_new && s.lan_auto_apply && !s.paused {
                    match saved.kind {
                        ItemKind::Text => {
                            let _ = win_clip::set_clipboard_text(&full_text);
                        }
                        ItemKind::Image => {
                            if let Some(ref b) = img_bytes {
                                let _ = win_clip::set_clipboard_png(b);
                            }
                        }
                        _ => {}
                    }
                }

                // Auto-pull small remote files/videos in background ONLY if user configured a threshold (> 0 MB).
                // By default (lan_auto_file_mb == 0), zero bytes are transferred on copy; instead we register
                // a Windows delayed-rendering CF_HDROP placeholder so the file only streams when the user pastes (Ctrl+V)!
                if is_new && saved.needs_download && saved.files.iter().all(|f| !f.is_dir) {
                    let threshold_bytes = s.lan_auto_file_mb.saturating_mul(1024 * 1024);
                    let auto_apply = s.lan_auto_apply && !s.paused;
                    if threshold_bytes > 0 && saved.total_size > 0 && saved.total_size <= threshold_bytes {
                        let mgr_dl = Arc::clone(self);
                        let id = saved.id.clone();
                        thread::spawn(move || {
                            if let Ok(done_item) = mgr_dl.download_remote_files(id) {
                                (mgr_dl.callbacks.on_item_received)(done_item.clone());
                                if auto_apply {
                                    let paths: Vec<String> =
                                        done_item.files.iter().map(|f| f.path.clone()).collect();
                                    if !paths.is_empty() {
                                        let _ = win_clip::set_clipboard_files(&paths);
                                    }
                                }
                            }
                        });
                    } else if auto_apply {
                        let _ = win_clip::set_clipboard_delayed_files(&saved.id);
                    }
                }
            }
            LanMessage::FileReq {
                item_id,
                file_index,
            } => {
                let item_opt = self.storage.get_item(&item_id);
                let fe_opt = item_opt
                    .as_ref()
                    .and_then(|it| it.files.get(file_index))
                    .cloned();
                let resp = match fe_opt {
                    Some(fe) if !fe.is_dir && Path::new(&fe.path).is_file() => {
                        let size = fs::metadata(&fe.path).map(|m| m.len()).unwrap_or(0);
                        Some((fe, size))
                    }
                    _ => None,
                };

                match resp {
                    None => {
                        let msg = LanMessage::FileResp {
                            ok: false,
                            size: 0,
                            name: String::new(),
                            error: "文件已移动或被删除".to_string(),
                        };
                        if let Ok(b) = serde_json::to_vec(&msg) {
                            if let Ok(enc_r) = encrypt_with_key(&b, &key) {
                                let _ = write_frame(&mut stream, &enc_r);
                            }
                        }
                    }
                    Some((fe, size)) => {
                        let msg = LanMessage::FileResp {
                            ok: true,
                            size,
                            name: fe.name.clone(),
                            error: String::new(),
                        };
                        if let Ok(b) = serde_json::to_vec(&msg) {
                            if let Ok(enc_r) = encrypt_with_key(&b, &key) {
                                if write_frame(&mut stream, &enc_r).is_err() {
                                    return;
                                }
                            }
                        }
                        if let Ok(mut f) = File::open(&fe.path) {
                            let mut buf = vec![0u8; 256 * 1024];
                            let mut seq: u64 = 0;
                            loop {
                                match f.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if let Ok(c_enc) = encrypt_chunk(&buf[..n], &key, seq) {
                                            if write_frame(&mut stream, &c_enc).is_err() {
                                                break;
                                            }
                                            seq += 1;
                                        } else {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                }
            }
            LanMessage::FileResp { .. } => {}
        }
    }

    fn spawn_udp_listener(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        thread::spawn(move || {
            let sock = match UdpSocket::bind(("0.0.0.0", UDP_DISCOVERY_PORT)) {
                Ok(s) => s,
                Err(_) => return,
            };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let mut last_prune = epoch_ms();

            while mgr.running.load(Ordering::Relaxed) {
                match sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        let s = mgr.storage.settings();
                        if !s.lan_enabled {
                            continue;
                        }
                        if let Ok(pkt) = serde_json::from_slice::<DiscoveryPacket>(&buf[..n]) {
                            if pkt.magic != "NCLIP1" || pkt.ver != PROTOCOL_VERSION {
                                continue;
                            }
                            if pkt.device_id == s.device_id {
                                continue;
                            }
                            let my_tag = group_tag(&s.group_key);
                            if pkt.group_tag != my_tag {
                                continue;
                            }
                            let ip = src.ip().to_string();
                            let is_new = mgr.upsert_peer(
                                pkt.device_id,
                                pkt.device_name,
                                ip,
                                pkt.tcp_port,
                            );
                            // Reply immediately on first discovery so both sides light up in <50ms
                            if is_new {
                                let reply = DiscoveryPacket {
                                    magic: "NCLIP1".to_string(),
                                    ver: PROTOCOL_VERSION,
                                    device_id: s.device_id.clone(),
                                    device_name: s.device_name.clone(),
                                    tcp_port: mgr.tcp_port(),
                                    group_tag: my_tag,
                                };
                                if let Ok(rbytes) = serde_json::to_vec(&reply) {
                                    let _ = sock.send_to(&rbytes, src);
                                }
                            }
                        }
                    }
                    Err(_) => {}
                }

                let now = epoch_ms();
                if now - last_prune >= 4000 {
                    last_prune = now;
                    let mut changed = false;
                    {
                        let mut g = mgr.peers.lock().unwrap();
                        let before = g.len();
                        g.retain(|_, p| p.manual || (now - p.last_seen <= PEER_TIMEOUT_MS * 2));
                        if g.len() != before {
                            changed = true;
                        }
                        for p in g.values_mut() {
                            if !p.manual {
                                let now_on = now - p.last_seen <= PEER_TIMEOUT_MS;
                                if p.online != now_on {
                                    p.online = now_on;
                                    changed = true;
                                }
                            }
                        }
                    }
                    if changed {
                        (mgr.callbacks.on_peers_changed)(mgr.list_peers());
                    }
                }
            }
        });
    }

    fn spawn_udp_broadcaster(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        thread::spawn(move || {
            let mut tick: u32 = 0;
            while mgr.running.load(Ordering::Relaxed) {
                let s = mgr.storage.settings();
                if s.lan_enabled {
                    let pkt = DiscoveryPacket {
                        magic: "NCLIP1".to_string(),
                        ver: PROTOCOL_VERSION,
                        device_id: s.device_id,
                        device_name: s.device_name,
                        tcp_port: mgr.tcp_port(),
                        group_tag: group_tag(&s.group_key),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&pkt) {
                        // Bind a dedicated UDP socket to EACH real local IPv4 interface so Windows
                        // routes broadcasts out the real LAN / Hyper-V switch instead of getting
                        // swallowed by fake-IP TUN VPN adapters (e.g. 198.18.0.1).
                        let ifaces = detect_local_ipv4_subnets();
                        for (ip, mask) in ifaces {
                            if let Ok(sock) = UdpSocket::bind((ip, 0)) {
                                let _ = sock.set_broadcast(true);
                                let bcast = directed_broadcast(ip, mask);
                                let _ = sock.send_to(
                                    &bytes,
                                    SocketAddr::from((bcast, UDP_DISCOVERY_PORT)),
                                );
                                let _ = sock.send_to(
                                    &bytes,
                                    SocketAddr::from((Ipv4Addr::BROADCAST, UDP_DISCOVERY_PORT)),
                                );
                            }
                        }
                    }

                    // Periodically re-probe manual peers over TCP Hello (every ~8s)
                    if tick % 3 == 0 {
                        for m in &s.manual_peers {
                            if let Some((ip, port)) = normalize_manual_peer(m) {
                                mgr.ping_peer_addr(&ip, port);
                            }
                        }
                    }
                    tick = tick.wrapping_add(1);
                }
                for _ in 0..6 {
                    if !mgr.running.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            }
        });
    }
}

pub fn local_ip_strings() -> Vec<String> {
    detect_local_ipv4_subnets()
        .into_iter()
        .map(|(ip, _)| ip.to_string())
        .collect()
}

fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return false;
    }
    // Skip APIPA link-local 169.254.0.0/16
    if o[0] == 169 && o[1] == 254 {
        return false;
    }
    // Skip Clash/Mihomo/Bettbox fake-IP TUN benchmark range 198.18.0.0/15
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    true
}

fn directed_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    let ip_u = u32::from_be_bytes(ip.octets());
    let mask_u = u32::from_be_bytes(mask.octets());
    Ipv4Addr::from((ip_u | !mask_u).to_be_bytes())
}

#[cfg(target_os = "windows")]
fn detect_local_ipv4_subnets() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct MibIpAddrRow {
        dw_addr: u32,
        dw_index: u32,
        dw_mask: u32,
        dw_bcast_addr: u32,
        dw_reasm_size: u32,
        unused1: u16,
        w_type: u16,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetIpAddrTable(p_ip_addr_table: *mut u8, pdw_size: *mut u32, b_order: i32) -> u32;
    }

    let mut out = Vec::new();
    let mut size: u32 = 0;
    unsafe {
        GetIpAddrTable(std::ptr::null_mut(), &mut size, 0);
        if size == 0 || size > 1024 * 1024 {
            return out;
        }
        let mut buf = vec![0u8; size as usize + 64];
        size = buf.len() as u32;
        if GetIpAddrTable(buf.as_mut_ptr(), &mut size, 0) != 0 {
            return out;
        }
        let num = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let row_size = std::mem::size_of::<MibIpAddrRow>();
        let rows_offset = 4usize;
        if rows_offset + num * row_size > buf.len() {
            return out;
        }
        let rows_ptr = buf.as_ptr().add(rows_offset) as *const MibIpAddrRow;
        for i in 0..num {
            let row = *rows_ptr.add(i);
            let ip = Ipv4Addr::from(row.dw_addr.to_ne_bytes());
            let mask = Ipv4Addr::from(row.dw_mask.to_ne_bytes());
            if is_usable_lan_ipv4(ip) && !out.iter().any(|(x, _)| *x == ip) {
                out.push((ip, mask));
            }
        }
    }
    out.sort_by_key(|(ip, _)| {
        let o = ip.octets();
        // Put common home LAN (192.168.x.x) first for clean display
        if o[0] == 192 && o[1] == 168 {
            0u8
        } else if o[0] == 172 {
            1u8
        } else if o[0] == 10 {
            2u8
        } else {
            3u8
        }
    });
    out
}

#[cfg(not(target_os = "windows"))]
fn detect_local_ipv4_subnets() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    Vec::new()
}

pub fn normalize_manual_peer(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((ip_s, port_s)) = trimmed.rsplit_once(':') {
        let ip = ip_s.trim().parse::<Ipv4Addr>().ok()?;
        let port = port_s.trim().parse::<u16>().ok()?;
        Some((ip.to_string(), port))
    } else {
        let ip = trimmed.parse::<Ipv4Addr>().ok()?;
        Some((ip.to_string(), DEFAULT_TCP_PORT))
    }
}

fn derive_key(group_key: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"net-clipboard-aead-v1:");
    if group_key.trim().is_empty() {
        hasher.update(DEFAULT_GROUP_SEED.as_bytes());
    } else {
        hasher.update(group_key.trim().as_bytes());
    }
    let res = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&res);
    key
}

fn group_tag(group_key: &str) -> String {
    let key = derive_key(group_key);
    let mut hasher = Sha256::new();
    hasher.update(b"tag:");
    hasher.update(key);
    crate::models::hex_encode(&hasher.finalize()[..8])
}

fn encrypt_packet(plain: &[u8], group_key: &str) -> Result<Vec<u8>, String> {
    encrypt_with_key(plain, &derive_key(group_key))
}

fn encrypt_with_key(plain: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut nonce_bytes).map_err(|e| e.to_string())?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, plain)
        .map_err(|_| "加密失败".to_string())?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn decrypt_with_key(packet: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    if packet.len() < 12 + 16 {
        return Err("数据包过短".to_string());
    }
    let cipher = ChaCha20Poly1305::new(key.into());
    let nonce = Nonce::from_slice(&packet[..12]);
    cipher
        .decrypt(nonce, &packet[12..])
        .map_err(|_| "解密失败（口令不匹配）".to_string())
}

fn encrypt_chunk(plain: &[u8], key: &[u8; 32], seq: u64) -> Result<Vec<u8>, String> {
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
    let nonce = Nonce::from_slice(&nonce_bytes);
    cipher
        .encrypt(nonce, plain)
        .map_err(|_| "分块加密失败".to_string())
}

fn decrypt_chunk(ct: &[u8], key: &[u8; 32], seq: u64) -> Result<Vec<u8>, String> {
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
    let nonce = Nonce::from_slice(&nonce_bytes);
    cipher
        .decrypt(nonce, ct)
        .map_err(|_| "分块校验失败".to_string())
}

fn write_frame<W: Write>(w: &mut W, data: &[u8]) -> Result<(), String> {
    let len = data.len() as u32;
    w.write_all(&len.to_be_bytes())
        .map_err(|e| e.to_string())?;
    w.write_all(data).map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())
}

fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>, String> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf).map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err("非法数据帧长度".to_string());
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aead_roundtrip_and_wrong_key_rejects() {
        let k1 = derive_key("my-room-pass");
        let k2 = derive_key("other-pass");
        let plain = b"hello lan clipboard \xe4\xb8\xad\xe6\x96\x87";
        let ct = encrypt_with_key(plain, &k1).unwrap();
        assert_eq!(decrypt_with_key(&ct, &k1).unwrap(), plain);
        assert!(decrypt_with_key(&ct, &k2).is_err());
    }

    #[test]
    fn chunk_roundtrip_and_seq_binding() {
        let key = derive_key("");
        let chunk = b"video-binary-chunk-payload";
        let ct = encrypt_chunk(chunk, &key, 42).unwrap();
        assert_eq!(decrypt_chunk(&ct, &key, 42).unwrap(), chunk);
        assert!(decrypt_chunk(&ct, &key, 43).is_err());
    }

    #[test]
    fn manual_peer_parsing() {
        assert_eq!(
            normalize_manual_peer("192.168.1.50"),
            Some(("192.168.1.50".to_string(), DEFAULT_TCP_PORT))
        );
        assert_eq!(
            normalize_manual_peer("10.0.0.8:49999"),
            Some(("10.0.0.8".to_string(), 49999))
        );
        assert!(normalize_manual_peer("not-an-ip").is_none());
    }

    #[test]
    fn broadcast_and_tun_filtering() {
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(172, 20, 176, 1), Ipv4Addr::new(255, 255, 240, 0)),
            Ipv4Addr::new(172, 20, 191, 255)
        );
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(192, 168, 50, 146), Ipv4Addr::new(255, 255, 255, 0)),
            Ipv4Addr::new(192, 168, 50, 255)
        );
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(169, 254, 40, 28)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(172, 20, 176, 1)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 168, 50, 146)));
    }
}
