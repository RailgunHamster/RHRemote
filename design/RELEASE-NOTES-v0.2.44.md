# RHRemote 0.2.44

## Windows 服务端 0.2.37

- 优化「自动」屏幕模式下的分辨率匹配策略：若现有实体显示器或虚拟屏分辨率与当前连接客户端不一致，不再继续沿用错配屏幕，而是自动创建新的匹配分辨率 SudoVDA 虚拟屏并移除旧的 RHRemote 虚拟屏；仅当 SudoVDA 建屏失败且存在可用实体屏时才回退。
- 完善 Hyper-V、RDP、USBMMIDD、VMware、VirtualBox、QXL、VirtIO 等虚拟显示驱动识别，并在切回分辨率匹配的实体显示器且串流空闲时自动清理残留的 RHRemote 虚拟屏。

## Windows / Android 客户端 0.2.44

- 修复手动关闭串流窗口或退出串流页面时被误判为连接中断、导致客户端反复自动重连的问题：主动关闭窗口（含 `SDL_WINDOWEVENT_CLOSE` / `SDL_QUIT`）或正常结束连接（`ML_ERROR_GRACEFUL_TERMINATION`）会标记本地断开并立即解除恢复状态，避免陈旧状态或同窗口重试再次拉起连接。
- 修复 Android 在 Activity 结束回调 `Game.onPause()` 中与后台恢复状态的并发竞态。

## 其他说明

- macOS 客户端沿用 0.2.35。
