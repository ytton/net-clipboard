(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;

  const state = {
    items: [],
    settings: null,
    peers: [],
    localIps: [],
    diskUsageBytes: 0,
    hotkeyError: "",
    lanPort: 45821,
    systemDark: true,
    isAdmin: false,
    filter: "all",
    search: "",
    selectedId: null,
    transfers: {}, // item_id -> { done, total, status, fileName }
    previewItem: null,
    toastTimer: null,
  };

  const $ = (id) => document.getElementById(id);

  // Icons
  const SVG = {
    text: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 7h16M4 12h12M4 17h8"/></svg>`,
    url: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>`,
    image: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="8.5" cy="8.5" r="1.5"/><path d="m21 15-5-5L5 21"/></svg>`,
    video: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="2" y="5" width="14" height="14" rx="2"/><path d="m16 10 6-3v10l-6-3z"/></svg>`,
    file: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/></svg>`,
    play: `<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>`,
    pin: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></svg>`,
    eye: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z"/><circle cx="12" cy="12" r="3"/></svg>`,
    trash: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h18M8 6V4h8v2M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/></svg>`,
    ext: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><path d="M15 3h6v6M10 14 21 3"/></svg>`,
    dl: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 3v12m0 0-4-4m4 4 4-4M4 19h16"/></svg>`,
    pauseIcon: `<rect x="6" y="4" width="4" height="16" rx="1"></rect><rect x="14" y="4" width="4" height="16" rx="1"></rect>`,
    playIcon: `<path d="M7 4v16l13-8z" fill="currentColor" stroke="none"></path>`,
  };

  function showToast(msg, ms = 1800) {
    const el = $("toast");
    el.textContent = msg;
    el.classList.remove("hidden");
    clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => el.classList.add("hidden"), ms);
  }

  function formatBytes(bytes) {
    if (!bytes || bytes <= 0) return "0 B";
    if (bytes < 1024) return bytes + " B";
    const kb = bytes / 1024;
    if (kb < 1024) return (kb < 10 ? kb.toFixed(1) : Math.round(kb)) + " KB";
    const mb = kb / 1024;
    if (mb < 1024) return (mb < 10 ? mb.toFixed(1) : Math.round(mb)) + " MB";
    return (mb / 1024).toFixed(2) + " GB";
  }

  function formatRelTime(ms) {
    const diff = Date.now() - ms;
    if (diff < 45000) return "刚刚";
    if (diff < 3600000) return Math.max(1, Math.floor(diff / 60000)) + " 分钟前";
    if (diff < 86400000) return Math.max(1, Math.floor(diff / 3600000)) + " 小时前";
    if (diff < 86400000 * 7) return Math.max(1, Math.floor(diff / 86400000)) + " 天前";
    const d = new Date(ms);
    const pad = (n) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  function formatRetention(hours) {
    if (!hours || hours <= 0) return "7 天";
    if (hours < 24) return hours + " 小时";
    if (hours % 24 === 0) return hours / 24 + " 天";
    return hours + " 小时";
  }

  function escapeHtml(s) {
    return String(s || "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function thumbUrl(item) {
    if (item.thumb_file || item.image_file) {
      return `http://clipmedia.localhost/thumb/${encodeURIComponent(item.id)}.png`;
    }
    return "";
  }

  function imageUrl(item) {
    return `http://clipmedia.localhost/image/${encodeURIComponent(item.id)}.png`;
  }

  function applyTheme() {
    if (!state.settings) return;
    let mode = state.settings.theme || "auto";
    if (mode === "auto") mode = state.systemDark ? "dark" : "light";
    document.body.setAttribute("data-theme", mode);
  }

  function getFilteredItems() {
    const q = state.search.trim().toLowerCase();
    return state.items.filter((it) => {
      if (state.filter === "pinned" && !it.is_pinned) return false;
      if (state.filter === "text" && it.kind !== "text") return false;
      if (state.filter === "image" && it.kind !== "image") return false;
      if (state.filter === "video" && it.kind !== "video") return false;
      if (state.filter === "file" && it.kind !== "file") return false;
      if (!q) return true;
      const hay = [
        it.text_preview,
        it.file_summary,
        it.origin_device_name,
        it.source_app,
        ...(it.files || []).map((f) => f.name),
      ]
        .join(" ")
        .toLowerCase();
      return hay.includes(q);
    });
  }

  function renderHeader() {
    if (!state.settings) return;
    const online = state.peers.filter((p) => p.online).length;
    const pill = $("peersBtn");
    pill.classList.toggle("online", state.settings.lan_enabled && online > 0);
    if (!state.settings.lan_enabled) {
      $("peerCountText").textContent = "局域网已关";
    } else {
      $("peerCountText").textContent = `${online} 台在线`;
    }

    $("pauseBtn").classList.toggle("active", state.settings.paused);
    $("pauseIcon").innerHTML = state.settings.paused ? SVG.playIcon : SVG.pauseIcon;
    $("pauseBanner").classList.toggle("hidden", !state.settings.paused);
    $("keepOpenBtn").classList.toggle("active", state.settings.keep_window_open);

    const hb = $("hotkeyBanner");
    if (state.hotkeyError) {
      hb.textContent = state.hotkeyError;
      hb.classList.remove("hidden");
    } else {
      hb.classList.add("hidden");
    }
  }

  function renderPeersDrawer() {
    if (!state.settings) return;
    const ips = state.localIps.length ? state.localIps.join(" / ") : "未检测到局域网 IP";
    $("myDeviceMeta").textContent = `本机：${state.settings.device_name} · ${ips}:${state.lanPort}`;
    $("quickLanToggle").checked = !!state.settings.lan_enabled;
    $("quickAutoApply").checked = !!state.settings.lan_auto_apply;

    const list = $("peersList");
    if (!state.peers.length) {
      list.innerHTML = `<div class="peers-empty">暂未发现其他在线设备（同局域网打开本软件会自动发现）</div>`;
      return;
    }
    list.innerHTML = state.peers
      .map((p) => {
        const dotColor = p.online ? "var(--green)" : "var(--text-muted)";
        const rmBtn = p.manual
          ? `<button class="act-btn del" data-rm-peer="${escapeHtml(p.ip + ":" + p.tcp_port)}" title="移除手动设备">${SVG.trash}</button>`
          : "";
        return `
        <div class="peer-item">
          <div class="peer-item-left">
            <span class="peer-dot" style="background:${dotColor}"></span>
            <span class="peer-item-name">${escapeHtml(p.device_name)}</span>
          </div>
          <div style="display:flex;align-items:center;gap:6px;">
            <span class="peer-item-ip">${escapeHtml(p.ip)}:${p.tcp_port}</span>
            ${rmBtn}
          </div>
        </div>`;
      })
      .join("");

    list.querySelectorAll("[data-rm-peer]").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        const addr = btn.getAttribute("data-rm-peer");
        state.peers = await invoke("remove_manual_peer", { addr });
        renderPeersDrawer();
        renderHeader();
      });
    });
  }

  function buildCardHtml(it) {
    const isSel = state.selectedId === it.id;
    const tUrl = thumbUrl(it);
    const kindClass =
      it.kind === "text" ? (it.is_url ? "url" : "text") : it.kind;
    const kindIcon =
      it.kind === "text" ? (it.is_url ? SVG.url : SVG.text) : SVG[it.kind] || SVG.file;
    const kindTag =
      it.kind === "text"
        ? it.is_url
          ? "链接"
          : "文字"
        : it.kind === "image"
          ? it.files && it.files.length
            ? "图片文件"
            : "图片"
          : it.kind === "video"
            ? "视频"
            : it.files && it.files.length === 1
              ? it.files[0].tag || "文件"
              : "文件";

    let contentHtml = "";
    if (it.kind === "text") {
      contentHtml = `<div class="card-text">${escapeHtml(it.text_preview)}</div>`;
    } else if (it.kind === "image" && (!it.files || !it.files.length)) {
      const src = it.byte_size && it.byte_size <= 2 * 1024 * 1024 ? imageUrl(it) : tUrl;
      const metaParts = [];
      if (it.width && it.height) metaParts.push(`${it.width}×${it.height}`);
      if (it.byte_size) metaParts.push(formatBytes(it.byte_size));
      contentHtml = `
        <div class="media-preview image-mode">
          ${src ? `<img src="${src}" alt="" loading="lazy" />` : `<div class="media-fallback">${SVG.image}</div>`}
        </div>
        <div class="media-caption">
          <span class="card-title">截图 / 图片</span>
          <span class="card-sub-inline">${escapeHtml(metaParts.join(" · "))}</span>
        </div>`;
    } else if (it.kind === "video" || (it.kind === "image" && it.files && it.files.length)) {
      const title = it.file_summary || (it.kind === "video" ? "视频文件" : "图片文件");
      const subParts = [];
      if (it.files && it.files.length > 1) subParts.push(`${it.files.length} 个项目`);
      if (it.total_size > 0) subParts.push(formatBytes(it.total_size));
      if (it.needs_download) subParts.push("粘贴时才传输");
      const isVid = it.kind === "video";
      contentHtml = `
        <div class="media-preview ${isVid ? "video-mode" : "image-mode"}">
          ${tUrl ? `<img src="${tUrl}" alt="" loading="lazy" />` : `<div class="media-fallback">${isVid ? SVG.video : SVG.image}</div>`}
          ${isVid ? `<div class="play-badge">${SVG.play}</div>` : ""}
        </div>
        <div class="media-caption">
          <span class="card-title" title="${escapeHtml(title)}">${escapeHtml(title)}</span>
          <span class="card-sub-inline">${escapeHtml(subParts.join(" · "))}</span>
        </div>`;
    } else {
      // File / Folder: compact bordered inner chip aligned inside the unified right column
      const title = it.file_summary || "文件";
      const subParts = [];
      if (it.files && it.files.length > 1) subParts.push(`${it.files.length} 个项目`);
      if (it.total_size > 0) subParts.push(formatBytes(it.total_size));
      if (it.needs_download) subParts.push("粘贴时才传输");
      const iconBox = tUrl
        ? `<div class="file-chip-icon"><img src="${tUrl}" alt="" loading="lazy" /></div>`
        : `<div class="file-chip-icon placeholder">${SVG.file}</div>`;
      contentHtml = `
        <div class="file-chip">
          ${iconBox}
          <div class="file-chip-text">
            <div class="card-title" title="${escapeHtml(title)}">${escapeHtml(title)}</div>
            <div class="card-sub">${escapeHtml(subParts.join(" · ") || "文件夹")}</div>
          </div>
        </div>`;
    }

    const tr = state.transfers[it.id];
    let dlHtml = "";
    if (tr && tr.status === "downloading") {
      const pct = tr.total > 0 ? Math.min(100, Math.round((tr.done / tr.total) * 100)) : 0;
      dlHtml = `
        <div class="download-bar">
          <span>拉取中 ${pct}%</span>
          <div class="progress-track"><div class="progress-fill" style="width:${pct}%"></div></div>
        </div>`;
    } else if (it.needs_download) {
      dlHtml = `
        <div class="download-bar">
          <span>来自 ${escapeHtml(it.origin_device_name || "局域网设备")} · Ctrl+V 或点击时才传输</span>
          <span>${SVG.dl}</span>
        </div>`;
    }

    const metaParts = [`<span class="meta-kind">${escapeHtml(kindTag)}</span>`];
    if (it.is_remote) {
      metaParts.push(`<span class="meta-remote" title="来自局域网设备 ${escapeHtml(it.origin_ip)}"><span class="meta-dot"></span>${escapeHtml(it.origin_device_name || "局域网")}</span>`);
    } else if (it.source_app) {
      metaParts.push(`<span class="meta-app">${escapeHtml(it.source_app)}</span>`);
    }

    return `
      <article class="card ${isSel ? "selected" : ""} ${it.is_pinned ? "pinned" : ""}" data-id="${escapeHtml(it.id)}">
        <div class="card-rail">
          <div class="kind-box ${kindClass}" title="${escapeHtml(kindTag)}">${kindIcon}</div>
        </div>
        <div class="card-body">
          ${contentHtml}
          ${dlHtml}
          <div class="card-meta">
            <div class="meta-left">
              ${metaParts.join(`<span class="meta-sep">·</span>`)}
            </div>
            <div class="meta-right">
              <span class="meta-time">${formatRelTime(it.updated_at)}</span>
              <div class="card-actions">
                ${it.is_url ? `<button class="act-btn" data-act="open-url" title="打开链接">${SVG.ext}</button>` : ""}
                ${it.needs_download ? `<button class="act-btn" data-act="download" title="拉取到本地">${SVG.dl}</button>` : ""}
                <button class="act-btn" data-act="preview" title="预览 (Space)">${SVG.eye}</button>
                <button class="act-btn pin ${it.is_pinned ? "pinned" : ""}" data-act="pin" title="${it.is_pinned ? "取消钉住" : "钉住（不会被自动删除）"}">${SVG.pin}</button>
                <button class="act-btn del" data-act="delete" title="删除 (Delete)">${SVG.trash}</button>
              </div>
            </div>
          </div>
        </div>
      </article>`;
  }

  function renderList() {
    const filtered = getFilteredItems();
    const pinned = filtered.filter((x) => x.is_pinned);
    const recent = filtered.filter((x) => !x.is_pinned);

    if (state.filter === "pinned") {
      $("pinnedSection").classList.add("hidden");
      $("recentHeader").classList.add("hidden");
      $("recentSection").classList.toggle("hidden", pinned.length === 0);
      $("recentList").innerHTML = pinned.map(buildCardHtml).join("");
    } else {
      $("pinnedSection").classList.toggle("hidden", pinned.length === 0);
      $("pinnedBadge").textContent = pinned.length;
      $("pinnedList").innerHTML = pinned.map(buildCardHtml).join("");

      $("recentHeader").classList.toggle("hidden", pinned.length === 0 || recent.length === 0);
      $("recentBadge").textContent = recent.length;
      $("recentSection").classList.toggle("hidden", recent.length === 0);
      $("recentList").innerHTML = recent.map(buildCardHtml).join("");
    }

    $("emptyState").classList.toggle("hidden", filtered.length > 0);

    // Footer
    const totalPin = state.items.filter((x) => x.is_pinned).length;
    $("footerStats").textContent = totalPin
      ? `${state.items.length} 条记录（${totalPin} 条已钉住）`
      : `${state.items.length} 条记录`;
    if (state.settings) {
      $("footerRetention").textContent = `保留 ${formatRetention(state.settings.retention_hours)}`;
    }
    $("footerDisk").textContent = formatBytes(state.diskUsageBytes);

    // Bind card handlers
    document.querySelectorAll(".card").forEach((el) => {
      const id = el.getAttribute("data-id");
      el.addEventListener("click", async (e) => {
        const actBtn = e.target.closest("[data-act]");
        if (actBtn) {
          e.stopPropagation();
          await handleCardAction(id, actBtn.getAttribute("data-act"));
          return;
        }
        await applyItem(id, true);
      });
      el.addEventListener("mouseenter", () => {
        state.selectedId = id;
      });
    });
  }

  async function handleCardAction(id, act) {
    const it = state.items.find((x) => x.id === id);
    if (!it) return;
    if (act === "pin") {
      await invoke("toggle_pin", { id });
      showToast(it.is_pinned ? "已取消钉住" : "已钉住，不会被自动删除");
    } else if (act === "delete") {
      await invoke("delete_item", { id });
      showToast("已删除");
    } else if (act === "preview") {
      await openPreview(it);
    } else if (act === "open-url") {
      const full = await invoke("get_item_full_text", { id });
      await invoke("open_path", { path: full.trim() });
    } else if (act === "download") {
      showToast("开始从局域网拉取…");
      try {
        await invoke("download_item", { id });
        showToast("拉取完成");
      } catch (err) {
        showToast("拉取失败：" + err, 3000);
      }
    }
  }

  async function applyItem(id, paste) {
    const it = state.items.find((x) => x.id === id);
    if (!it) return;
    try {
      if (it.needs_download) showToast("正在从局域网拉取并复制…", 2600);
      await invoke("apply_item", { id, paste });
      if (!paste || (state.settings && state.settings.keep_window_open)) {
        showToast("已复制到剪贴板");
      }
    } catch (err) {
      showToast("复制失败：" + err, 3000);
    }
  }

  async function openPreview(it) {
    state.previewItem = it;
    const body = $("previewBody");
    $("previewModal").classList.remove("hidden");

    if (it.kind === "text") {
      $("previewTitle").textContent = it.is_url ? "链接预览" : `文字预览（${it.text_len || 0} 字）`;
      const full = await invoke("get_item_full_text", { id: it.id });
      body.innerHTML = `<div class="preview-text">${escapeHtml(full)}</div>`;
    } else if (it.kind === "image" && (!it.files || !it.files.length)) {
      $("previewTitle").textContent = `图片预览（${it.width}×${it.height} · ${formatBytes(it.byte_size)}）`;
      body.innerHTML = `
        <div class="preview-img-wrap">
          <img src="${imageUrl(it)}" alt="" />
        </div>`;
    } else {
      $("previewTitle").textContent = it.kind === "video" ? "视频文件" : "文件列表";
      const rows = (it.files || [])
        .map((f) => {
          const disabled = it.needs_download ? "disabled" : "";
          return `
            <div class="preview-file-row">
              <div class="preview-file-info">
                <div class="preview-file-name">${escapeHtml(f.name)}</div>
                <div class="preview-file-meta">${escapeHtml(f.tag || "文件")} · ${f.is_dir ? "文件夹" : formatBytes(f.size)}${it.needs_download ? " · 待拉取" : ""}</div>
              </div>
              <div class="preview-file-btns">
                ${it.needs_download ? "" : `<button class="btn-small" data-open="${escapeHtml(f.path)}" ${disabled}>打开</button>`}
                ${it.needs_download ? "" : `<button class="btn-small" data-reveal="${escapeHtml(f.path)}" ${disabled}>定位</button>`}
              </div>
            </div>`;
        })
        .join("");
      const thumb = thumbUrl(it);
      const headerThumb = thumb
        ? `<div class="preview-img-wrap" style="margin-bottom:10px;"><img src="${thumb}" style="max-height:180px;" alt="" /></div>`
        : "";
      const dlAction = it.needs_download
        ? `<button id="modalDownloadBtn" class="btn-small primary" style="margin-top:10px;width:100%;">从 ${escapeHtml(it.origin_device_name || "局域网设备")} 拉取到本地</button>`
        : "";
      body.innerHTML = `${headerThumb}<div class="preview-file-list">${rows}</div>${dlAction}`;

      body.querySelectorAll("[data-open]").forEach((b) => {
        b.addEventListener("click", () => invoke("open_path", { path: b.getAttribute("data-open") }).catch((e) => showToast(e, 2600)));
      });
      body.querySelectorAll("[data-reveal]").forEach((b) => {
        b.addEventListener("click", () => invoke("reveal_in_folder", { path: b.getAttribute("data-reveal") }).catch((e) => showToast(e, 2600)));
      });
      const dlBtn = $("modalDownloadBtn");
      if (dlBtn) {
        dlBtn.addEventListener("click", async () => {
          dlBtn.disabled = true;
          dlBtn.textContent = "拉取中…";
          try {
            const updated = await invoke("download_item", { id: it.id });
            showToast("拉取完成");
            await openPreview(updated);
          } catch (err) {
            showToast("拉取失败：" + err, 3000);
            dlBtn.disabled = false;
            dlBtn.textContent = "重试拉取";
          }
        });
      }
    }
  }

  function openSettings() {
    if (!state.settings) return;
    const s = state.settings;
    $("setHotkey").value = s.hotkey || "Alt+V";
    $("setTheme").value = s.theme || "auto";
    $("setAutoPaste").checked = !!s.auto_paste;
    $("setStartup").checked = !!s.start_with_windows;
    $("setRetention").value = String(s.retention_hours || 168);
    $("setMaxItems").value = String(s.max_unpinned_items || 100);
    $("setMaxCache").value = String(s.max_cache_mb || 200);
    $("setLanEnabled").checked = !!s.lan_enabled;
    $("setDeviceName").value = s.device_name || "";
    $("setGroupKey").value = s.group_key || "";
    $("setLanAutoApply").checked = !!s.lan_auto_apply;
    $("setAutoFileMb").value = String(s.lan_auto_file_mb ?? 0);
    if (state.isAdmin) {
      $("adminStatusText").textContent = "权限：管理员模式（支持全窗口接管 Win+V）";
      $("restartAdminBtn").classList.add("hidden");
    } else {
      $("adminStatusText").textContent = "权限：普通模式（接管 Win+V 建议以管理员重启）";
      $("restartAdminBtn").classList.remove("hidden");
    }
    $("settingsModal").classList.remove("hidden");
  }

  async function saveSettingsPatch(patch) {
    const snap = await invoke("save_settings", { patch });
    applySnapshot(snap);
  }

  function applySnapshot(snap) {
    state.items = snap.items || [];
    state.settings = snap.settings;
    state.peers = snap.peers || [];
    state.localIps = snap.local_ips || [];
    state.diskUsageBytes = snap.disk_usage_bytes || 0;
    state.hotkeyError = snap.hotkey_error || "";
    state.lanPort = snap.lan_port || 45821;
    state.systemDark = snap.system_dark !== false;
    state.isAdmin = !!snap.is_admin;
    applyTheme();
    renderHeader();
    renderPeersDrawer();
    renderList();
  }

  async function wireEvents() {
    $("closeBtn").addEventListener("click", () => invoke("hide_window"));

    $("pauseBtn").addEventListener("click", async () => {
      if (!state.settings) return;
      await saveSettingsPatch({ ...state.settings, paused: !state.settings.paused });
      showToast(state.settings.paused ? "已暂停监听" : "已恢复监听");
    });
    $("resumeInlineBtn").addEventListener("click", async () => {
      if (!state.settings) return;
      await saveSettingsPatch({ ...state.settings, paused: false });
      showToast("已恢复监听");
    });

    $("keepOpenBtn").addEventListener("click", async () => {
      if (!state.settings) return;
      await saveSettingsPatch({
        ...state.settings,
        keep_window_open: !state.settings.keep_window_open,
      });
      showToast(state.settings.keep_window_open ? "窗口已固定" : "已恢复失焦自动隐藏");
    });

    $("peersBtn").addEventListener("click", () => {
      $("peersDrawer").classList.toggle("hidden");
      renderPeersDrawer();
    });

    $("quickLanToggle").addEventListener("change", async (e) => {
      if (!state.settings) return;
      await saveSettingsPatch({ ...state.settings, lan_enabled: e.target.checked });
      showToast(e.target.checked ? "局域网互通已开启" : "局域网互通已关闭");
    });
    $("quickAutoApply").addEventListener("change", async (e) => {
      if (!state.settings) return;
      await saveSettingsPatch({ ...state.settings, lan_auto_apply: e.target.checked });
    });

    $("addPeerBtn").addEventListener("click", async () => {
      const val = $("manualPeerInput").value.trim();
      if (!val) return;
      try {
        state.peers = await invoke("add_manual_peer", { addr: val });
        $("manualPeerInput").value = "";
        renderPeersDrawer();
        renderHeader();
        showToast("已添加设备 " + val);
      } catch (err) {
        showToast(String(err), 2600);
      }
    });
    $("manualPeerInput").addEventListener("keydown", (e) => {
      if (e.key === "Enter") $("addPeerBtn").click();
    });

    $("settingsBtn").addEventListener("click", openSettings);
    $("settingsCloseBtn").addEventListener("click", () => $("settingsModal").classList.add("hidden"));
    $("settingsCancelBtn").addEventListener("click", () => $("settingsModal").classList.add("hidden"));
    $("settingsSaveBtn").addEventListener("click", async () => {
      if (!state.settings) return;
      await saveSettingsPatch({
        ...state.settings,
        hotkey: $("setHotkey").value,
        theme: $("setTheme").value,
        auto_paste: $("setAutoPaste").checked,
        start_with_windows: $("setStartup").checked,
        retention_hours: parseInt($("setRetention").value, 10) || 168,
        max_unpinned_items: parseInt($("setMaxItems").value, 10) || 100,
        max_cache_mb: parseInt($("setMaxCache").value, 10) || 200,
        lan_enabled: $("setLanEnabled").checked,
        device_name: $("setDeviceName").value.trim(),
        group_key: $("setGroupKey").value,
        lan_auto_apply: $("setLanAutoApply").checked,
        lan_auto_file_mb: parseInt($("setAutoFileMb").value, 10) || 0,
      });
      $("settingsModal").classList.add("hidden");
      showToast("设置已保存");
    });

    $("cleanupNowBtn").addEventListener("click", async () => {
      const n = await invoke("cleanup_now");
      showToast(n > 0 ? `已清理 ${n} 条过期记录` : "没有需要清理的过期记录");
    });
    $("openDataDirBtn").addEventListener("click", () => invoke("open_data_folder"));
    $("restartAdminBtn").addEventListener("click", async () => {
      try {
        await invoke("restart_as_admin");
      } catch (err) {
        showToast(String(err), 2800);
      }
    });
    $("quitAppBtn").addEventListener("click", () => invoke("quit_app"));

    $("clearUnpinnedBtn").addEventListener("click", async () => {
      const n = await invoke("clear_unpinned");
      showToast(n > 0 ? `已清空 ${n} 条未钉住记录` : "没有未钉住的记录");
    });

    $("previewCloseBtn").addEventListener("click", () => $("previewModal").classList.add("hidden"));
    $("previewCopyBtn").addEventListener("click", async () => {
      if (state.previewItem) {
        await applyItem(state.previewItem.id, false);
      }
    });
    $("previewModal").addEventListener("click", (e) => {
      if (e.target === $("previewModal")) $("previewModal").classList.add("hidden");
    });
    $("settingsModal").addEventListener("click", (e) => {
      if (e.target === $("settingsModal")) $("settingsModal").classList.add("hidden");
    });

    // Search
    $("searchInput").addEventListener("input", (e) => {
      state.search = e.target.value;
      $("clearSearchBtn").classList.toggle("hidden", !state.search);
      renderList();
    });
    $("clearSearchBtn").addEventListener("click", () => {
      state.search = "";
      $("searchInput").value = "";
      $("clearSearchBtn").classList.add("hidden");
      renderList();
    });

    // Filter chips
    $("filterBar").querySelectorAll(".chip").forEach((btn) => {
      btn.addEventListener("click", () => {
        $("filterBar").querySelectorAll(".chip").forEach((c) => c.classList.remove("active"));
        btn.classList.add("active");
        state.filter = btn.getAttribute("data-filter");
        renderList();
      });
    });

    // Keyboard navigation
    document.addEventListener("keydown", async (e) => {
      const previewOpen = !$("previewModal").classList.contains("hidden");
      const settingsOpen = !$("settingsModal").classList.contains("hidden");
      const inInput = ["INPUT", "SELECT", "TEXTAREA"].includes(document.activeElement?.tagName);

      if (e.key === "Escape") {
        if (previewOpen) {
          $("previewModal").classList.add("hidden");
        } else if (settingsOpen) {
          $("settingsModal").classList.add("hidden");
        } else if (!$("peersDrawer").classList.contains("hidden")) {
          $("peersDrawer").classList.add("hidden");
        } else {
          invoke("hide_window");
        }
        return;
      }

      if (e.ctrlKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        $("searchInput").focus();
        $("searchInput").select();
        return;
      }

      if (previewOpen || settingsOpen || inInput) return;

      const list = getFilteredItems();
      if (!list.length) return;
      const curIdx = list.findIndex((x) => x.id === state.selectedId);

      if (e.key === "ArrowDown") {
        e.preventDefault();
        const next = list[Math.min(list.length - 1, curIdx + 1)];
        state.selectedId = next.id;
        renderList();
        document.querySelector(`.card[data-id="${next.id}"]`)?.scrollIntoView({ block: "nearest" });
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const next = list[Math.max(0, curIdx <= 0 ? 0 : curIdx - 1)];
        state.selectedId = next.id;
        renderList();
        document.querySelector(`.card[data-id="${next.id}"]`)?.scrollIntoView({ block: "nearest" });
      } else if (e.key === "Enter" && state.selectedId) {
        e.preventDefault();
        await applyItem(state.selectedId, true);
      } else if (e.key === "Delete" && state.selectedId) {
        e.preventDefault();
        await handleCardAction(state.selectedId, "delete");
      } else if (e.key === " " && state.selectedId) {
        e.preventDefault();
        const it = list.find((x) => x.id === state.selectedId);
        if (it) await openPreview(it);
      }
    });

    // Backend events
    await listen("items-updated", (ev) => {
      state.items = ev.payload || [];
      renderList();
    });
    await listen("disk-usage", (ev) => {
      state.diskUsageBytes = ev.payload || 0;
      $("footerDisk").textContent = formatBytes(state.diskUsageBytes);
    });
    await listen("peers-updated", (ev) => {
      state.peers = ev.payload || [];
      renderHeader();
      renderPeersDrawer();
    });
    await listen("settings-updated", (ev) => {
      state.settings = ev.payload;
      applyTheme();
      renderHeader();
      renderPeersDrawer();
    });
    await listen("hotkey-status", (ev) => {
      state.hotkeyError = ev.payload || "";
      renderHeader();
    });
    await listen("remote-item", (ev) => {
      const it = ev.payload;
      if (it && it.origin_device_name) {
        showToast(`已同步来自 ${it.origin_device_name} 的${it.kind === "text" ? "文字" : it.kind === "image" ? "图片" : it.kind === "video" ? "视频" : "文件"}`);
      }
    });
    await listen("transfer-progress", (ev) => {
      const p = ev.payload;
      if (!p) return;
      if (p.status === "done" || p.status === "error") {
        delete state.transfers[p.item_id];
      } else {
        state.transfers[p.item_id] = {
          done: p.done_bytes,
          total: p.total_bytes,
          status: p.status,
          fileName: p.file_name,
        };
      }
      renderList();
    });
    await listen("window-shown", () => {
      renderList();
      const first = getFilteredItems()[0];
      if (first && !state.selectedId) state.selectedId = first.id;
    });
  }

  async function init() {
    await wireEvents();
    const snap = await invoke("get_state");
    applySnapshot(snap);
  }

  init();
})();
