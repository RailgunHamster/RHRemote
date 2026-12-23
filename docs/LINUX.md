# Ubuntu 支持

支持 Ubuntu 24.04 amd64 的 X11 会话，包含 RHRemote-Moonlight 客户端和 RHRemote-Sunshine 服务端。可以只安装一端，也可以在同一台机器上安装两端，分别访问其他电脑。Wayland、其他发行版和 ARM 尚未验证。

## 安装

在构建产物目录中核对校验值。下面用当前源码版本 0.2.47 举例，按需选择其中一个安装包，或一起安装。

```sh
sha256sum --check --ignore-missing SHA256SUMS.txt
sudo apt install ./rhremote-client_0.2.47_ubuntu24.04_amd64.deb ./rhremote-server_0.2.47_ubuntu24.04_amd64.deb
```

客户端从应用菜单的 **RHRemote-Moonlight** 启动，或运行 `rhremote`。Ubuntu 软件包通过 `apt install ./新版.deb` 覆盖升级，保留用户配置；此安装方式没有接入 Velopack AppImage 自动替换。

在客户端添加另一台主机的 IP 地址，选择配对，在主机管理网页的 PIN 页面确认对应请求并输入客户端显示的 PIN。连接前可在设备设置中选择解码器和编码格式。没有硬件加速时，建议先用 H.264、软件解码、1280×720、30 FPS 测试。

WebDAV 密码使用登录会话的 Secret Service 密钥环。自定义 Openbox 等桌面会话需要启动并解锁兼容的密钥环；客户端软件包已包含 gnome-keyring 依赖。

升级客户端前先正常退出客户端。升级服务端时先运行 `rhremote-server stop`，安装新版后在同一 X11 环境运行 `rhremote-server start`；软件包不会自动中断正在使用的串流，也不会替换正在运行的进程。

## 服务端

在登录页选择 **Ubuntu on Xorg**，登录后运行 `rhremote-server open`。它启动当前用户的统一服务并打开 `https://localhost:47990/`。首次使用在网页设置管理账号，然后从客户端添加服务器地址并配对。

```sh
rhremote-server start
rhremote-server status
rhremote-server enable   # 随 systemd 图形会话启动
rhremote-server stop
rhremote-server disable  # 停止并关闭自启动
journalctl --user -u rhremote-sunshine -n 50
```

服务端和客户端默认分别使用 `${XDG_CONFIG_HOME:-$HOME/.config}/sunshine` 和 `${XDG_CONFIG_HOME:-$HOME/.config}/rhremote`，忽略相对路径的 XDG 覆盖值。启动器保留原有配置和配对，统一服务在运行时指定 X11 捕获。安装不会自动停止其他 Sunshine 实例。请先处理端口冲突，客户端需要能访问 Sunshine 串流端口以及配对扩展接口 47995。

切换服务端配置目录前先执行 `rhremote-server stop`。用 `RHREMOTE_SUNSHINE_CONFIG="/绝对路径" rhremote-server enable` 选择并保存目录，重新登录后沿用。目录选择记录位于 `~/.config/rhremote-server/directory.json`。只运行 `start` 时不会改写记录。自定义路径不能含有 `#`、`=` 或换行。

服务端优先使用 `/dev/uinput`。当普通桌面用户没有读写权限时，如果 X11 服务器开启了 XTEST 扩展，键鼠会自动使用 XTEST。此时没有原生触控和手柄保证。两者都不可用时，请确认已登录 Xorg 并检查设备权限。仅靠 XWayland 不能启动服务端。

## 无桌面 Ubuntu Server 的独立桌面

可选的独立 Xorg 桌面使用 dummy 显示驱动，适用于没有其他图形会话的专用服务器。桌面版 Ubuntu 使用已有的 Xorg 会话；本轮不支持独立桌面与其他图形会话同时运行，检测到已有 X11 会话时会拒绝初始化或启动独立桌面服务。先安装依赖，再为实际使用远程服务的普通用户执行一次初始化；显示编号必须尚未使用：

```sh
sudo apt install xserver-xorg-video-dummy openbox xauth x11-xserver-utils acl
sudo rhremote-headless --user "$USER" --display 99
export DISPLAY=:99
export XAUTHORITY="$HOME/.config/rhremote-headless/Xauthority"
export XDG_SESSION_TYPE=x11
export RHREMOTE_HEADLESS=1
rhremote-server enable
```

独立桌面初始为 1920×1080。客户端可以选择较低的串流分辨率；本轮没有实现根据平板横竖屏自动创建任意 X11 显示模式。初始化脚本启用指定用户的 linger、独立 Xorg 和 Openbox 服务，X11 TCP 监听关闭，授权 cookie 保存在用户私有文件中。只配置它创建的独立桌面，不修改已有物理显示器布局。

## 悬浮按键

串流出画面后，打开顶部 **控制**，启用 **悬浮键盘**；面板收起后，方向键显示在右下，Tab / Shift+Tab 显示在左侧，其他按键分布在边缘。再次打开控制面板可以关闭。按键以约 65% 不透明度显示，按键之间的空白区域允许点击远程画面。Linux 的此功能使用 X11 输入区域和窗口所属进程校验。

X11 半透明效果需要桌面合成器；本轮在 Openbox + picom 中核对了窗口透明度与输入区域。没有合成器时，按键形状和空白区域穿透仍有效，透明度由桌面环境决定。

## 从源码构建

在 Ubuntu 24.04 amd64 的 Linux 文件系统中检出代码。需要 Rust 1.92.0、PowerShell 7（`pwsh`）和 Node.js 22.22.0（含 npm）。PowerShell 用于复用固定版本 Moonlight Qt 的桌面集成补丁。其余依赖与构建命令如下。

```bash
sudo apt-get update
sudo apt-get install --no-install-recommends $(cat tools/ubuntu-build-deps.txt)
python3 -m venv .deps/ubuntu-cmake
.deps/ubuntu-cmake/bin/pip install cmake==4.3.0
export PATH="$PWD/.deps/ubuntu-cmake/bin:$PATH"
rustup toolchain install 1.92.0 --profile minimal
git submodule update --init --recursive --depth 1 --jobs 4 -- \
  server/sunshine/third-party/{glad,libdisplaydevice,libvirtualhid,lizardbyte-common,moonlight-common-c,Simple-Web-Server}
bash tools/build-linux.sh
```

脚本从客户端 Cargo 清单读取版本，在 `dist/ubuntu-<版本>/` 生成两个安装包、`SHA256SUMS.txt` 和 `packages.json`。构建不会安装或启动服务。默认最多同时运行 8 个编译任务，可用 `JOBS=3 bash tools/build-linux.sh dist/ubuntu-local` 降低内存占用并指定新目录。已有输出目录不会被覆盖。Moonlight Qt 独立检出到 `target/ubuntu-x11/`，请勿在此目录维护源码改动。Sunshine 采用仓库源码、X11 捕获和 VA-API 支持，FFmpeg 下载文件由 SHA-256 固定。

## 验证

[Ubuntu 工作流](../.github/workflows/ubuntu.yml) 在 Ubuntu 24.04 构建、安装并测试两端。手工复测时，在专用测试机上安装两个包后运行以下命令。最后一条在独立网络命名空间里启用回环接口，然后以普通用户身份启动测试。

```bash
sudo apt-get install xvfb xauth x11-utils dbus-x11 fonts-noto-cjk
python3 tools/test-linux-launcher.py
cargo test --locked -p rhremote-core -p rhremote-host -p rhremote-ui
sudo unshare --net bash -c 'ip link set lo up && exec runuser -u "$1" -- dbus-run-session -- python3 tools/test-linux-stream.py' _ "$USER"
```

串流测试要求测试用户不能写入 `/dev/uinput`，以便验证 XTEST 回退。脚本使用临时用户目录、临时配对身份和两个独立的 Xvfb 显示会话，直接运行 `rhremote-server run`，检查设备添加、配对、H.264 软件首帧、方向键按下与松开、Shift+1 输出感叹号并恢复普通数字、主动断开和正常退出。它不验证系统登录自启、物理设备输入、硬件加速、声音或跨机网络表现。旧版实机与虚拟机记录见[Ubuntu 与悬浮按键验收](../design/UBUNTU-AND-FLOATING-KEYBOARD-20261102.md)。
