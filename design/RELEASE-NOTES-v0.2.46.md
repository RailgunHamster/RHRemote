# RHRemote 0.2.46

## 悬浮键盘

- Windows、Android 和 Ubuntu 的完整键盘会在键帽右上角淡显 Shift 字符，例如 1 对应 !，/ 对应 ?，a 对应 A。
- 点选左侧或右侧 Shift 后，对应字符放大高亮，原字符淡显。发送一次按键或再次点选 Shift 后恢复。提示采用美式键盘布局，实际输入取决于远端键盘布局和输入法。

## Ubuntu 24.04 amd64

- 提供客户端和服务端两个 .deb 安装包，可单独安装或同时安装。登录时选择 Ubuntu on Xorg，客户端运行 `rhremote`，服务端运行 `rhremote-server open`。
- 服务端使用 X11 捕获。没有 /dev/uinput 权限时可通过 XTEST 使用键鼠。升级请手动安装新版 .deb。

## 其他平台

- Windows 服务端沿用 0.2.38，macOS 客户端沿用 0.2.35。
