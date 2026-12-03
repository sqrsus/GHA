# GHA 网络加速器

GHA 是从 [BeyondDimension/SteamTools](https://github.com/BeyondDimension/SteamTools) v2.6.7（commit `0286ed1`）中剥离出的**仅网络加速**可编译运行版本，并在其上做了三件事：合并为单页界面、移除游戏加速与全部 Steam 相关内容、去掉脚本注入链路。原始仓库保留在同级的 `../SteamTools/`，未做任何修改。

- 目标框架：`net8.0`；界面：Avalonia 0.10.12 + FluentAvalonia（分叉源码）
- 唯一产物：`GHA.exe`（win-x64 单文件、自包含、压缩），与 `appsettings.json` / `rules.json` / `groups.json` 并列
- 仓库：`sqrsus/GHA`

## 一、命名约定

| 项 | 名称 |
| --- | --- |
| 解决方案 | `GHA.sln` |
| 核心库 | `src/GHA/GHA.Core.csproj` → 程序集 `GHA.Core`，根命名空间 `GHA` |
| 界面程序 | `src/GHA.Gui/GHA.csproj` → 程序集 `GHA`（输出 `GHA.exe`），根命名空间 `GHA.Gui` |
| 界面命名空间 | `GHA.UI.*`（`Services` / `Settings` / `Resx` / `ViewModels` / `Views`） |
| 运行期标识 | 证书名 `Accelerator`、日志文件 `accelerator.log`、配置备份 `system-proxy-backup.json` |
| 产物 | `GHA-win-x64.zip`、artifact `gha-win-x64` |

`src/FluentAvalonia` 与 `src/Titanium.Web.Proxy` 是第三方分叉源码，保留原名与命名空间，不参与改名。

## 二、目录结构

```
GHA/
├── GHA.sln
├── nuget.config
├── README.md
├── docs/rules-review.md                      # 规则清单（由脚本从两个 JSON 生成）
├── publish/win-x64-gui/                      # 本地发布目录（GHA.exe + 3 个 json）
├── .github/workflows/build.yml               # 只产出 GUI 一个产物
└── src/
    ├── GHA/                                  # 网络加速核心
    │   ├── AcceleratorService.cs             # 域名匹配、HTTP→HTTPS、重定向、上游 IP / SNI 改写、证书、hosts
    │   ├── Models.cs                         # 配置、规则、分组模型
    │   ├── DnsResolver.cs                    # 系统 DNS / 阿里 DNS / 自定义 DNS
    │   ├── HostsFileService.cs               # 带标记的 hosts 写入与恢复
    │   ├── SystemProxyService.cs             # 系统代理写入、备份与还原
    │   ├── TrafficStatistics.cs              # 连接 / 隧道 / 请求 / 字节计数
    │   ├── Logger.cs                         # 控制台 + 内存环形缓冲（供「加速日志」读取）
    │   ├── RuleMatcher.cs                    # 通配符与子串匹配
    │   ├── appsettings.json
    │   ├── rules.json
    │   └── groups.json
    ├── GHA.Gui/                              # 图形界面
    │   ├── Program.cs                        # 入口 + --check / --check-start / --check-settings / --shot / --tab
    │   ├── App.axaml(.cs)                    # 主题装配、启动参数应用
    │   ├── Views/MainWindow.axaml(.cs)       # 单页窗口
    │   ├── Views/Pages/CommunityProxyPage.axaml(.cs)                     # 标题区 + 四个标签
    │   ├── Views/Pages/Accelerate/Accelerate_ServicePage.axaml(.cs)      # 加速服务
    │   ├── Views/Pages/Accelerate/Accelerate_LogPage.axaml(.cs)          # 加速日志
    │   ├── Views/Pages/Accelerate/Accelerate_TrafficPage.axaml(.cs)      # 流量统计
    │   ├── Views/Pages/Accelerate/Accelerate_NetworkTestPage.axaml(.cs)  # 网络检测
    │   ├── Views/Windows/CommunityProxyPage/ProxySettingsWindow.axaml(.cs)
    │   ├── ViewModels/Pages/CommunityProxyPageViewModel.cs               # 四个标签的切换与标题区命令
    │   ├── ViewModels/Pages/Accelerate/Accelerate{Service,Log,Traffic,NetworkTest}ViewModel.cs
    │   ├── Net/ConnectivityProbe.cs          # DNS 多来源候选 + TLS/HTTP 探测（加速服务与网络检测共用）
    │   ├── AcceleratorHost.cs                # 界面 ⇄ 核心桥接（配置、启停、证书、hosts、流量快照）
    │   ├── Compat/                           # 原版同名的文案 / 设置 / ProxyService 兼容层
    │   ├── Models/ProxyGroup.cs              # 分组、规则项、三态全选
    │   ├── Controls/ScrollingTextBlock.cs    # 原版滚动文字控件
    │   └── Styles/                           # 原版主题与控件样式
    ├── FluentAvalonia/                       # 第三方分叉（保留原名）
    └── Titanium.Web.Proxy/                   # 第三方代理内核（保留原名）
```

## 三、界面

单页结构，顶部标题区（图标 + 名称 + 状态灯 + 「一键加速 / 停止加速 / 刷新 / 加速设置 / ⋯」），下方四个标签：

```
MainWindow ── CommunityProxyPage ─┬─ 加速服务   Accelerate_ServicePage
                                  ├─ 加速日志   Accelerate_LogPage
                                  ├─ 流量统计   Accelerate_TrafficPage
                                  └─ 网络检测   Accelerate_NetworkTestPage
```

| 标签 | 内容 |
| --- | --- |
| 加速服务 | 未启动：两栏主从视图（左侧 320px 分组列表：三态复选框、品牌色徽标、启用计数；右侧为选中分组的条目：全选、规则名、匹配域名、转发目标），配「全选 / 全不选 / 刷新 / 加速设置」。已启动：整块切换为运行态面板——`已加速 hh:mm:ss` + 当前加速模式 + 已启用项目清单（每项含解析地址与检测结果，点「开始检测」后按规则域名顺序逐个探测，任一拿到 HTTP 响应即算可用，多域名时标出是哪一条通过）+ 底部「停止加速」。 |
| 加速日志 | 读取 `Logger` 的内存环形缓冲（上限 1000 条，界面保留最近 500 条），带时间、级别着色、暂停与清空；新条目经 `Dispatcher.UIThread.Post` 追加并自动滚到底部。 |
| 流量统计 | 每秒从 `TrafficStatistics` 取快照，展示活动连接、累计连接、隧道连接、请求数、上传、下载 6 张指标卡与「命中域名 Top 10」。上下行字节取自 CONNECT 隧道层的原始收发，免解密模式同样有效；请求数只在明文 HTTP / 已解密会话上可数。 |
| 网络检测 | 7 个常用目标域名，按与加速一致的解析策略取候选，逐个执行 `TCP 443 → TLS 握手 → HTTP HEAD`，显示解析地址、状态码与耗时（单目标上限 12 s）。**只测端口会产生假阳性**：某些地址端口可连、TLS 也能握手，但应用层不返回任何数据，浏览器打不开而检测通过；因此判据必须走到 HTTP 状态行。 |

四个标签共用同一份 `rules.json` / `groups.json` 与同一个 `ProxyService.Current`；「一键加速」= 勾选全部规则后启动，按钮文字随运行状态在「一键加速 / 停止加速」之间切换。

## 四、规则数据

| 文件 | 作用 |
| --- | --- |
| `rules.json` | 加速条目：`name`、`group`、`enable`、`domainNames`、`forwardDomainName` / `forwardDomainIP`、`redirect`、`port`、`hosts` 等 |
| `groups.json` | 分组元数据：`name`、`icon`（徽标字符）、`color`、`order`、`category` |

当前数据集：**7 个分组、15 条规则、默认启用 9 条**（Origin、Uplay、公共 CDN、国外验证平台、Github、Roblox、Mod.io）。逐条清单见 `docs/rules-review.md`。

要点：

- 未填 `forwardDomainName` 的条目为「直连」：回退为原始请求域名，仍执行 HTTP→301→HTTPS、自定义 DNS 解析与去除 SNI。
- 命中规则的 HTTP 请求改为返回 **301 跳转**到 HTTPS（明文连接无法在会话内直接升级为 TLS，改 `RequestUri` 会让上游中止会话）。
- `groups.json` 缺失时不影响启动，分组按名称排序并使用默认徽标。

## 五、脚本能力已移除

原有的 Userscript 链路已整条删除，不再有「脚本」相关入口、卡片、配置或文件：

| 已删除 | 说明 |
| --- | --- |
| `ScriptManager` / `ScriptRule` | Userscript 头解析与模型 |
| `OnResponse` 注入 | 往 HTML 插 `<script>`、移除 CSP 头的逻辑 |
| 本地域名路由 | `local.accelerator.lan` 的脚本内容与 XHR 转发、CORS 预检 |
| hosts 条目 | 脚本专用回环域名 |
| 配置项 | `enableScript`、`scriptsDirectory`、`localDomain` |
| 界面入口 | 「⋯」菜单的「启用 / 停用脚本注入」、运行态「已启用的脚本」卡片、加速设置的「仅启用脚本时启动代理」 |
| 文件 | `scripts/` 目录与 `basics.js` |

`RuleMatcher` 因域名匹配仍需要，从原 `ScriptManager.cs` 拆到独立文件保留。

## 六、工作流

`.github/workflows/build.yml` **只产出 GUI 一个产物**：

```
push(main/master / v* tag) · pull_request · workflow_dispatch
        │
        ▼
job build（windows-latest，30 分钟超时）
  1 检出代码
  2 安装 .NET SDK 8.0.x
  3 缓存 NuGet（key 含 Directory.Packages.props）
  4 dotnet --info
  5 dotnet restore GHA.sln
  6 dotnet build GHA.sln -c Release --no-restore
  7 dotnet publish src/GHA.Gui/GHA.csproj -r win-x64 --self-contained
      -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true
      -p:EnableCompressionInSingleFile=true → publish/win-x64
  8 校验产物：GHA.exe / rules.json / groups.json / appsettings.json，并确认发布目录无嵌套 zip
  9 upload-artifact：直接上传 publish/win-x64 目录 → artifact gha-win-x64（保留 30 天）
        │
        ▼（仅 v* tag）
job release（ubuntu-latest，permissions: contents: write）
  1 download-artifact: gha-win-x64 → dist（解开的目录）
  2 zip 一次 → GHA-win-x64.zip（单层压缩）
  3 softprops/action-gh-release：上传 GHA-win-x64.zip，自动生成 release notes
```

artifact 与 Release 附件都只有一层压缩：`upload-artifact` 本身会把目录内容打成 zip，
因此不再在 CI 里预先把发布目录压成 zip，否则下载后会出现「解压一次仍是压缩包」的情况。
从 Actions 页面下载 `gha-win-x64.zip` 解压一次，即可得到 `GHA.exe` 与三个 json 配置。

与修改前相比，移除了控制台版的 publish、产物校验、zip 打包与 artifact 条目；`concurrency` 取消旧构建、`paths-ignore` 跳过文档改动、PR 不触发 Release 的逻辑保持原样。

## 七、构建与运行

```bash
export PATH="$HOME/.dotnet:$PATH"
cd <仓库根目录>
dotnet build GHA.sln -c Release

# 单文件 GUI（与工作流参数一致）
dotnet publish src/GHA.Gui/GHA.csproj \
  -c Release -r win-x64 --self-contained true \
  -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true \
  -p:EnableCompressionInSingleFile=true -o publish/win-x64-gui
```

运行：双击 `GHA.exe`（需与 `appsettings.json`、`rules.json`、`groups.json` 同目录）。

GUI 自检参数：

| 参数 | 作用 |
| --- | --- |
| `--check` | 加载 XAML，构造主窗口与页面，输出 `check-result.txt` |
| `--check-start` | 走完整启动链路 + 端口探测后停止，校验系统代理还原 |
| `--check-settings` | 单独构造加速设置窗口，校验样式与反射绑定 |
| `--shot` | 实机窗口渲染，逐个标签存 PNG |
| `--tab=0..3` | 指定启动标签（0 加速服务、1 加速日志、2 流量统计、3 网络检测） |
| `--autostart` | 启动后直接开启加速 |
| `--probe` | 配合 `--autostart`，自动触发一次连通性检测 |

核心库另有控制台入口（不随工作流发布）：`dotnet src/GHA/bin/Release/net8.0/GHA.Core.dll check|run`，参数 `--config`、`--mode system|hosts`、`--port`、`--rules`、`--no-hosts`。

## 八、加速实现原理（对齐原版）

默认 `decryptHttps: true`，采用与上游 `HttpProxyServiceImpl` 相同的「命中规则即解密」链路。

### 1. 解密决策：默认透传，命中才解密

显式端点以 `decryptSsl: true` 建立，`BeforeTunnelConnectRequest` **第一行先把连接置为不解密**，只有命中规则的连接才改为 `DecryptSsl = true`。未命中的域名保持纯隧道透传，浏览器看到源站真实证书，代理不参与 TLS。

解密是改上游端点与 SNI 的前提：`server_name` 扩展在 ClientHello 里，只有终结 TLS 后才可改写。因此原版把「解密」与「加速」绑在同一条路径上，而不是两个独立开关。

### 2. 根证书：硬前置条件

启动前检查根证书是否已受信任，未受信任则依次执行：移除旧证书 → 重建 → 导出 `.cer` → 写入当前用户受信任根存储 → 回读校验。任一步失败即拒绝启动，不做降级——证书不可用时所有解密握手都会失败，降级只会把问题推迟到更难排查的位置。

判定用**指纹比对**而非 `X509Certificate2Collection.Contains`。后者依赖对象相等性，对「从 pfx 加载（含私钥）」与「存储中枚举」的两个实例会稳定返回 false，导致每次启动都重建根证书（实测每次约 18 秒）。

`DeleteCertificate` 按**证书 Subject**（`{name} Certificate`）清理。注意 `{name} Certificate Authority` 只是它的 Issuer，早期按 Issuer 匹配一条都删不到，历史证书会在存储中持续累积。

### 3. 端点与 SNI 改写（在 `OnRequest` 完成）

解密后请求在 HTTP 层可见，按顺序处理：

| 步骤 | 行为 |
| --- | --- |
| 明文请求 | 直接把 `RequestUri` 改写为 `https` 后继续处理，**不发 301**（原版行为，省一次往返） |
| 重定向规则 | `ForwardDomainName` 支持 `{path}` / `{args}`；绝对地址替换 `scheme://host`，相对路径只替换 host |
| 直连规则 | `UpStreamEndPoint` 为空时解析目标并替换；隧道层也会顺带改一次，两处判断一致 |
| SNI | `serverName` 非空则替换 `server_name` 扩展；为空则**移除**该扩展 |
| 未命中 | `hosts` 模式下若客户端来自回环，用阿里 DNS 解析后替换端点，失败则终止会话 |

### 4. 隧道阶段的规则匹配

CONNECT 行只有 `host:port`、没有路径，因此 `www.google.com/recaptcha` 这类**带路径的 pattern 在隧道阶段用 URL 匹配必然失败**。匹配不到就不会解密，后续 `OnRequest` 的精确判断也就没有机会执行，规则等于完全失效。为此隧道阶段改用 `FindBestForTunnel`，只比对主机名，把这类连接先送进解密流程。

### 5. DNS：原版的三级选择

`GetReverseProxyIp` 的等价实现，顺序为：

1. 目标本身是 IP 字面量且不强制按域名解析 → 直接使用；
2. 配置了 `dnsServer`（对应原版 `ProxyDNS`）→ 只用该 DNS；
3. 非 Windows 且处于 `hosts` 模式 → 阿里 `223.5.5.5` / `223.6.6.6`（避免 hosts 把域名指回本机形成环回）；
4. 其余情况 → 系统 DNS。

**每一级都直接取第一个 A 记录，不做多候选探活、不做缓存**，这是原版行为。因此本机 `github.com` 会因系统 DNS 返回不可用地址而超时——这正是原版在同一条网络下的表现，属于已知代价而非缺陷。`preferPublicDns` 仅保留给「网络检测」页面使用，不参与加速主链路。

### 6. 端口占用

显式端口被占用时改用系统分配的空闲端口，并把新端口写入系统代理设置，而不是启动失败。

### 7. 兼容模式（`decryptHttps: false`）

置为 `false` 可退回「免证书 + 隧道透传」：不生成 `certs/`、不写证书存储，仅替换隧道上游端点。该模式下第三方镜像规则与路径重定向都不生效，镜像规则会被直接放行（镜像只接受自身 SNI，指向镜像 IP 但保持原 SNI 会立刻被重置）。

### 8. 各模式能力对照

| 能力 | `decryptHttps: false`（兼容模式） | `decryptHttps: true`（默认，原版链路） |
| --- | --- | --- |
| 域名匹配 + 自定义 DNS + 替换上游 IP | ✅ | ✅ |
| 第三方镜像规则（Origin、Uplay） | ❌ 自动跳过，回落直连 | ✅ |
| 路径重定向（reCAPTCHA → recaptcha.net） | ❌ | ✅ |
| SNI 改写 / 删除 | ❌（SNI 在 ClientHello 内） | ✅ |

镜像规则为何在免证书模式下必然失效（实测依据）：`openssl s_client -connect <镜像IP>:443` 时，
`-servername originakamaidownload.rmbgame.net` 握手成功（拿到镜像自身证书），而 `-servername origin-a.akamaihd.net`
与 `-noservername` 都被 `write:errno=104` 直接重置。镜像只接受自身 SNI，指向镜像 IP 但保持原 SNI 会立刻断开，
比直连更差，因此代码在免解密模式下对镜像规则直接放行。

### ClientHello 分片（实验开关，默认关闭）

规则字段 `fragmentClientHello: true`（配合 `appsettings.json` 的 `fragmentClientHelloDelayMs`，默认 20 ms）时，
代理在 CONNECT 之后把首条 TLS record 从 **SNI 主机名中点**切成两段、分两次写出，中间留 20 ms。

- 只改 TCP 分段，**不改任何字节**：端到端加密、证书校验都不受影响，也不需要根证书。
- 目的仅是扰乱「只看首包、不做 TCP 重组」的 DPI；解析不出 SNI（非 TLS 流量、ECH、畸形记录）时自动退回单次写出。
- 代码位置：`Titanium.Web.Proxy/Helpers/TlsClientHello.cs`（定位切点）、`ExplicitClientHandler`（写出两次）、
  `GHA/AcceleratorService`（按规则下发 `ClientHelloSplitDelayMs`）。

**实测结论（2026-12-03，本机网络）：对 `Github Raw` / `Github Gist` 无效，故两条规则默认置 `false`。**

| 探针 | 结果 | 说明 |
| --- | --- | --- |
| 同 IP（185.199.108.133）换 SNI → example.com | TLS 握手成功（curl exit 60，证书不匹配） | 该 IP 本身可达 |
| 同 IP 用真实 SNI → raw.githubusercontent.com | 0.09 s 被重置（exit 35） | 阻断是 **SNI 字符串级** |
| 对照：未分片 | 6 次采样 **0/6** 成功，0.14 s 被重置（exit 35） | 与分片无差别 |
| 分片（SNI 中点，20 ms） | 6 次采样 **0/6** 成功，0.17 s 被重置（exit 35） | 比未分片慢 20–30 ms，仍失败 |
| 强分片（首段只留 5 字节记录头） | 0.32 s 仍被重置 | **DPI 会重组 TCP**，切点无关 |
| `nslookup gist.github.com 223.5.5.5` | `46.82.174.68` / `2001::1` | 真实为 140.82.112.x，属 **DNS 投毒** |

结论：SNI 分片只能骗过不重组的实现；本机网络的 DPI 会重组，因此 raw 需要「让 SNI 不出现」（解密后改写/擦除 SNI，或换可用镜像），
gist 需要「拿到真实 IP」（加密 DNS 或固定 IP）。这两条分别对应解密模式与 DNS 方案，不属于本开关的能力范围。

## 九、验证结果

- `dotnet build GHA.sln -c Release`：**0 错误**（警告全部来自 FluentAvalonia / Titanium 源码与 RID 提示）。
- 发布产物：`GHA.exe` 约 46 MB，与 `appsettings.json`、`groups.json`、`rules.json` 并列，无 `scripts/`。
- **解密链路验证**（`curl -k -v -x 127.0.0.1:26501`，逐项取 `issuer` 与状态码）：

  | 目标 | 结果 |
  | --- | --- |
  | `https://api.github.com/` | **200**，2 262 B；叶证书 `CN=*.github.com`，`issuer=CN=Accelerator Certificate` → 解密生效 |
  | `https://www.google.com/recaptcha/about/` | **404**，1 621 B（与直连 `www.recaptcha.net` 同路径一致）→ 改写落地 |
  | `http://api.github.com/` | **200**，2 262 B → 明文被改写为 https 后继续，未返回 301 |
  | `http://example.com/` | **200**，577 B → 未命中规则的明文请求正常直连 |
  | `https://github.com/` | 25 s 超时 → 系统 DNS 首个地址不可用，原版 DNS 策略的固有结果 |
  | 端口占用（预占 26501） | 自动改用 `55794`，系统代理同步写入 `127.0.0.1:55794` |
  | 流量统计（解密模式） | 请求数 4、隧道连接 3、上传 2.21 KB、下载 4.42 KB，Top 域名 `api.github.com` / `www.google.com` / `example.com` |

- 证书状态：首次运行重建一次（约 18 s，含 RSA 生成与信任写入）；再次启动日志为「根证书已信任」，
  约 2 s 内就绪。存储中证书数与 pfx 指纹一致（`231DBBE0…`），不再出现历史证书累积。
- 日志诊断：无正文响应（204 / 304）不再抛 `Response don't have a body.`；代理异常会带出会话域名，15 秒内的重复错误合并计数。
  设置环境变量 `GHA_LOG_FILE=<路径>` 可把同样日志追加写入文件——GUI 是 WinExe，无控制台时 `Console.WriteLine` 内容会全部丢失。
- 系统代理：启动写入 `ProxyEnable=1` / `127.0.0.1:26501`，`ProxyOverride` 已剔除 `*` 并保留用户原有例外项；
  正常关闭窗口后还原为 `ProxyEnable=0` / `127.0.0.1:26561`，`system-proxy-backup.json` 已删除，无残留进程。

## 十、已知限制

- 自动信任根证书需要管理员权限；非管理员运行时日志会出现 `Failed to make system trust root certificate ... You may need admin rights`，HTTPS 站点会报证书不受信任，需以管理员运行一次「安装证书」或手动导入 `certs/Accelerator.Certificate.cer`。
- Linux 不会自动信任根证书，HTTPS 解密需手动安装导出的 `.cer`；系统代理自动设置仅实现于 Windows。
- hosts 透明代理模式在 443 端口需要管理员权限；`manageHosts` 可关闭自动改写。
- 系统代理写入**单值格式** `127.0.0.1:26501`（Windows「手动设置代理」界面只解析单值），原值备份在程序目录 `system-proxy-backup.json`，停止时还原。
- 分组图标为本地占位图（原项目图标由云端下发）；「开机自动启动」当前仅持久化到 `appsettings.json`，未写入注册表启动项。
- 云端规则自动更新、脚本在线下载、计时统计等原版云服务能力已移除，规则改为本地文件维护。
