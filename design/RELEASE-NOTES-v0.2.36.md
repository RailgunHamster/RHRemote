# RHRemote 0.2.36

## Windows 服务端（0.2.30）

- 将 Windows 虚拟显示器驱动由 Amyuni（usbmmidd）替换为原生集成的 SudoVDA（1.10.9.289），由 Rust 宿主进程直接通过 SetupAPI 与 DeviceIoControl 管理虚拟屏生命周期与看门狗心跳，无需物理显示器即可稳定建立与切换虚拟屏。
- 新增幽灵物理显示器过滤（识别强置可用或缺少监视器路径的无效物理输出），避免物理显示器关闭或断开时阻塞自动虚拟屏切换与分辨率调整。
- 安装脚本自动安装并校验 SudoVDA 驱动，彻底移除旧版 `amyuni-vdd.ps1` 脚本。

## Windows、macOS 和 Android 客户端

- 本次提供 Windows x64（0.2.36）与 Android arm64（0.2.36）更新包；macOS Apple Silicon 沿用 0.2.35（未变更）。Windows 服务端自动更新源升级至 0.2.30。
