# FlashCap 技术架构与选型方案

| 项目 | 内容 |
|---|---|
| 文档名称 | FlashCap 技术架构与选型方案 |
| 对应 PRD | [FlashCap-产品功能文档.md](./FlashCap-产品功能文档.md)（v1.1） |
| 目标平台 | Windows 10 (19041+) / Windows 11 x86_64（预留 macOS / Linux 抽象接口） |
| 编程语言 | Rust (Edition 2024 / `rustc 1.100+`) |

---

## 1. 技术选型与决策依据

### 1.1 UI 与渲染引擎选型

针对 FlashCap「单文件绿色分发、冷启动 ≤2 s、空闲内存 ≤50 MB、捕获弹出 ≤300 ms、多贴图无边框浮窗」的核心指标，对比主流 Rust 桌面 UI 方案：

| 方案 | 空闲内存 | 启动/弹出延迟 | 多无边框浮窗（贴图） | 自定义画布标注 | 结论 |
|---|---|---|---|---|---|
| Tauri v2 (WebView2) | 100–250 MB+ | 较慢（IPC 传大图） | 每个贴图需独立 WebView，开销大 | Canvas/SVG 需序列化同步 | ❌ 不符合极速轻量定位 |
| Slint / Iced | 30–60 MB | 快 | 多透明穿透窗口支持较弱 | 需较重自定义 Widget | ⚠️ 灵活性受限 |
| **egui (`eframe` + `glow`)** | **20–45 MB** | **极快（<100 ms）** | **原生支持 Multi-Viewport 独立 OS 窗口** | **即时模式 Painter 原生矢量绘制** | ✅ **MVP 首选方案** |
| 纯 Win32 + Direct2D | 10–25 MB | 极快 | 完全可控 | 自研控件成本高 | ⏳ 仅底层系统能力借用 `windows` crate |

**最终选型**：**`eframe` / `egui`（`glow` OpenGL 后端）+ `windows` crate 原生增强**。
- 选用 `glow` 而非重型 `wgpu` 作为默认渲染后端：二进制体积更小、编译更快、老旧集显兼容性好、空闲显存占用低。
- 渲染与导出分离：编辑预览期使用 `egui::Painter` 60fps 绘制矢量标注；导出（保存/剪贴板/贴图）时使用纯 Rust CPU 2D 引擎 `tiny-skia` + `ab_glyph` 直接对**物理像素底图**栅格化合成，确保 1:1 像素精准度与多屏不同 DPI 下的零偏移。

### 1.2 核心 Crate 清单

| 模块 | Crate（参考版本） | 职责 |
|---|---|---|
| UI 框架 | `eframe` / `egui` (`0.38.0`, `glow` + `system_fonts`) | 可折叠小窗口、全屏捕获遮罩、悬浮工具栏、设置中心、多贴图视口 |
| 屏幕与窗口捕获 | `xcap` (`0.10.1`) + `windows` (`0.101.0`) | 多显示器捕获、窗口枚举、DWM 真实无阴影边界获取 |
| 系统托盘与热键 | `tray-icon` (`0.28.0`) + `global-hotkey` (`0.11.0`) | 托盘图标与右键菜单、全局快捷键注册与冲突检测 |
| 剪贴板输出 | `arboard` (`3.7.0`) | 系统剪贴板位图写入与剪贴板图像读取（直接贴图） |
| 图像处理与导出 | `image` (`0.25.10`) + `tiny-skia` (`0.12.0`) + `ab_glyph` (`0.2.33`) | PNG/JPG/WebP 编码、矢量标注栅格化、马赛克像素化算法 |
| 屏幕录制与音频 | `openh264` + `mp4` + `ruaac` + Windows `cpal`/WASAPI | H.264 画面、AAC 音轨、系统声音回环与默认麦克风采集、GIF 编码 |
| 配置与路径 | `serde` (`1.0`) + `toml` (`1.2`) + `directories` (`6.0`) + `rfd` (`0.18`) | 本地 TOML 配置持久化、标准目录定位、原生另存为对话框 |
| 日志与诊断 | `tracing` + `tracing-subscriber` | 分级结构化日志与崩溃现场信息记录 |

---

## 2. 系统架构与模块划分

### 2.1 分层架构

```
┌──────────────────────────────────────────────────────────────────────┐
│ UI 交互层 (src/ui/)                                                   │
│  ├─ floating_dock.rs   可收纳/折叠小窗口（边缘吸附、快捷入口）            │
│  ├─ capture_overlay.rs 全屏冻结捕获层 + 放大镜 + 选区微调 + 原地标注      │
│  ├─ pin_window.rs      无边框置顶贴图多视口管理（缩放/穿透/右键菜单）      │
│  ├─ settings_win.rs    设置中心（快捷键/保存规则/常规/关于）              │
│  └─ tray.rs            系统托盘图标、菜单、快捷键事件桥接（0% 空闲 CPU）  │
├──────────────────────────────────────────────────────────────────────┤
│ 核心业务与领域层 (src/core/)                                           │
│  ├─ state.rs           状态机：Idle ↔ Capturing ↔ Annotating → Output │
│  ├─ annotation.rs      矢量标注模型、命中测试、50 步撤销重做栈            │
│  ├─ rasterizer.rs      tiny-skia + ab_glyph + 马赛克物理像素合成器       │
│  ├─ recorder.rs        后台抓帧、H.264/AAC MP4 封装与 GIF 录制           │
│  ├─ audio_capture.rs   Windows 默认播放设备回环与麦克风输入采集          │
│  └─ config.rs          用户配置结构、快捷键定义与 TOML 持久化            │
├──────────────────────────────────────────────────────────────────────┤
│ 平台与采集层 (src/platform/)                                           │
│  ├─ capture.rs         CAP：虚拟桌面多屏物理快照、窗口列表与 DWM 边界     │
│  ├─ clipboard.rs       OUT：剪贴板读写与错误兜底                         │
│  ├─ single_instance.rs SYS：Windows 命名互斥体防多开                     │
│  ├─ win32_ext.rs       SYS：DPI 感知、UIPI 提权检测、TaskbarCreated 恢复 │
│  └─ traits.rs          跨平台抽象 Trait（为 macOS/Linux 预留）           │
└──────────────────────────────────────────────────────────────────────┘
```

### 2.2 与 PRD 模块映射关系

| PRD 代号 | 工程模块 | MVP 实现范围 | 后续演进接口预留 |
|---|---|---|---|
| `CAP` | `platform::capture` | 全屏、多屏物理拼接、区域、窗口悬停高亮 | `ScrollingCapture` Trait（v1.1） |
| `ANN` | `core::annotation` + `rasterizer` | 矩形、椭圆、箭头、文字、马赛克、50 步撤销重做 | `Brush`/`Watermark` 变体（v1.1） |
| `OUT` | `platform::clipboard` + `ui::pin_window` | PNG/JPG/WebP 保存、剪贴板输出、多贴图置顶 | 贴图收纳分组 `PinGroup`（v1.1） |
| `UI` | `ui::*` | 可折叠小窗口、托盘、全局热键、设置中心 | 历史库抽屉 UI（v1.1） |
| `SYS` | `platform::win32_ext` + `single_instance` | HiDPI 校正、单实例互斥、崩溃草稿恢复 | 历史记录 SQLite/JSON 索引（v1.1） |
| `RCG` | `core::ocr` (预留) | 定义 `OcrEngine` Trait 空桩 | 接入本地 ONNX/Windows.Media.Ocr（v1.1） |
| `REC` | `core::recorder` + `core::audio_capture` | GDI 画面采集、H.264/AAC MP4、GIF、暂停与收尾 | 后续增加设备选择、音量调节与应用级声音源 |

---

## 3. 关键技术设计细节

### 3.1 多显示器与 HiDPI 坐标系设计（F-SYS-01）

Windows 多显示器常存在混合缩放（例如主屏 4K 150%、副屏 1080p 100%）和负坐标原点（副屏在主屏左侧）。

1. **捕获时物理对齐**：
   - 使用 `xcap::Monitor::all()` 枚举全部显示器，获取每个显示器的物理原点 `(x, y)` 与物理宽高 `(width, height)`。
   - 计算整个虚拟桌面的物理包围盒 `VirtualBounds { min_x, min_y, width, height }`，构建一张统一的物理像素底图 `RgbaImage`（仅未覆盖的空白角落填黑），并保留各显示器矩形与缩放比例 `scale_factor` 元数据。
2. **坐标空间统一**：
   - 所有选区矩形 `SelectionRect`、窗口矩形、矢量标注对象坐标全部存储为**相对于虚拟桌面物理原点的物理像素坐标**（或裁剪后相对于选区画布的物理像素坐标）。
   - 渲染到 `egui` 时，通过当前视口的 `pixels_per_point` 将物理像素映射到逻辑点；导出时直接使用物理像素坐标交给 `tiny-skia`，完全消除不同 DPI 下文字/箭头偏移的问题。
3. **内存即时回收**：
   - 仅在进入 `Capturing / Annotating` 时持有全屏物理快照；一旦完成输出或按 `Esc` 退出，立即 `Option::take()` 释放快照与 GPU `TextureHandle`，确保空闲常驻内存回落至 50 MB 以内。

### 3.2 0% 空闲 CPU 的事件驱动与状态机

- 应用启动后，主线程创建隐藏根控制窗口或可折叠小窗口（按配置决定启动是否显示小窗口）。
- `global-hotkey` 与 `tray-icon` 事件通过 `set_event_handler` 注册到非阻塞消息通道，并在收到事件时调用 `egui::Context::request_repaint()` 唤醒 `winit` 事件循环。
- **捕获前防自拍**：触发截图前先隐藏 FlashCap 自身小窗口和贴图窗口（可选），等待一帧（~20 ms）保证 DWM 合成刷新后再执行屏幕抓取，最后恢复贴图。

```
[Idle] ──(Hotkey/Tray/Dock)──▶ [PreCapture: 隐藏自身浮窗]
                                       │
                                       ▼
[Capturing/Annotating] ◀──(获取物理快照 + 窗口边界缓存)
   │   ├── Esc (文本编辑中) ──▶ 退出当前文本输入
   │   ├── Esc (无文本焦点) ──▶ 释放帧缓冲 ──▶ [Idle]
   │   ├── Enter / Ctrl+C     ──▶ 栅格化合成 → 写入剪贴板 → 释放缓冲 → [Idle]
   │   ├── Ctrl+S / 保存按钮   ──▶ 栅格化合成 → 写磁盘 → 释放缓冲 → [Idle]
   │   └── P / 贴图按钮        ──▶ 栅格化合成 → 生成 PinWindow → 释放缓冲 → [Idle]
```

### 3.3 原地标注渲染与物理像素导出

1. **矢量模型（`AnnotationItem`）**：
   - `Rect { p1, p2, stroke_color, stroke_width, fill_color, corner_radius }`
   - `Ellipse { p1, p2, stroke_color, stroke_width, fill_color }`
   - `Arrow { start, end, color, stroke_width, head_size }`
   - `Text { pos, content, font_size, color, bg_color }`
   - `Mosaic { mode: Rect | Stroke(Vec<Pos2>), block_size, radius }`

### 3.4 屏幕录制音频链路

- 系统声音使用 Windows 默认播放设备的 WASAPI loopback 捕获，麦克风使用默认输入设备；两项来源可独立开关，配置保存在本地。
- 采集回调只做格式转换与有界缓冲。录制线程将两路音频转换为 48 kHz 立体声并混音，由纯 Rust AAC-LC 编码器生成访问单元，与 H.264 视频轨共同写入 MP4。
- 暂停期间丢弃音频输入缓冲，恢复后视频与音轨继续写入同一时间线；停止时释放音频设备并完成 AAC 与 MP4 收尾。
- GIF 不包含音频。应用内媒体预览仍只解码画面，带音轨 MP4 使用系统播放器播放声音。
- 系统声音默认开启，麦克风默认关闭。任一音源无法启动或运行期间设备中断时，向用户提示设备或 Windows 隐私权限问题，并继续录制画面及可用音源。
2. **撤销重做栈**：采用状态快照命令模式 `HistoryStack { undo: Vec<Vec<AnnotationItem>>, redo: Vec<Vec<AnnotationItem>>, max_len: 50 }`，上限 200 个标注对象。
3. **马赛克实现**：对选区对应物理区域按 `block_size`（如 8px / 14px / 22px）计算块均值像素并填充，既支持矩形区域也支持画笔路径涂抹，预览期基于缓存采样实时显示，导出期与 `tiny-skia` 图层一起合成为最终位图。

### 3.4 全局快捷键冲突检测与 Windows 专项适配

- 启动与修改快捷键时，逐条向 `GlobalHotKeyManager` 注册并捕获 `Error`；若 `Alt+A` 或 `PrintScreen` 被系统/微信等占用，不崩溃，将冲突状态记录到 `HotkeyStatus` 并在托盘提示与设置页标红告警。
- 禁用 `Ctrl+Shift+V` / `Ctrl+Shift+D` 作为全局热键，改用 `F3`（可改）作为剪贴板贴图热键，`P` / `Ctrl+T` / `Ctrl+G` 作为上下文热键。
- 启动时创建 Windows 命名互斥体 `Global\FlashCap_SingleInstance_Mutex`，若检测到已有实例则直接退出并提示（后续可扩展命名管道唤醒已有实例小窗口）。

---

## 4. 工程目录规划

```
e:\FlashCap\
├── Cargo.toml
├── FlashCap-产品功能文档.md
├── FlashCap-技术架构设计.md
└── src/
    ├── main.rs                  # 入口：单实例检查、日志、DPI 感知、启动 eframe
    ├── app.rs                   # FlashCapApp 主控制器与多视口调度
    ├── core/
    │   ├── mod.rs
    │   ├── config.rs            # TOML 配置读写、默认快捷键、保存规则
    │   ├── state.rs             # 应用状态机与捕获会话上下文
    │   ├── recorder.rs          # 后台抓帧、H.264/AAC MP4 与 GIF 编码
    │   ├── audio_capture.rs     # WASAPI 回环与麦克风音频采集
    │   ├── annotation.rs        # 标注数据结构、命中测试、拖拽缩放与撤销栈
    │   ├── rasterizer.rs        # tiny-skia / ab_glyph / 马赛克物理像素合成
    │   └── future_traits.rs     # OCR / 录屏 / 滚动长图预留 Trait
    ├── platform/
    │   ├── mod.rs
    │   ├── capture.rs           # xcap 多屏与窗口捕获 + DWM 真实边界
    │   ├── clipboard.rs         # arboard 剪贴板图像读写
    │   └── windows_util.rs      # 单实例互斥体、字体加载、提权状态辅助
    └── ui/
        ├── mod.rs
        ├── theme.rs             # 暗色/亮色样式、中文字体加载、通用组件
        ├── tray.rs              # 托盘图标生成、菜单、全局热键桥接
        ├── floating_dock.rs     # 可收纳/折叠小窗口（支持展开/收起切换）
        ├── capture_overlay.rs   # 全屏捕获覆盖层、放大镜、窗口高亮、原地标注工具栏
        ├── pin_window.rs        # 多贴图置顶独立视口（缩放/透明度/穿透/右键菜单）
        └── settings_win.rs      # 设置中心独立视口
```
