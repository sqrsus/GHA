# GHA 最小化重构与分发开发方案

## 1. 文档目标

在保持 GHA 当前功能、界面和运行语义不变的前提下，将代码整理为更少依赖、更小源码层、更易验证和更小 Windows 分发包的形式。

本方案不以“大幅删除功能”为目标；所有变更先建立兼容性基线，再按模块边界和分发收益分阶段实施。

## 2. 现状基线

### 2.1 产品形态

GHA 是 Windows x64 本地 GitHub 加速代理，运行时同时提供：

- `443`：HTTPS 反向代理，本机 CA 签发叶证书后转发。
- `80`：HTTP 反向代理。
- `9418`：Git 协议透明中继。
- `22`：SSH 透明中继。
- `38457`：PAC 及系统代理兜底端点。
- hosts 首选接管；不可写或无管理员权限时回退 PAC 接管。
- 多源 DoH 竞速、TCP 延迟测速、候选地址排序和后台刷新。
- Windows 悬浮球：双击切换、右键菜单、拖动、自动落在主显示器右下角。

### 2.2 技术栈

- Rust 2021，`rust-version = 1.85`。
- 纯 Rust 核心，单 `gha` 二进制同时提供库、GUI、CLI 和代理引擎。
- Windows x64 MSVC 与 GNU 双交叉构建。
- Tokio 异步运行时、rustls/ring、rcgen、serde、httparse、x509-parser 和 Win32 API。
- 发布参数已采用 `opt-level = "z"`、fat LTO、单 codegen unit、`panic = "abort"`、strip。

### 2.3 顶层结构

```text
Cargo.toml             包、依赖和 Release 优化配置
Cargo.lock             可复现依赖锁定
build.rs               Windows 清单、图标和版本资源嵌入
src/                   二进制与平台无关核心
win/                   图标、清单和资源脚本
assets/                源图标资源
scripts/               Clippy 与 smoke 脚本
tests/fixtures/        RSA CA 测试夹具
.github/workflows/     Linux 检查、Windows 构建和 GitHub Release 流程
```

主要源码职责：

- `main.rs`：入口、无窗口 CLI、GUI 启停和控制台附着。
- `engine.rs`：代理生命周期、系统接管、恢复与运行事件。
- `proxy.rs`：HTTP/HTTPS/CONNECT/git/SSH 监听与字节中继。
- `resolver.rs`：地址缓存、测速排序、暖机和周期刷新。
- `dns.rs`：多源 DoH、系统 DNS、缓存和公共 IPv4 过滤。
- `certs.rs`：根证书、叶证书、信任库和 rustls 配置。
- `syscfg.rs`：hosts、WinINet、Git 配置、进程锁和崩溃恢复。
- `window.rs`：Win32 悬浮球窗口、菜单、拖动和消息循环。
- `ball.rs`：无 Win32 依赖的离线图形和旋转渲染。
- `config.rs`：域名、端口、TTL、hint 和不可持久化的端点表。
- `session.rs`：前端状态及流量统计。
- `message.rs`：HTTP 请求/响应解析与构建。
- `tls.rs`：TLS 握手与连接封装。

### 2.4 分发现状

GitHub Actions 已直接构建并发布 Windows x64 单文件 `gha.exe`；发布包是只含 `gha.exe` 的 ZIP，不包含额外运行时或安装器。这已经是较小的分发形态。

因此重构重点不是增加安装体验，而是：

1. 清理未形成实际收益的源码和依赖。
2. 降低二进制体积和构建产物的不确定性。
3. 保持单文件、无框架 GUI 和无控制台分发。
4. 用基线测试、大小门槛和真实 Windows smoke test 防止回退。

## 3. 不可破坏的兼容性契约

重构完成前后必须保持下列行为：

- 默认启动为悬浮球；不带参数、`--ui` 和 `--ball` 行为一致。
- 所有现有 CLI 参数和退出码保持兼容：`--check`、`--dns`、`--resolve`、`--pac`、`--recover`、`--run`、`--spin`、`--selftest`、`--help`。
- `443`、`80`、`9418`、`22`、`38457` 的监听语义及 hosts/PAC 动态选择不变。
- hosts 写入、冲突行保留、PAC 回退、Git proxy/sslVerify、注册表恢复保持幂等。
- 中断退出、崩溃恢复和外部修改后的系统配置不回退用户更改。
- HTTPS 证书链、叶证书复用、根证书兼容和系统信任安装语义不变。
- HTTP/CONNECT/升级协议、chunked/length framing、keep-alive 和 400/502 错误语义不变。
- 悬浮球颜色、旋转、拖动、点击穿透、右键菜单、启动位置和 DPI 缩放不变。
- 发布产物必须是 Windows x64、无外部 GUI 框架运行时、单个可执行文件。

## 4. 精简目标

按优先级定义三个目标：

1. **功能等价**：所有公开行为和恢复契约保持不变。
2. **分发最小**：发布包只保留必要的 `gha.exe` 和 SHA256 校验信息，不引入安装器、资源包或冗余 DLL。
3. **维护最小**：配置、模块和构建脚本不重复表达同一规则；平台无关逻辑继续可在 Linux/WSL 单元测试。

建议的验收指标：

- Release 二进制不超过重构前基线的同一工具链大小，优先目标为 5% 以下的回退（禁止增长超过 5%）。
- 每次功能提交都运行 host、Windows-gnu 和 Windows MSVC 检查。
- 发布 ZIP 不额外包含文档、图标或 DLL。
- 正常单次启动后没有新增持久化配置文件；现有 `cacert/`、`domains.json`、`state.json` 语义保持兼容。
- 不引入新的运行时子进程或打包依赖。

二进制大小指标以同一 Git/Release 基线为准，不把架构差异当成绝对上限。

## 5. 重构范围

### 5.1 第一阶段：建立行为基线

- 记录旧版二进制文件大小、版本、Windows/MSVC 工具链版本和交叉构建版本。
- 固化现有测试：hosts/PAC、证书、代理 framing、域名匹配、DPI 和旋转渲染。
- 增加端到端 smoke 告警：端口占用、PAC 文件、证书生成、退出恢复、重复启动。
- 发布产物增加 SHA256 和可读版本，但不能改变 ZIP 内容结构。

产出：测试清单、基线大小表、现有行为快照。

### 5.2 第二阶段：依赖和功能特性裁剪

每项裁剪必须先证明二进制或维护收益。

候选项：

- 审查 Tokio feature 是否全部实际使用，关闭未使用 feature。
- 审查 rustls/rustls-native-certs/ring/rcgen 的最小 feature。
- 检查是否能减少重复构建依赖及不必要的序列化实现。
- 保持现有依赖时，优先删除死代码、重复缓存和重复配置，不做外部依赖替换。
- 不为了减少特性而改变已部署证书、hosts 或 state 文件格式。

禁止项：

- 不删除恢复状态或加固恢复逻辑以换取体积。
- 不把系统接管改成只有 PAC 模式。
- 不把单文件 GUI 变成多可执行文件或安装器。
- 不引入 Qt、egui、托盘框架或 WebView。

### 5.3 第三阶段：模块边界整理

目标是降低重复，而不是机械拆成更多文件。

建议形成有限边界：

- `app/`：入口和运行模式。
- `net/`：DNS、resolver、proxy、TLS、HTTP message。
- `system/`：hosts、registry、Git、恢复状态。
- `cert/`：CA 和 leaf 生命周期。
- `ui/`：悬浮球、窗口和平台交互。
- `core/`：配置、域名规则和纯状态。

拆分原则：

- 每个新模块只归属一个实际职责。
- 平台无关代码优先保留在可被 Linux 测试的模块中。
- 不为了目录整齐拆出只有一个实现的小文件。
- 先按模块改导入，再物理移动文件，避免一次移动和逻辑重构混在一起。

### 5.4 第四阶段：分发打磨

- 保持只发布 `gha.exe`；ZIP 名保持现有 `gha-windows-x64.zip`。
- 发布工作流只在所有测试通过后上传资源。
- 保留现有版本号标签规则 `gha-v<版本>` 和幂等发布行为。
- 检查二进制数字签名、版本资源、`asInvoker` 清单、产品名称和图标。
- Release 说明列出文件大小和 SHA256。
- 不随包提供证书或私钥。

## 6. 推荐执行步骤

每个提交仅完成一个可审查目标：

1. 添加或补充测试，不改生产逻辑。
2. 提取重复常量或纯函数，不改模块行为。
3. 裁剪一个依赖 feature 或一个明确未用模块。
4. 运行 host test、Windows clippy、Windows 构建和 smoke。
5. 对比基线二进制大小，记录正负变化。
6. 只有完全兼容后才合并到下一阶段。

建议的提交粒度：

- 依赖清理。
- 配置合并。
- DNS/Resolver 优化。
- 代理 relay 优化。
- 证书缓存优化。
- 系统恢复整理。
- 分发工作流和尺寸度量。

## 7. 验证矩阵

### 7.1 Linux/WSL

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
scripts/smoke.sh
scripts/clippy.sh
```

### 7.2 Windows GNU交叉

```bash
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
cargo build --target x86_64-pc-windows-gnu --release
```

### 7.3 Windows MSVC发布

```bash
cargo build --release
```

### 7.4 Windows真实机

- 正常启动悬浮球，确认版本资源、图标和位置。
- 无管理员启动，确认 PAC 模式可用。
- 管理员启动，确认 hosts 模式可用。
- 双击启动/停止，确认两次恢复系统设置。
- 停止后访问普通 GitHub 页面和进行 `git`/`ssh` 操作。
- 强杀进程后运行 `gha --recover`，确认恢复旧代理设置。
- 重复启动，确认单实例锁和提示正常。
- 打开右键菜单、拖动、DPI 变化和 `--selftest`，确认界面行为。

## 8. 二进制与发布门槛

CI 新增或保留以下检查：

- release 构建成功且 `gha.exe` 非空。
- 同版本重复构建不覆盖已有 Release/tag。
- 二进制大小记录到 GitHub Step Summary。
- 与基线比较时，增长超过 5% 且无明确收益则构建失败。
- 发布 ZIP 使用确定性的单文件布局：`gha.exe` 位于 ZIP 根目录。
- 发布产物生成 SHA256 并附带到 Release Notes。

## 9. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 裁剪依赖改变 TLS/DoH 行为 | 保持 rustls/ring 与现有证书链逻辑；逐项替换并跑真实域名测试 |
| 体积优化降低 hosts/PAC 可靠性 | 不改交易式恢复顺序和状态文件格式；保留崩溃恢复测试 |
| Release profile 改坏兼容性 | 不改动 `panic=abort` 和 LTO 除非有单独回归证据 |
| GNU/MSVC 资源编译差异 | 保留 `build.rs` 双工具链逻辑和编译后 UTF-16 校验 |
| 模块移动引入平台分支回归 | 一次只移动目录，先保持内部实现不变；测试每一步 |
| 二进制增长来自工具链漂移 | 固定工具链版本或报告版本和基线，避免基线噪声 |

## 10. 完成标准

重构通过需同时满足：

- 所有现有功能和 CLI/GUI 行为保持兼容。
- 单一 `gha.exe` 分发保持不变。
- 二进制尺寸不高于已记录基线且回退受控。
- Linux、Windows GNU、Windows MSVC 和真实机 smoke 全通过。
- 无新增第三方 GUI、安装器、服务或后台常驻依赖。
- Release/tag 发布幂等性和已有 Release 不覆盖行为保持不变。
- 开发文档记录所有合并的依赖或模块裁剪决策。
