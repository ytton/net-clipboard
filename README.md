# NetClipboard（局域网剪贴板）

基于 **Tauri v2 + Rust + 原生 Win32 API** 的轻量 Windows 剪贴板管理工具。单文件仅 **3.33 MB**、零外部运行时依赖，采用简约中性灰白设计，支持同局域网多台设备实时互通剪贴板与大视频按需延迟粘贴。

## 下载使用

前往 [Releases (v1.0.0)](https://github.com/ytton/net-clipboard/releases/latest) 直接下载 **`NetClipboard.exe`**（3.33 MB，Windows 10/11 内置 WebView2 即可运行，无需安装）。

## 核心功能

- **简约 Win+V 浮窗**
  - 默认快捷键 **`Alt + V`**，也支持在设置中切换为 **`Win + V`（接管系统快捷键）**：通过轻量级 `WH_KEYBOARD_LL` 低级键盘钩子拦截并防止松开 `Win` 键弹出开始菜单；内置权限检测与一键 **「以管理员重启」**，可在管理员窗口内同样拦截 `Win + V`。
  - 统一两列对齐卡片：左侧固定类型图标，右侧展示文字 / 链接 / 高清截图预览 / 视频封面预览（带播放角标）/ 带真实系统图标的文件条；悬停操作按钮替换右下角时间，不遮挡内容。
  - 深浅色主题自动跟随系统（亦可手动切换），支持窗口固定、关键词搜索、分类筛选与全键盘操作（`↑/↓`、`Enter`、`Space` 预览、`Delete`、`Esc`）。
- **钉住与自动过期清理**
  - **钉住（Pin）**置顶保存，永不被自动清理或「清空」删除。
  - 默认保留 **7 天** / 最多 **100 条**未钉住记录 / 最大缓存 **200 MB**（均可在设置调整）；启动时与每 5 分钟自动清理过期记录并同步删除磁盘缓存文件。
- **局域网剪贴板互通**
  - **多网卡精准发现**：通过 Win32 `GetIpAddrTable` 枚举所有真实 IPv4 网卡及子网掩码，自动过滤 `198.18.0.0/15`（Clash/Mihomo/Bettbox 等 TUN 假 IP）与 `169.254.x.x`，逐网卡绑定 socket 发送精确子网广播（兼容 Hyper-V 虚拟交换机与 `/20` 等非 `/24` 网段）。
  - **加密直连与双向握手**：基于 **ChaCha20-Poly1305 AEAD** 加密 TCP 传输（默认端口 `45821`），支持可选「配对口令」隔离不同设备组；手动添加设备 IP 时走加密 TCP `Hello / HelloAck` 双向握手，即使广播被屏蔽也能互显在线。
  - **大视频 / 文件延迟粘贴（粘贴时才传）**：默认 `lan_auto_file_mb = 0`，复制文件/视频时**不传输任何文件字节**，仅即时同步元数据与缩略图；通过 Windows 原生 `SetClipboardData(CF_HDROP, NULL)` + `WM_RENDERFORMAT` 延迟渲染，**仅当你实际按下 `Ctrl + V` 或在浮窗中点击记录时**才流式拉取文件并完成粘贴，托盘提示与卡片进度条实时显示进度。
- **隐私与去重**
  - 自动跳过包含 Windows 隐私标记（如密码管理器 `ExcludeClipboardContentFromMonitorProcessing`、`CanIncludeInClipboardHistory = 0`）的敏感内容；支持一键暂停监听。
  - 图片按解码后的 **RGBA 像素 SHA-256** 去重，避免同一截图以不同剪贴板格式写入时产生重复记录。

## 本地构建

### 环境要求
- Windows 10 / 11（系统已内置 WebView2 运行时）
- Node.js、Rust（`x86_64-pc-windows-msvc`）与 Visual Studio C++ Build Tools

### 命令

```powershell
npm install

# 生成单文件精简 exe（输出至 src-tauri\target\release\net-clipboard.exe）
npx tauri build --no-bundle

# 生成轻量 NSIS 安装包（不内置 WebView2）
npx tauri build
```

## 局域网连接排查

1. 首次启动请允许 Windows 防火墙放行 `NetClipboard.exe`（专用网络）。
2. 若在跨子网/隔离网络下未自动发现对方，点击窗口顶部「`X 台在线`」徽章，在「手动添加 IP」中输入对方 IP（如 `192.168.x.x` 或 `172.20.x.x`），程序会自动通过 TCP `45821` 完成双向握手。
3. 数据默认保存在程序同级 `data\` 目录（若无写权限则回退至 `%LocalAppData%\NetClipboard\data\`）。
