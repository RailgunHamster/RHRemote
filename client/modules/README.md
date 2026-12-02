# RHRemote-Moonlight 客户端模块

Windows、macOS 和 Android 共用 [rh-cordis v0.1.0](https://github.com/RailgunHamster/rh-cordis/tree/v0.1.0) 微内核。上游负责挂载、服务查找、热替换和卸载。RHRemote 负责校验签名、保存用户授权，并在受限的 Wasm 解释器中执行策略。三端可以继续使用 0.2.34 安装的 `.rhmod`、已选提供者和权限。

打开「设置 → 关于 → 模块管理」，选取 `.rhmod`，核对服务、发布者指纹和权限，安装后启用。每个服务可以分别选择一个提供者。启用、停用或更换提供者会影响下一次协商。正在执行的策略调用持有原版本，已经启动的会话沿用协商时取得的值。

| 服务 ABI | 调用时机 | 返回值 |
| --- | --- | --- |
| `stream.start-bitrate.v1` | 连接启用自动码率时 | Mbps，范围 1 到宿主给定的上限 |
| `stream.packet-size.v1` | 连接启用自动包长时 | 1024 字节到上限；0 表示沿用平台选择 |

两个内置官方实现见本目录的 WAT。构建客户端时编译并嵌入，首次离线运行也可使用。视频捕获、编解码、画面呈现、账号、键盘事件和剪贴板仍由原生宿主管理。模块在协商点同步调用，视频帧、音频和输入事件均走原来的原生路径。新服务需要在宿主内定义版本、校验输入及输出并接入对应调用点。

## 编写和安装第三方插件

`abi-v1.h` 给出了可从 C 或 Rust 导出的签名。插件也可以直接编写 WAT。插件包声明可选权限，用户启用时逐项授权。未授权的宽、高、帧率或网络类型传入 0。模块不能导入 WASI、网络、文件或宿主函数。每次调用都会创建新的执行实例，限制内存和指令数量；超限、异常或返回非法值时使用内置策略。

在仓库根目录运行以下示例，并将私钥保存在仅发布者能读取的目录中。密钥首建一次，同一模块的后续版本使用同一私钥并递增修订号。工具拒绝覆盖已有输出文件。

```sh
cargo run --locked -p rhremote-cordis --example rhmod -- keygen author.pk8
cargo run --locked -p rhremote-cordis --example rhmod -- manifest community.relay-saver 1 stream.start-bitrate.v1 client/modules/community-relay-saver.wat saver.json network.route-class
cargo run --locked -p rhremote-cordis --example rhmod -- sign-community saver.json author.pk8 saver.rhmod
cargo run --locked -p rhremote-cordis --example rhmod -- inspect saver.rhmod
```

安装示例后，仅勾选「连接类型」，中继连接的起始码率会限制到 2 Mbps。未授权时沿用原预算。公钥指纹用于和作者通过独立渠道提供的指纹核对。第三方包的更新由用户选取文件；同 ID 禁止更换签名发布者或使用旧修订号。

## 官方热更新

Windows/macOS 主进程与 Android 进程在启动时和运行期间每小时检查一次，遵循用户的更新源顺序及更新代理配置。官方通道独立于宿主版本，包名为 `<id>.rhmod`，发布在 CNB/GitHub 的 `cordis-v1` 标签，下载路径为相应仓库的 `releases/download/cordis-v1/<id>.rhmod`（CNB 的仓库前缀含 `/-/`）。这个标签用于模块，发布时应保留应用的正式版为 latest。

以下命令在持有发布签名凭据的 Windows 账户中为起始码率模块打包。

```powershell
./tools/package-cordis-official.ps1 -Id official.start-bitrate -Revision 2 -OutputDirectory ./candidate-modules
```

脚本在本地输出包、签名和清单，核对签名公钥和 Wasm ABI。通道只更新对应 ID 的官方 RSA 签名包。初次替换内置实现只能继承该内置服务已用的权限。已启用的模块新增权限时保留旧版。显式停用的模块在更新后保持停用；移除已下载的内置提供者也会取消该 ID 的订阅，重新手动安装可恢复。第三方的 `official.*` 标识被拒绝。

管理操作沿用应用的 `modules.*` API。三端管理页仅在用户打开时启动，在回环地址上运行十分钟；管理请求校验来源及一次会话的随机凭据。关闭后可从「关于」再次进入。
