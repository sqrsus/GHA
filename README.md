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

## 八、免证书模式（`decryptHttps: false`，默认）

默认不解密 HTTPS：不生成 `certs/`、不向证书存储写入根证书、不提示「安装证书」，浏览器看到的就是源站真实证书。

**实现方式**：显式代理端点以 `decryptSsl: false` 建立，加速在 `BeforeTunnelConnectRequest`（CONNECT 阶段）完成——按域名命中规则后用自定义 DNS 解析出 IP，替换这条 TCP 连接的上游端点，TLS 握手仍由浏览器与源站端到端完成。端点另挂一张仅存在于内存的自签证书，用于绕开 Titanium 启动时「显式端点必须有证书」的检查。

### 解析与选路（默认开启）

`appsettings.json` 的 `preferPublicDns`（默认 `true`）控制解析策略，来源顺序为：
显式 `dnsServer` → 阿里 `223.5.5.5` / `223.6.6.6` → 腾讯 `119.29.29.29` / `119.28.28.28` → 系统 DNS。

三个要点：

1. **不做「第一个来源成功即返回」的短路**。不同来源对同一域名会给出不同 A 记录，可用性又随时间变化；
   实测 `github.com` 会出现「公共 DNS 的地址不通、系统 DNS 的地址可用」的情形。因此把各来源的候选
   去重合并后再统一选路。
2. **选路判据是 HTTP 响应，不是 TCP 连通**。本机网络中存在「443 可连、TLS 也能完成握手（约 0.19 s）、
   但发什么请求都不返回字节」的地址。只测 TCP 会选中这类地址，表现正是浏览器一直转圈、而端口检测
   显示正常。因此对候选并发发一次 `HEAD /`，取最先返回状态行的那个。
3. **结果按主机名缓存 5 分钟**，停止加速时清空；候选全部失败时回退第一个候选，不直接放弃加速。

代价：域名首次连接多一次并发探测（上限 3 s），命中缓存后无额外开销。`hosts` 模式下该策略强制启用，
否则 hosts 已把域名指向本机，继续用系统解析会得到回环地址。

| 能力 | 免证书模式 | 解密模式 |
| --- | --- | --- |
| 域名匹配 + 自定义 DNS + 替换上游 IP | ✅ | ✅ |
| 第三方镜像规则（Origin、Uplay） | ❌ 自动跳过，回落直连 | ✅ |
| 路径重定向（reCAPTCHA → recaptcha.net） | ❌ | ✅ |
| SNI 改写 / 删除 | ❌（SNI 在 ClientHello 内） | ✅ |

镜像规则为何在免证书模式下必然失效（实测依据）：`openssl s_client -connect <镜像IP>:443` 时，
`-servername originakamaidownload.rmbgame.net` 握手成功（拿到镜像自身证书），而 `-servername origin-a.akamaihd.net`
与 `-noservername` 都被 `write:errno=104` 直接重置。镜像只接受自身 SNI，指向镜像 IP 但保持原 SNI 会立刻断开，
比直连更差，因此代码在免解密模式下对镜像规则直接放行。

切换方式：`appsettings.json` 的 `"decryptHttps"` 改为 `true`，或界面「加速设置」中的「解密 HTTPS（需安装根证书）」。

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
- **解析与选路修复前后对照**（`curl -x 127.0.0.1:26501`，写文件、30 s 上限，各 6 次）：

  | 目标 | 修复前 | 修复后 |
  | --- | --- | --- |
  | `github.com` 经代理 | **0/6**，全部 0 字节、12 s 超时 | **4/6**，完整页面 538 KB / 0.71–1.19 s |
  | `api.github.com` 经代理 | — | 3/3，2 262 B / 0.5 s |
  | `www.example.com` 经代理 | 单次 20 s 超时 | 3/3，577 B / 0.71 s |
  | `speed.cloudflare.com` 1 MB 经代理 | — | 1 000 000 B / 1.87 s |
  | `github.com` 直连对照 | 81 914 B 后卡死 30 s | 一次 538 072 B / 1.08 s，一次 81 914 B 后卡死 |

- 剩余失败成因：`github.com` 那 2 次失败是线路级 SNI 阻断的间歇发作（`schannel: failed to receive handshake` /
  `server closed abruptly`），被选中的候选地址本身已验证能返回 HTTP；`raw.githubusercontent.com`、
  `gist.github.com`、`cdn.jsdelivr.net` 在直连下同样不通（分别为 SNI 阻断、DNS 无解析、IP 阻断），与本次改动无关。
- 日志诊断：无正文响应（204 / 304）不再抛 `Response don't have a body.`；代理异常会带出会话域名，15 秒内的重复错误合并计数。
- 系统代理：启动写入 `ProxyEnable=1` / `127.0.0.1:26501`，`ProxyOverride` 已剔除 `*` 并保留用户原有例外项；
  正常关闭窗口后还原为 `ProxyEnable=0` / `127.0.0.1:26561`，`system-proxy-backup.json` 已删除，无残留进程。
- ClientHello 分片：`Github 网站` 开启分片后仍 `200`，分段不影响正常握手；负结果与判定依据见第八节表格。

## 十、已知限制

- 自动信任根证书需要管理员权限；非管理员运行时日志会出现 `Failed to make system trust root certificate ... You may need admin rights`，HTTPS 站点会报证书不受信任，需以管理员运行一次「安装证书」或手动导入 `certs/Accelerator.Certificate.cer`。
- Linux 不会自动信任根证书，HTTPS 解密需手动安装导出的 `.cer`；系统代理自动设置仅实现于 Windows。
- hosts 透明代理模式在 443 端口需要管理员权限；`manageHosts` 可关闭自动改写。
- 系统代理写入**单值格式** `127.0.0.1:26501`（Windows「手动设置代理」界面只解析单值），原值备份在程序目录 `system-proxy-backup.json`，停止时还原。
- 分组图标为本地占位图（原项目图标由云端下发）；「开机自动启动」当前仅持久化到 `appsettings.json`，未写入注册表启动项。
- 云端规则自动更新、脚本在线下载、计时统计等原版云服务能力已移除，规则改为本地文件维护。
