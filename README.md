# gha (Rust)

Windows x64 上加速 GitHub 访问的本地代理，是 Python 版 `~/ghx` 的逐模块 Rust 重写。

行为与关键逻辑对齐 Python 原版，只在 3 处做了有意的缺陷修复（见
[与 Python 版的差异](#与-python-版的差异)）。`cacert/`、`usage.json`、
`endpoints.json` 沿用同一布局，放进旧目录可以直接复用根证书；`state.json` 是例外，
它现在只服务本版，不再迁移 Python 版遗留的字段（见 [状态目录](#4-状态目录)）。

---

## 1. 它做什么

`gha` 在本机同时扮演四个角色，全部监听 `127.0.0.1`：

| 端口 | 用途 | 说明 |
|------|------|------|
| 443  | HTTPS 反向代理 | 用本机 CA 现场签发 `github.com` 等域名的叶子证书，解密后再用 rustls 转发到实测最快的 IP |
| 80   | HTTP 反向代理 | 同上的明文版本，并兜住 `*.github.com` 的跳转 |
| 9418 | git 协议 | `git://` 直连时的透明中继 |
| 22   | SSH | `ssh -T git@github.com` 的透明中继 |
| 38457 | 系统代理（PAC 兜底） | 只在 hosts 写不进去时启用，服务 `/proxy.pac` |

两条接管路径，按可用性自动选择：

1. **hosts 接管（首选）**——把核心域名写到 `hosts` 里指向 `127.0.0.1`，系统无感；
2. **PAC 兜底**——`hosts` 不可写或无管理员权限时，改 WinINet 的 `AutoConfigURL`
   指向本地 PAC，只对 `github.com` / `githubusercontent.com` 等域名生效。

加速的核心是「换掉 DNS 解析结果」：内置多个公共 DoH 源（阿里、DNSPod、Cloudflare、
Google）并发竞速取最优结果，再对候选 IP 做 TCP 建连测速排序，把最快的前 3 个写进
`hosts` 与内部地址表。

---

## 2. 环境与交叉编译

目标平台只有 **Windows x64**。产物有两条构建路径：CI 用 MSVC 目标，本地（Windows
或 WSL 交叉）用 `x86_64-pc-windows-gnu`；两者行为一致，只差链接器。

### 2.1 一次性准备

```bash
# rustup 目标
rustup target add x86_64-pc-windows-gnu

# mingw 工具链（链接器 + windres，后者用于嵌入清单）
sudo apt-get install -y gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64
```

验证：

```bash
x86_64-w64-mingw32-gcc --version      # 14.x
x86_64-w64-mingw32-windres --version  # 2.44+
```

**不需要** `cmake` / `nasm`：TLS 后端固定用 `ring`，不用 `aws-lc-rs`。

### 2.2 构建

`/mnt/*` 上走 cargo 的增量编译会慢一个数量级，所以在那类路径下构建时把产物目录
指到 WSL 家目录；仓库在本地磁盘上则无所谓，直接 `cargo build` 即可：

```bash
cd <仓库根目录>
export CARGO_TARGET_DIR=$HOME/gha-rs-target   # 可选，只在 /mnt 上构建时值得

cargo build --target x86_64-pc-windows-gnu --release
# → $CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/gha.exe
```

也可以只在命令行里指定一次：

```bash
CARGO_TARGET_DIR=~/gha-rs-target \
  cargo build --target x86_64-pc-windows-gnu --release
```

CI（`windows-latest`）不交叉编译，直接用 MSVC 目标 `cargo build --release`。

### 2.3 清单与体积

`build.rs` 在 **release + windows target** 时编译 `win/gha.rc`（清单 + 图标 + 版本块）。
两条工具链都走「先编译资源对象再交给链接器」这一条路：本地 GNU 交叉构建用
`x86_64-w64-mingw32-windres`，CI 的 MSVC 构建用 Windows SDK 的 `rc.exe`。
**不用** `/MANIFESTINPUT`：MSVC 的 `link.exe` 只认紧跟在自身 `/MANIFEST:EMBED` 之后
的那个参数，而 cargo 不保证相邻，早期 CI 因此静默丢过清单（LNK4044）。

清单内容是：

* `asInvoker` —— 双击不提权，hosts 写不进去时自动退回 PAC；需要写 hosts 的那次提权
  只在用户主动选择时经 `runas` 触发一次 UAC；
* `permonitorv2` —— 多显示器 DPI 感知；
* `longPathAware` —— 长路径。

`win/gha.rc` 是 UTF-8，中文产品名依赖文件里的 `#pragma code_page(65001)`：缺了它
`rc.exe` 和 `windres` 都会按系统 ANSI 代码页解码，任务管理器的进程名会变成乱码。
`build.rs` 编译完还会断言产物里存在 UTF-16 的 `GitHub一键加速`，否则直接构建失败。

调试构建**不**嵌清单，这样 WSL 侧的冒烟测试可以在无管理员权限下跑通「hosts 写不进 →
PAC 兜底」这条分支。校验清单是否进了 exe：

```bash
x86_64-w64-mingw32-objdump -h gha.exe | grep rsrc   # 应有 .rsrc 段
strings -el gha.exe | grep asInvoker                # -el：按 UTF-16LE 读
```

版本资源里的 `FileVersion` / `ProductVersion` 由 `build.rs` 从 `Cargo.toml` 注入，
不再有第二处需要手动 bump 的版本号。

release 产物约 **2.5 MB**（`opt-level="z"` + `lto="fat"` + `codegen-units=1` +
`panic="abort"` + `strip`）。界面只有一块分层 Win32 窗口，像素由 `src/ball.rs`
软件光栅化后用 `UpdateLayeredWindow` 提交，不链接任何 GUI 框架；此前的
egui/eframe 版本是 6.3 MB，其中约 4 MB 来自 winit/glutin/glow。

---

## 3. 命令行

不带参数启动悬浮球（打包分发时的正常用法）：界面上只有这一颗球，双击切换加速，
右键弹出「一键加速 / 停止加速、关于、退出」菜单，按住拖动可移动位置（仅本次运行
有效），球外的点击穿透给下面的窗口。每次启动都固定落在主显示器工作区的右下角、
任务栏上方——位置不写盘，所以换了显示器、改了分辨率或缩放比例都不会从屏幕外找回
一个旧坐标。
其余子命令都是无窗口的验证入口，用来在 WSL 里跑同一套代码路径：

```
gha                启动悬浮球
gha --spin         只显示加速中的旋转效果，不接管系统设置（检查动画用）
gha --check        状态目录、端口占用、根证书指纹、hosts 状态
gha --dns HOST     跑一次多源 DoH 竞速
gha --resolve HOST 解析并按 TCP 时延排序，打印候选地址
gha --pac          打印当前会生成的 PAC 脚本
gha --recover      还原上次异常退出遗留的系统设置
gha --run          不显示窗口直接开始加速（Ctrl+C 停止）
gha --selftest     打开悬浮球并在 2 秒后自动关闭（无人工干预的冒烟测试）
```

退出码：`0` 成功，`1` 运行失败（如 DNS 全部失败），`2` 参数错误。

---

## 4. 状态目录

默认是 **exe 所在目录**，`GHX_HOME` 环境变量可覆盖（测试与冒烟脚本靠它隔离）：

```
<exe 目录或 $GHX_HOME>/
  cacert/
    ghx.crt           根证书（首次启动生成，装进「受信任的根证书颁发机构」）
    ghx.key           根证书私钥
    <host>.crt/.key   每个域名的叶子证书，300 天后按 mtime 自动重签
  endpoints.json      每域名的候选地址表 + TTL
  usage.json          累计流量与请求数
  domains.json        可选的域名提示（外部注入，只读）
  state.json          接管快照，崩溃后由 --recover / 下次启动还原
```

`cacert/`、`usage.json`、`endpoints.json` 与 Python 版同布局；把 Rust 版 exe 丢进
Python 版原来的目录就能直接复用根证书——Rust 版能反序列化 openssl 生成的 RSA
PKCS#8 私钥，老用户不需要重装 CA。

`state.json` 不再与 Python 版互读：它只记录本版接管过什么——`override` 的原值、
PAC 快照、per-URL `sslVerify` 快照，以及 `override_applied` 这类"这次到底写没写"的
标记。旧版遗留的全局开关字段已经删除。

---

## 5. 与 Python 版的差异

除了「其余 1:1」，这里有 3 处是**有意**的行为修正：

### 5.1 异常退出强制回滚

Python 版把恢复逻辑写在正常退出路径上，进程被强杀（任务管理器 / 断电）后 hosts 与
注册表改动会永久残留。Rust 版把接管包装成 `engine::Takeover`，`Drop` 里无条件调用
`restore()`，并保证幂等；同时保留 `state.json` 快照，下次启动先 `recover_from_state()`
再重新接管，双重保险。

### 5.2 `state.json` 先落盘再改系统

Python 版的顺序是「改 hosts → 写 state.json」，中间有一个窗口：hosts 已被改写但快照
还没落盘，此刻崩溃就再也还原不回去（`state.json` 缺失 → 无法判断原值）。

Rust 版 `Takeover::begin` 分三段：**快照 → 落盘 → 应用**。任何一段失败都直接回滚，
不留下半套改动。

### 5.3 git 用 per-URL `sslVerify`

Python 版为了让自签证书的 `https://github.com` 能过 git 的校验，写的是全局
`http.sslverify=false`——这会连带把用户访问**其他**站点的校验也关掉，且退出时依赖
「记录过哪些键」才能恢复。

Rust 版改成两条 per-URL 键：

```
http.https://github.com/.sslVerify = false
http.https://api.github.com/.sslVerify = false
```

作用域精确到域名，其他仓库不受影响。

---

## 6. 与 Python 版的实现对应

| Python | Rust | 关键实现差异 |
|--------|------|--------------|
| `config.py` | `src/config.rs` | 域名规则按「段数 + 逆序」排序，`*` 不跨点 |
| `store.py` | `src/store.rs` | 原子写 + 5 秒节流，`save(force)` 语义保留 |
| `dnsclient.py` | `src/dns.rs` | DoH 多源并发，首个非空结果胜出，其余取消 |
| `resolver.py` | `src/resolver.rs` | 冷启动超时 12s，TTL 按成功/失败分档 |
| `certs.py` | `src/certs.rs` | **进程内签发**（rcgen + ring），不再 fork openssl |
| `tlsio.py` | `src/tls.rs` | `LazyConfigAcceptor` 替代 `ssl.MemoryBIO` 回灌 |
| `server.py` | `src/proxy/` | 逐字节中继，头名头值保持 `Vec<u8>` 不转字符串 |
| `syscfg.py` | `src/syscfg.rs` | hosts 原地读写，保留 BOM / utf-8 / gbk / cp1252 |
| `main.py` | `src/engine.rs` + `src/window.rs` | 悬浮球是分层 Win32 窗口，`src/ball.rs` 光栅化，`src/session.rs` 放前端状态 |
| —— | `src/http1.rs`, `src/net.rs` | 拆出来的 HTTP/1.1 头解析与 IP 判定 |

几个容易踩的点，代码里都有注释：

* **ALPN 必须留空**。rustls 默认协商 `h2`，一协商成功上游就切 HTTP/2，而中继层只懂
  HTTP/1.1，请求会当场挂住。
* **`github.com` / `api.github.com` 用 `enable_sni = false`**。Python 版对这两个域传
  `server_hostname=None`，rustls 侧对应的是 per-config 的 `enable_sni` 开关，不是
  「不传 SNI 字符串」。
* **证书链要验、名称可放宽**。上游换 IP 后证书 SAN 仍写 `github.com`，但 `hosts`
  指向 `127.0.0.1`，所以自定义 `ServerCertVerifier` 只吞 `NotValidForName`，链校验
  仍然走 `WebPkiServerVerifier`。
* **不用 hyper**。头字段要逐字节保持原样（含大小写、顺序、重复头），只剥 7 个
  hop-by-hop 头。

---

## 7. 测试

```bash
# 主机侧（Linux）：单元测试 + 中继端到端测试
cargo test

# 两个目标的 clippy 都要零警告
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

`scripts/clippy.sh` 一次跑完两个目标；`scripts/smoke.sh` 在隔离的 `GHX_HOME` 下跑
一遍 CLI 和一次完整接管，二进制默认取 `target/debug/gha`（可用 `CARGO_TARGET_DIR`
或第一个参数覆盖）。CI 在 `ubuntu-latest` 上跑 `cargo test` 与 clippy，在
`windows-latest` 上构建 release，发布不再与验证脱节。

测试里有起真实 TCP 监听的回环中继集成测试（反向代理、`101` 透传、chunked 中继、
CONNECT 隧道、同连接二次请求，以及非法 body framing 直接 400、不触达上游）。

前端只有 `src/window.rs` 带 `#[cfg(windows)]`；`ball` / `session` 都是
纯 std，所以核心可以在 Linux 主机上跑测试。

球的位置也在这一层：启动时用 `MonitorFromPoint(MONITOR_DEFAULTTOPRIMARY)` 取主
显示器，读它的 `rcWork`（已扣掉任务栏）后把球摆在右下角，边距按 DPI 缩放；不再
记录上次拖到哪儿，因此多显示器插拔、分辨率或缩放变化都不会把它留在屏幕外。

---

## 8. 目录结构

```
ghx-rs/
  Cargo.toml
  build.rs                 release + windows 时编译 win/gha.rc，版本取自 Cargo.toml
  assets/
    icon.png               图标的源素材，不参与构建（ICO 需手工重生成）
  win/
    gha.manifest           asInvoker / DPI / longPathAware
    gha.rc                 RT_MANIFEST + ICON + VERSIONINFO（UTF-8，code_page 65001）
    gha.ico                16..256 共 10 档的应用图标
  scripts/
    smoke.sh               WSL 侧端到端冒烟（隔离 GHX_HOME）
    clippy.sh              两个目标的 clippy
  src/
    main.rs                CLI 分发 + hide_own_console
    lib.rs                 模块声明 + 日志 sink
    config.rs              常量、域名规则、端口挑选
    store.rs               usage.json / endpoints.json
    dns.rs                 多源 DoH 竞速
    resolver.rs            地址表 + 时延排序 + 后台刷新
    http1.rs               HTTP/1.1 头解析（DoH 也用它）
    net.rs                 public IPv4 / 字面量 IP 判定
    certs.rs               CA 与叶子证书签发、信任安装
    tls.rs                 ClientHello 嗅探、TLS 双向流
    proxy/
      mod.rs               五个监听器与分发
      relay.rs             反向代理、请求体中继、CONNECT 隧道
      message.rs           HTTP/1.1 报文解析、framing 校验、统计
    syscfg.rs              hosts / 注册表 / git 接管
    engine.rs              启动顺序、Takeover RAII、recover
    ball.rs                软件光栅化：球体光照、经线、动画帧
    session.rs             前端状态：阶段、菜单文案、吞吐平滑
    window.rs              分层窗口、消息循环、双击 / 右键 / 拖拽
  tests/fixtures/
    rsa-ca.crt, rsa-ca.key openssl 生成的根证书样本（复用兼容性测试）
```
