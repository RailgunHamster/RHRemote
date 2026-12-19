# RHRemote

RHRemote 同时维护远程桌面客户端 **RHRemote-Moonlight** 和主机端 **RHRemote-Sunshine**，保留 Moonlight、Sunshine 的来源与许可。

`client/` 包含 Windows、Android、共用资源与客户端 Rust crate；`server/` 包含 Sunshine 源码与 Rust 主机扩展。Sunshine 通过 Git subtree 纳入源码，官方更新使用三方合并，项目修改单独提交；Moonlight 保留固定参考版本和集成补丁。构建说明见 [客户端](client/NATIVE.md) 与 [服务端](server/README.md)。

- Windows：Rust + Slint 界面，Moonlight Qt 接收、硬件解码与 SDL 渲染。
- Android：原生 View + Java，MediaCodec 解码与 Surface 呈现。
- Ubuntu 24.04 amd64 / X11：Rust + Slint 客户端与统一服务端，分别提供 `.deb` 安装包，见 [Ubuntu 安装与使用](docs/LINUX.md)。
- 每个客户端实例 × 远程设备独立连接参数；设备支持别名、主副键补偿。
- 画面、音频、输入、网络、高级五类连接设置；支持静音、音量、触控板、直接点击、捏合缩放与双指滚动。
- WebDAV 支持 HTTP / HTTPS；自动同步可选 5、15、30、60 分钟。密码及配对密钥留在本机。
- Windows 使用 Velopack 更新，Android 下载 APK 后由用户确认安装；默认使用 CNB，失败时自动尝试 GitHub。

## 下载

[CNB 发布页](https://cnb.cool/railgunhamster/RHRemote/-/releases) · [GitHub 发布页](https://github.com/RailgunHamster/RHRemote/releases)

Windows 使用 `RHRemote-win-Setup.exe` 安装，或解压 Portable.zip 后运行。Android 使用 arm64-v8a APK，包名为 `com.rhremote.client`，可与原版 Moonlight 并存。升级保留同一应用身份和签名，不要先卸载。

当前 Windows / Android 正式版为 v0.2.46，默认从 CNB 更新，可在“设置 → 更新 → 首选更新源”选择 GitHub；首选源失败时自动尝试另一来源。Ubuntu 使用 `.deb` 手动覆盖升级。Windows 左侧直接显示设备列表，右侧显示详情或设置，并支持同时打开不同服务器的独立远程窗口（[多会话说明](docs/WINDOWS-MULTISESSION.md)）；Android 按可用宽度切换分栏或列表／详情页面。Android 沿用已有签名，Windows 尚无代码签名证书。待验收项见 [TODO](TODO.md)。

后续版本只维护 CNB 和 GitHub。共享目录仅保留一套支持在线更新的 Windows / Android 首次安装包，不再逐版复制或保存预览包，见[发布渠道与共享目录规则](docs/CNB-RELEASES.md#发布渠道与共享目录)。

串流中打开顶部 **控制 → 悬浮键盘**，可显示沿屏幕边缘排列的半透明按键：方向键在右下，Tab / Shift+Tab 在左侧，Esc、Backspace、Del、Enter 在边缘，空白区域允许操作远程画面。开关默认关闭，支持 Windows、Android 与 X11 客户端。完整键盘的字母、数字和标点键在右上角预览 Shift 字符。点选任一 Shift 后预览高亮，发送一个按键或再次点选 Shift 后恢复。提示按美式键盘布局显示，实际输入由远端布局和输入法决定。

开发中的快捷键与屏幕切换支持 Windows / Android：Ctrl+Alt+Delete、Ctrl+Alt+方向键、Alt+Tab、任务管理器、常见编辑快捷键，以及 Win+Shift+左／右移动远程窗口。Windows 控制栏悬浮在串流窗口顶部，可收起为小开关；Android 顶部固定开关展开“操作 / 屏幕 / 声音”分类面板，按钮按宽度排列为两列或三列，长内容纵向滚动。每个操作都有对应动作接口。

Windows 对已经显示过首帧的意外中断自动恢复，最多连续尝试 3 次、限时 60 秒；主动断开或关闭窗口不会重连。重试保留连接参数和实时声音设置，第一次重试复用选屏信息，后续失败再重新查询主机。受控客户端不会等待底层错误对话框确认。

被控端使用统一的 RHRemote-Sunshine Windows 服务：Rust 服务按已有配对鉴权，提供屏幕管理和安全操作接口，并管理 Sunshine 串流进程。安装包中的 `install-server.ps1 -SourceDirectory <解压目录>` 在管理员 PowerShell 中替换原 `SunshineService`，保留原配置、证书、配对和应用列表，验证成功后移除旧 RHRemoteHost 独立服务。47995 接口复用已有 Sunshine 配对证书，局域网防火墙规则随包安装；Windows 的服务发送安全操作序列策略沿用原设置。安装失败会自动回滚，手工回滚和构建说明见 [服务端](server/README.md)。

虚拟屏由安装包随附的 SudoVDA IDD 驱动托管，支持任意自定义分辨率并在无实体屏幕时按需拉起；不会接管其他程序的虚拟屏。自动选择依赖 Windows 报告的屏幕可用状态：有些显示器关电源后仍被 Windows 视为连接，此时客户端仍可手动选择虚拟屏。实体屏的分辨率、位置和主屏状态不随客户端调整。

Windows 和 Android 客户端在建立连接时读取本地屏幕当前的像素尺寸和方向。`auto` 模式下仅当实体物理屏与客户端当前屏幕分辨率一致时直接复用实体屏（虚拟机/远程显示适配器如 Hyper-V 也归类为虚拟屏），否则自动创建或替换成匹配分辨率的 RHRemote 虚拟屏并移除旧虚拟屏。已安装的 Windows 统一主机每 10 秒检查一次 Sunshine。所有 Moonlight 会话结束且连续空闲五分钟后，主机自动移除自己的虚拟屏。建屏后未开始串流也会回收。重连、准备连接或无法确认会话状态时会重新计时。

统一包已包含枚举物理屏、自动选屏和虚拟屏管理。旧版官方 Sunshine 加独立主机组件的协议仍兼容。Android 屏幕页显示服务端返回的物理屏与虚拟屏；组件缺失或连接失败时显示具体错误。旧版平板部署的虚拟屏归属记录会从系统盘或组件所在工具盘迁移，不假设工具都安装在 C 盘。

外网连接使用多地址自动选择与 Tailscale 直连 / 中继，设置页提供“网络”分类和分阶段诊断。两端保持 Tailscale 已连接，主机更新后包含相应连接规则。说明见 [外网连接与诊断](design/NETWORK.md)，当前优先级与待验收项见 [TODO](TODO.md)。

## 构建与接口

固定上游版本、依赖及构建说明见 [client/NATIVE.md](client/NATIVE.md) 和 [client/README.md](client/README.md)。Windows 需要 Rust 1.92.0、Qt 6.7.2 / MSVC；Android 使用原生 Java 与固定 Moonlight Android v12.2 源码。

```powershell
.\tools\build-rust-windows.ps1
.\tools\build-android.ps1 -BuildTests
```

脚本默认使用开发环境路径；可通过 SourceDir、QtDir 等参数指定已有上游源码和依赖目录。

Ubuntu 24.04 amd64 请先[准备 Linux 构建依赖](docs/LINUX.md#从源码构建)，再运行 `bash tools/build-linux.sh`。两个安装包位于 `dist/ubuntu-<版本>/`。在 Xorg 会话中，客户端运行 `rhremote`，服务端运行 `rhremote-server open`。

产品按钮与本地 HTTP API 使用同一个操作分发器，见 [API 与同步协议](design/API.md)。测试模式记录连接各阶段及逐帧元数据，见 [Statistics](design/STATISTICS.md)。诊断数据、真实设备快照、账号、配对证书、私钥与令牌不属于源码或发布包。

Sunshine 官方更新使用 `tools/update-sunshine.ps1 -Ref <官方 tag 或 commit>`，随后审查冲突、同步依赖并构建验证。已有启动修复和品牌调整是官方基准之后的普通提交；脚本不覆盖本地改动。Rust 服务管理逻辑保存在上游目录之外，统一安装包直接构建维护源码。完整说明及本地构建命令见 [server/README.md](server/README.md)。

## 许可

基于 Moonlight Qt、Moonlight Android、Sunshine 及其依赖，保留原有版权、NOTICE 和各组件许可证。Sunshine 的官方基准记录在 `server/UPSTREAM.json`，原始许可和 NOTICE 留在 `server/sunshine/`。客户端许可见 [LICENSE](LICENSE)。本项目不代表 Moonlight 或 Sunshine 官方构建。

选中设备后，详情中的“上移 / 下移”调整显示顺序，立即保存，并随 WebDAV 配置同步到其他客户端。刷新和重启保持顺序；同时修改产生冲突时可选择保留哪一端。
