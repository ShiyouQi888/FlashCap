<div align="center">
  <img src="assets/flashcap-logo-full.png" alt="FlashCap 标志" width="680">
  <p><strong>Windows 截图、标注与轻量录屏工具</strong></p>
  <p>Capture · Annotate · Record · Organize</p>
  <p>
    <a href="https://github.com/ShiyouQi888/FlashCap/releases/latest">下载 Windows 版本</a>
    · <a href="#功能概览">功能概览</a>
    · <a href="#快速开始">快速开始</a>
    · <a href="#许可与授权">许可与授权</a>
  </p>
  <p>
    <img alt="Windows 10 / 11" src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D4?logo=windows">
    <img alt="Rust Edition 2024" src="https://img.shields.io/badge/Rust-Edition%202024-000000?logo=rust">
    <img alt="Version 0.3.2" src="https://img.shields.io/badge/version-0.3.2-6257D9">
    <a href="./LICENSE"><img alt="Personal research license" src="https://img.shields.io/badge/license-personal%20research-orange"></a>
  </p>
</div>

FlashCap 是一款面向 Windows 的桌面截图与屏幕录制工具。它把捕获、标注、文字识别、贴图和文件整理放在一个轻量工作流中，主要功能均在本机完成。

## 功能概览

### 截图与标注

- 支持区域、窗口、当前显示器和多显示器截图，并适配混合 DPI 环境。
- 滚动长截图提供接缝预览和手动校准，适合网页与长内容采集。
- 提供矩形、椭圆、箭头、画笔、荧光笔、文字和马赛克工具，支持撤销与重做。
- 支持文字或图片水印，可在保存前预览并应用到导出结果。
- 截图可复制到剪贴板、快速保存、另存为或置顶为贴图。

### 屏幕录制

- 可选择全屏、区域、窗口或常用尺寸预设。尺寸预设支持鼠标跟随预览，选区限制在当前显示器内。
- 录制前提供 3 秒倒计时，录制中可暂停、继续和结束。
- MP4 使用 H.264 画面与 AAC 音轨，可独立开关系统声音和麦克风；GIF 仅包含画面。
- 系统声音默认开启，麦克风默认关闭。麦克风使用 Windows 默认输入设备，采集权限由系统隐私设置控制。

### OCR 与文件管理

- 使用 Windows 本地 OCR 引擎识别截图文字，可复制识别结果或将文字加入标注。
- 文件管理页集中查看截图与录屏，支持搜索、筛选、播放、回收站和恢复。
- MP4 与 GIF 可在应用内预览画面；应用内预览暂不播放音轨，带声音的 MP4 可用系统播放器播放。
- 悬浮 Dock 提供截图、录屏、贴图、文件管理和设置入口，可拖动、折叠并调整透明度。

### 外观与隐私

- 设置中心支持浅色与深色主题，默认使用浅色主题。
- 截图、录屏和 OCR 在本机处理，应用不会将屏幕内容上传到云端。
- 配置、历史记录和录屏索引保存在本机用户目录。

## 快速开始

### 下载运行

1. 前往 [GitHub Releases](https://github.com/ShiyouQi888/FlashCap/releases/latest) 下载 Windows x64 压缩包。
2. 解压后运行 `FlashCap.exe`，无需安装向导。
3. 首次启动后，可从悬浮 Dock、系统托盘或全局快捷键打开功能。

当前发布包为 `FlashCap-v0.3.2-windows-x64.zip`，包含可执行文件、README 与许可证。

v0.3.2 录屏改进：
- 输出视频严格按设定帧率恒定帧率（CFR）写入：帧率等于设置值（如 30fps 视频即 30.00fps）；编码偶发跟不上时用重复帧补位，不再出现帧率不足或变速。
- 提高编码吞吐：启用 openh264 多线程切片编码，修复 1080p 下帧率偏低。
- 提高录屏时长上限：MP4 从 15 分钟提到 60 分钟，并加长预设档位。

v0.3.1 录屏改进：
- 修复录制帧率不足、画面卡顿：抓帧与编码拆分到两个线程并行执行（此前串行导致 1080p 下仅约 22fps），并按设定帧率节拍抓屏，实测帧率明显提升。

v0.3.0 录屏改进：
- 修复视频被加速的问题：画面帧时间戳改为按真实采集时间写入，编码帧率低于设定值时画面与声音仍按真实时长播放，不再倍速。
- 提升录制画质：MP4 改用真正生效的码率控制与更精细的量化上限（画面文字与 UI 边缘更清晰，文件相应变大）；GIF 采用更精细的调色板，颜色断层减少。

### 系统要求

| 项目 | 要求 |
| --- | --- |
| 操作系统 | Windows 10 版本 2004（Build 19041）或更新版本，或 Windows 11 |
| 架构 | x86-64 |
| 运行依赖 | 无需单独安装 .NET、Python 或 FFmpeg |
| OCR | 使用 Windows 提供的本地 OCR 能力，可用语言取决于系统语言组件 |

## 快捷键

全局快捷键可在设置中心修改。若默认按键被其他程序占用，FlashCap 会提示状态并提供重新绑定入口。

| 快捷键 | 功能 |
| --- | --- |
| `F1` | 区域或窗口截图 |
| `F2` | 打开录屏范围与参数选项 |
| `F3` | 将剪贴板图像置顶为贴图 |
| `F4` | 全屏截图 |
| `F5` | 窗口截图 |

捕获与编辑期间还支持 `V` 选择、`R` 矩形、`O` 椭圆、`A` 箭头、`B` 画笔、`H` 荧光笔、`T` 文字、`M` 马赛克、`Ctrl+Z` 撤销和 `Ctrl+Y` 重做。

## 构建

### 开发环境

- Rust 稳定版，支持 Rust 2024 Edition
- Windows MSVC 工具链
- Visual Studio Build Tools 中的“使用 C++ 的桌面开发”组件

### 本地构建

```powershell
git clone https://github.com/ShiyouQi888/FlashCap.git
cd FlashCap
cargo run
```

构建发布版本：

```powershell
cargo build --release
```

可执行文件生成在 `target\release\flashcap.exe`。提交前可运行以下检查：

```powershell
cargo fmt --check
cargo check
cargo test
```

## 本地数据

FlashCap 不要求注册账号。主要数据保存在当前 Windows 用户目录中。

| 数据 | 默认位置 |
| --- | --- |
| 配置文件 | `%APPDATA%\flashcap\FlashCap\config\config.toml` |
| 截图历史 | `%LOCALAPPDATA%\flashcap\FlashCap\history\` |
| 录屏索引与回收站 | `%LOCALAPPDATA%\flashcap\FlashCap\recordings\` |
| 剪贴板恢复文件 | `%LOCALAPPDATA%\flashcap\FlashCap\recovery\` |
| 默认保存目录 | `%USERPROFILE%\Pictures\FlashCap` |

截图与视频文件可以在设置中心修改保存目录。删除配置文件会在下次启动时重新生成默认设置，删除历史索引目录不会自动删除已另存到其他位置的文件。

## 兼容性与已知限制

- DRM 视频、安全桌面和部分独占全屏内容可能无法正常捕获。
- 标准权限下，部分管理员窗口受 Windows UIPI 限制。可在系统偏好中请求以管理员身份重启。
- 滚动长截图依赖目标页面可滚动。动态列表、懒加载和持续变化的内容可能需要手动调整接缝。
- 应用内媒体预览只播放画面。MP4 文件本身包含已启用的 AAC 音轨，可使用系统播放器播放声音。
- 系统声音通过默认播放设备的 WASAPI 回环采集；麦克风通过默认输入设备采集，是否可用受 Windows 麦克风隐私权限影响。
- 当前仅提供 Windows x86-64 版本，尚未提供 macOS 或 Linux 构建。

## 项目结构

```text
src/
├── app.rs       应用状态、窗口调度与命令分发
├── core/        截图、标注、录制、OCR、历史记录与配置
├── platform/    Windows 捕获、剪贴板、热键与系统集成
└── ui/          Dock、编辑器、录屏、文件管理与设置界面
assets/          应用图标与品牌标志
dist/            Windows 发布包
```

## 许可与授权

FlashCap 源代码公开，依仓库中的[个人研究与非商业使用许可](./LICENSE)授权。该许可允许个人为学习、研究、评估和非商业目的查看、构建、运行及修改项目。

商业使用、企业部署、集成到商业产品或服务、收费分发等用途，需要事先联系作者并取得书面授权。

由于本许可明确限制商业用途，它属于自定义的非商业源代码许可，不是 OSI 批准的标准开源许可证。OSI 的[开源定义](https://opensource.org/osd)要求许可证不得限制商业等特定领域的使用。第三方依赖仍分别遵循其各自许可证。

商业授权与其他许可咨询可联系作者：

- 邮箱：[blacklaw@foxmail.com](mailto:blacklaw@foxmail.com)
- 微信：`BEISHAN5678`

未经许可，请勿将 FlashCap 用于商业场景或移除项目中的版权与许可声明。完整条款以 [LICENSE](./LICENSE) 为准。

---

<div align="center">
  <sub>FlashCap · Capture locally, work efficiently.</sub>
</div>
