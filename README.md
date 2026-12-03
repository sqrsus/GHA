# 网络加速器（独立版）

本目录是从 [BeyondDimension/SteamTools](https://github.com/BeyondDimension/SteamTools) v2.6.7（commit `0286ed1`）中剥离出的**仅网络加速**可编译运行版本，并在其上做了页面重构：只保留「网络加速」「加速」两个页面，移除游戏加速与全部 Steam 相关规则、文案与配置。原始仓库完整保留在同级的 `../SteamTools/`，未做任何修改。

## 一、原项目网络加速功能分析

### 1. 核心模块

原 v2.6.7 的网络加速链路由以下模块构成：

| 模块 | 原始位置 | 职责 |
| --- | --- | --- |
| 代理服务接口 | `src/ST.Client/Services/IHttpProxyService.cs` | 定义证书、域名规则、脚本、系统代理、SOCKS5、两级代理、DNS 等全部配置契约 |
| 代理服务实现 | `src/ST.Client/Services/Implementation/HttpProxyServiceImpl.cs`（824 行） | 基于 Titanium.Web.Proxy 的 `ProxyServer`，完成请求/响应拦截、上游改写、证书管理、端点管理 |
| 域名规则模型 | `System.Application.Models.AccelerateProjectDTO` | 云端下发的加速项：域名列表、目标域名/IP、端口、SNI、重定向模板、hosts 条目 |
| 脚本模型 | `ScriptDTO` / `ScriptManager` | Userscript 头解析、本地脚本库、按域名匹配注入 |
| DNS 服务 | `IDnsAnalysisService` / `DnsAnalysisServiceImpl` | DnsClient 实现系统 DNS、阿里 DNS、Google/Cloudflare DNS 解析与 IPv6 探测 |
| 系统代理与 hosts | `IPlatformService`、`IHostsFileService` | 写系统代理（WinINET/注册表或平台服务）；带标记写入/恢复 hosts |
| 代理引擎（子模块） | `references/Titanium-Web-Proxy`（固定版本 `29256a4`） | 显式/透明/SOCKS5 端点、TLS MITM、连接池、HTTP/2、证书引擎 |
| 配置与 UI 触发 | `ProxySettings`、`CommunityProxyPageViewModel` | 用户开关、持久化、启动计时、计时器与错误提示 |

### 2. 关键数据流

1. **规则加载**：云端 `ICloudServiceClient.Accelerate.All()` → 合并本地启停状态 → 缓存到 `LOCAL_ACCELERATE.json` → `ProxyDomains`。
2. **脚本加载**：`scriptManager.GetAllScriptAsync()` → 本地脚本库 → `Scripts`，启用状态写入 `ProxySettings.ScriptsStatus`。
3. **启动代理**：`CommunityProxyPageViewModel` 把设置写入 `IHttpProxyService` → `StartProxy()`：
   - 准备根证书（PFX 路径、证书名、有效期 300 天、BouncyCastle 引擎）；
   - 挂载 `BeforeRequest` / `BeforeResponse` / `ServerCertificateValidationCallback`；
   - 系统代理模式添加 `ExplicitProxyEndPoint`（默认 26501）并调用 `SetAsSystemProxy`；hosts 模式添加 `TransparentProxyEndPoint`（443/80），同时写入带标记的 hosts 条目；
   - 可选添加 `SocksProxyEndPoint` 与 `ExternalProxy` 两级代理；
   - `proxyServer.Start()`。
4. **请求拦截（OnRequest）**：
   - `local.steampp.net`：响应脚本内容或 CORS 预检/XHR 转发；
   - 命中域名规则后：HTTP→HTTPS 改写、重定向模板（`{path}`/`{args}`）替换；
   - 通过 `DnsResolver`（自定义 DNS / hosts 模式下的阿里 DNS）解析 `ForwardDomainIP/Name`，设置 `HttpClient.UpStreamEndPoint`；
   - 改写或删除 TLS ClientHello 的 `server_name`（SNI），规避 SNI 阻断。
5. **响应注入（OnResponse）**：对状态码 200、`text/html` 的 GET 响应，按脚本的 `@match`/`@exclude`/正则规则移除 CSP 头，并在 `</body>` 或 `</head>` 前插入指向本地域名的 `<script>` 标签。
6. **停止**：取消事件订阅、`Stop()`、关闭系统代理，并按标记恢复 hosts。

### 3. 依赖关系（改造前）

- 运行时：.NET 5/6、Avalonia / Xamarin.Forms UI、ReactiveUI、DI 容器、云服务客户端、SQLite 仓储、平台服务。
- 代理内核：Titanium.Web.Proxy fork、Portable.BouncyCastle、OperatingSystem2、BrotliSharpLib。
- 辅助：DnsClient、微软 Win32 Registry / Principal.Windows。

## 二、改造内容

### 保留
- 上述代理核心数据流与关键行为：域名匹配、HTTP→HTTPS、重定向、上游 IP/SNI 改写、DNS 三级选择、脚本注入、证书生成/导出、显式代理/透明代理、SOCKS5、两级代理、hosts 标记管理。
- Titanium.Web.Proxy 固定版本源码（仅 `src/Titanium.Web.Proxy`，删除 examples/tests/其他子模块）。

### 移除
- 原 UI 中除「网络加速页面 + 加速页面 + 加速设置窗口」以外的全部界面（商店/库存/成就/云存档/认证等），以及 Steam 业务功能模块；这三个界面随后在第四节以 GUI 形式移植回来。
- 云服务客户端、本地缓存模型、DI 容器、ReactiveUI、SQLite 仓储、打包发布脚本、解决方案与子模块配置。
- 依赖从数十个 NuGet 包缩减为：`DnsClient`（应用层）与 Titanium 所需的 `Portable.BouncyCastle`、`OperatingSystem2`、`BrotliSharpLib`、两个 Win32 包。

### 替代方案
- 云端规则 → 本地 `rules.json`；脚本库 → 本地 `scripts/*.js`；`ProxySettings` → `appsettings.json`。
- `Log`/`Toast`/`DI.Get` → 轻量 `Logger` 与构造函数注入。
- 目标框架统一为 `net8.0`（代理库 `netstandard2.1`），不再依赖 `global.json` 固定的 .NET 6.0.101 SDK。

## 三、目录结构

```
SteamTools-Accelerator/
├── SteamTools.Accelerator.sln
├── nuget.config
├── README.md
├── publish/
│   ├── win-x64/                              # 控制台版单文件 exe + zip
│   ├── win-x64-gui/                          # GUI 版单文件 exe（含配置、规则、脚本）
│   └── SteamTools.Accelerator.Gui-win-x64.zip
└── src/
    ├── SteamTools.Accelerator/     # 网络加速核心 + 控制台入口
    │   ├── Program.cs              # run / check 命令
    │   ├── AcceleratorService.cs   # 网络加速核心（由 HttpProxyServiceImpl 精简）
    │   ├── Models.cs               # 配置、规则、脚本模型
    │   ├── DnsResolver.cs          # 自定义 DNS / 阿里 DNS
    │   ├── HostsFileService.cs     # 带标记的 hosts 写入与恢复
    │   ├── ScriptManager.cs        # Userscript 解析与通配符匹配
    │   ├── Logger.cs
    │   ├── appsettings.json
    │   ├── rules.json
    │   └── scripts/basics.js
    ├── SteamTools.Accelerator.Gui/ # 图形界面（复用原版加速界面）
    │   ├── Program.cs              # GUI 入口 + --check / --check-start / --render / --page / --tab 自检
    │   ├── App.axaml(.cs)          # 主题与样式装配、日志重定向、启动参数应用
    │   ├── Views/MainWindow.axaml(.cs)                    # 顶部导航 + 两个页面容器
    │   ├── Views/Pages/CommunityProxyPage.axaml(.cs)      # 网络加速页（概览 + 分组快捷开关）
    │   ├── Views/Pages/AcceleratePage.axaml(.cs)          # 加速页（四个标签）
    │   ├── Views/Pages/Accelerate/Accelerate_LogPage.axaml(.cs)          # 加速日志
    │   ├── Views/Pages/Accelerate/Accelerate_TrafficPage.axaml(.cs)      # 流量统计
    │   ├── Views/Pages/Accelerate/Accelerate_NetworkTestPage.axaml(.cs)  # 网络检测
    │   ├── Views/Pages/Accelerate/Accelerate_ServicePage.axaml(.cs)      # 加速服务
    │   ├── Views/Windows/CommunityProxyPage/ProxySettingsWindow.axaml(.cs) # 加速设置窗口（移植）
    │   ├── Views/MessageWindow.axaml(.cs)                 # 轻量提示窗口
    │   ├── ViewModels/MainWindowViewModel.cs              # 页面路由与状态灯
    │   ├── ViewModels/Pages/CommunityProxyPageViewModel.cs
    │   ├── ViewModels/Pages/AcceleratePageViewModel.cs     # 标签切换与子视图模型
    │   ├── ViewModels/Pages/Accelerate/Accelerate{Log,Traffic,NetworkTest,Service}ViewModel.cs
    │   ├── ViewModels/Windows/ProxySettingsWindowViewModel.cs
    │   ├── AcceleratorHost.cs      # 界面 ⇄ 核心服务桥接（配置、启停、证书、hosts、流量快照）
    │   ├── Command.cs              # 轻量 ICommand
    │   ├── Compat/                 # 原项目同名命名空间兼容层（R / ProxySettings / ProxyService）
    │   ├── Models/ProxyGroup.cs    # 分组、规则项、三态全选
    │   ├── Controls/ScrollingTextBlock.cs   # 原版滚动文字控件（移植）
    │   ├── Styles/                 # 原版主题与控件样式（ThemeAccent/ThemeDark/DrawingSvg/Settings/Controls）
    │   └── Assets/placeholder.png  # 分组图标占位（原项目图标由云端下发）
    ├── FluentAvalonia/             # 原项目使用的 FluentAvalonia 分叉（控件与主题）
    └── Titanium.Web.Proxy/         # 唯一保留的第三方代理内核（源码）
```

## 四、图形界面（GUI）

### 1. 复用方式
界面基于原项目 `ST.Client.Desktop.Avalonia` 的目录约定与样式体系（`Views/Pages/*`、`Views/Windows/<页面>/*`、`ViewModels/Pages/*`），复用其主题、控件样式与分组列表逻辑；页面内容按「两页 + 四标签」重新组织，不再保留游戏加速与 Steam 相关内容：

| 移植对象 | 原路径 | 处理方式 |
| --- | --- | --- |
| 网络加速页 | `Application/UI/Views/Pages/CommunityProxyPage.axaml` | 保留目录与命名，内容改为概览 + 分组快捷开关 |
| 加速页 | 原项目无对应页面 | 新增 `Views/Pages/AcceleratePage.axaml` + `Views/Pages/Accelerate/*` |
| 设置窗口 | `.../Windows/CommunityProxyPage/ProxySettingsWindow.axaml` | 原样保留（系统代理地址、自定义 DNS、Socks5、二级代理） |
| 主题与控件样式 | `Application/UI/Styles/*` | 直接复制 `ThemeAccent/ThemeDark/DrawingSvg/Settings/Controls/{Border,Button,CheckBox,ListBox,ToggleSwitch,FontSizes,Separator,PathIcon}` |
| 滚动文字控件 | `Views/Controls/ScrollingTextBlock.cs` | 源码复制 |
| UI 框架 | Avalonia 0.10.12 + FluentAvalonia 分叉 | 与原作者同版本，控件外观一致 |

为使原 XAML 可原样编译，新增**兼容层**，用原项目同名命名空间承载最小实现：

- `System.Application.UI.Resx.R.Current.Res.*` —— 文案（原为多语言资源）。
- `System.Application.Settings.ProxySettings.*` —— 可观察设置项（原为 `SerializableProperty<T>`），字段同名、同样以 `Path=Value` 双向绑定。
- `System.Application.Services.ProxyService.Current` —— 运行状态、分组列表、计时（原为服务定位器注入的单例）。

仅有 3 处不可避免的调整：`Image` 图标源改为本地占位图（原图由云端下发）、`ReflectionBinding` 的锚点由 `sys:OperatingSystem2.IsMacOS` 改为视图模型属性、`x:CompileBindings` 关闭以保证反射绑定可用。

### 2. 界面与功能逻辑的对接

```
CommunityProxyPage (XAML)
   │  DataContext
   ▼
CommunityProxyPageViewModel ──命令──► AcceleratorHost ──► AcceleratorService ──► Titanium.Web.Proxy
   ▲                                     （配置/证书/hosts）        （核心加速逻辑）
   │ 绑定
ProxyService.Current（运行状态、分组、计时）
   ▲
   └── ProxySettings（可观察设置项，双向绑定）
```

具体映射：

| 界面元素 | 绑定目标 | 实际动作 |
| --- | --- | --- |
| 启动加速 / 停止加速 | `StartProxyButton_Click`（`CommandParameter=True/False`） | `ProxyService.StartAsync()` → `AcceleratorHost.StartAsync()` → `new AcceleratorService(options, rules, scripts).StartAsync()`；停止走 `Stop()` 并还原系统代理 / hosts |
| 启用脚本 开关 | `ProxyService.IsEnableScript` | 启动时决定是否 `ScriptManager.Load(scripts)`，并影响运行页脚本面板显示 |
| 本地加速(Hosts) / 系统代理 | `ProxySettings.EnableWindowsProxy`（`Value` 与 `!Value`） | 启动前写入 `AcceleratorOptions.Mode`（`hosts` / `system`） |
| 分组列表 + 三态复选框 | `ProxyService.ProxyDomainsList` / `SelectGroup` / `ThreeStateEnable` | 由 `rules.json` 按 `group` 字段聚合；勾选直接改 `AccelerationRule.Enable` |
| 右侧规则列表 | `#items.SelectedItem.ObservableItems` | 展示该组规则名与首个匹配域名 |
| 已加速面板 | `EnableProxyDomains` / `EnableProxyScripts` / `AccelerateTime` | 运行态只读展示，计时由 `DispatcherTimer` 每秒递增 |
| 网络加速设置 | `ProxySettingsCommand` | 打开 `ProxySettingsWindow`；关闭时回写 `appsettings.json` |
| 安装/删除证书、打开证书目录 | `SetupCertificateCommand` / `DeleteCertificateCommand` / `OpenCertificateDirCommand` | `AcceleratorService.EnsureCertificate()` / `DeleteCertificate()`（新增的公开方法，复用同一 `SetupCertificate` 实现） |
| 编辑 / 打开 / 重置 hosts | `EditHostsFileCommand` 等 | `HostsFileService` 的路径与 `RemoveHostsByTag()` |
| 刷新 | `RefreshCommand` | 重新读取 `rules.json` 并重建分组 |
| 开机自动启动、仅脚本时启动 | `ProxySettings.ProgramStartupRunProxy` / `OnlyEnableProxyScript` | 写入 `appsettings.json`，随配置生效 |

配置文件与规则、脚本与核心项目**共用同一份**（GUI 工程通过 `Link` 引用 `../SteamTools.Accelerator/{appsettings.json,rules.json,groups.json,scripts}`），发布后与 exe 同目录。日志写入 `accelerator.log`（WinExe 无控制台，已重定向）。

### 3. 界面形态（顶部两页 + 加速页四标签）

左侧品牌 + 顶部横向导航（网络加速 / 加速）+ 右侧状态灯（未启动 / 加速运行中）。两个页面同时只显示一个，由 `Panel` 承载可见性，页面视图模型只负责自身内容。

```
MainWindow ─┬─ 网络加速  CommunityProxyPage
            └─ 加速      AcceleratePage ─┬─ 加速日志
                                          ├─ 流量统计
                                          ├─ 网络检测
                                          └─ 加速服务
```

- **网络加速**：标题区（名称、作者、说明）+ 运行状态条（已加速计时、加速模式、脚本注入、已启用统计）+ 4 张概览卡（加速分组 / 规则条数 / 已启用 / 运行状态）+ 分组快捷开关列表，勾选即改 `AccelerationRule.Enable`。
- **加速日志**：`Logger.Buffer` 的环形缓冲（上限 1000 条，界面保留最近 500 条），带时间、级别着色、暂停与清空；新条目经 `Dispatcher.UIThread.Post` 追加并自动滚到底部。
- **流量统计**：每秒从 `TrafficStatistics` 取快照，展示活动连接、累计连接、隧道连接、请求数、上传、下载 6 张指标卡与「命中域名 Top 10」；页面明确标注免解密模式下的统计口径。
- **网络检测**：8 个常见目标域名，嵌套 DNS 解析 + 对 443 端口建 TCP 连接并计时（3 秒超时），显示解析地址与连通状态。
- **加速服务**：完整的「分组 → 条目」列表，三态复选框、品牌色徽标、匹配域名与转发目标，配「全选 / 全不选 / 刷新 / 加速设置」。

三个页面共用同一份 `rules.json` / `groups.json` 与同一个 `ProxyService.Current`：网络加速页做概览与快捷开关，加速服务页做逐条维护，两处勾选实时同步。游戏加速标签与所有 Steam 相关规则、分组、图标、文案均已移除。

## 四·五、规则数据

规则数据分两层，均为纯文本、可手工维护：

| 文件 | 作用 |
| --- | --- |
| `rules.json` | 加速条目：`name`、`group`、`enable`、`domainNames`、`forwardDomainName`/`forwardDomainIP`、`redirect`、`port`、`hosts` 等 |
| `groups.json` | 分组元数据：`name`、`icon`（徽标字符）、`color`、`order`、`category`；替代原项目云端下发的 `AccelerateProjectGroupDTO` |

当前数据集：**10 个分组、25 条规则、默认启用 9 条**（已删除「Steam 服务」分组及其 5 条 Steam 规则）。逐条清单与待确认事项见 `docs/rules-review.md`（由脚本从上述两个 JSON 生成，与运行数据一致）。

要点：

- 未填 `forwardDomainName` 的条目为「直连」：程序回退为原始请求域名，仍执行 HTTP→301→HTTPS、自定义 DNS 解析与去除 SNI；不再因转发目标为空而跳过规则。
- 命中规则的 HTTP 请求改为返回 **301 跳转**到 HTTPS（明文连接无法在会话内直接升级为 TLS，原实现改 `RequestUri` 会导致上游中止会话）。
- `groups.json` 缺失时不影响启动，分组按名称排序并使用默认徽标。

## 五、构建与运行

在 WSL Debian 中（需 .NET SDK 8.0+）：

```bash
export PATH="$HOME/.dotnet:$PATH"
cd /mnt/d/WorkBuddy/2026-12-02-15-23-46/SteamTools-Accelerator
dotnet build SteamTools.Accelerator.sln -c Release
# 控制台版
dotnet src/SteamTools.Accelerator/bin/Release/net8.0/SteamTools.Accelerator.dll check
dotnet src/SteamTools.Accelerator/bin/Release/net8.0/SteamTools.Accelerator.dll run
# GUI 版（Windows 单文件发布）
dotnet publish src/SteamTools.Accelerator.Gui/SteamTools.Accelerator.Gui.csproj \
  -c Release -r win-x64 --self-contained true \
  -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true \
  -p:EnableCompressionInSingleFile=true -o publish/win-x64-gui
```

参数：`--config <path>`、`--mode system|hosts`、`--port <n>`、`--rules <path>`、`--scripts <dir>`、`--no-hosts`。
`run` 启动后按 Ctrl+C 退出并恢复 hosts / 系统代理。

GUI 运行方式：解压 `publish/SteamTools.Accelerator.Gui-win-x64.zip`，双击 `SteamTools.Accelerator.Gui.exe`。命令行自检参数：`--check`（加载 XAML）、`--check-start`（启动链路 + 端口探测后停止）、`--render`（离屏渲染为 PNG）、`--page=<0|1>` / `--tab=<0..3>`（指定启动页面与标签）、`--autostart`（启动后直接开启加速，便于核验日志与流量数据）。

## 五·五、免证书模式（`decryptHttps: false`，默认）

默认配置不解密 HTTPS：不生成 `certs/`、不向证书存储写入任何根证书、不弹「安装证书」，浏览器看到的就是源站真实证书。

**实现方式**：显式代理端点以 `decryptSsl: false` 建立，加速在 `BeforeTunnelConnectRequest`（CONNECT 阶段）完成——按域名命中规则后用自定义 DNS 解析出 IP，把这条 TCP 连接的上游端点替换掉，TLS 握手仍由浏览器与源站端到端完成。另外给端点塞一张仅存在于内存的自签证书，用于绕开 Titanium 启动时「显式端点必须有证书」的检查，从而彻底不落盘。

**能力对照（实测）**

| 能力 | 免证书模式 | 解密模式 |
| --- | --- | --- |
| 域名匹配 + 自定义 DNS + 替换上游 IP（直连换 IP） | ✅ | ✅ |
| 实测结果 | `https://github.com` 200、`https://unpkg.com` 200、`http://example.com` 200 | 同上 |
| 第三方镜像规则（Twitch 网页、Origin、Uplay） | ❌ 自动跳过，回落直连 | ✅ |
| 路径重定向（reCAPTCHA → recaptcha.net） | ❌ | ✅ |
| 脚本注入 | ❌ | ✅ |
| SNI 改写 / 删除 | ❌（SNI 在 ClientHello 内，非解密不可改） | ✅ |

**镜像规则为何在免证书模式下必然失效（实测依据）**：`openssl s_client -connect <镜像IP>:443` 时，
`-servername twitch.rmbgame.net` 握手成功（拿到镜像自身证书），而 `-servername twitch.tv` 与
`-noservername` 都被 `write:errno=104` 直接重置。即镜像只接受自身 SNI，而原域名 SNI 会被链路重置；
指向镜像 IP 但保持原 SNI 会立刻断开，比直连更差，所以代码在免解密模式下对镜像规则直接放行（不做改写）。

**取舍**：要 Twitch、Origin、Uplay 这类镜像加速，必须让程序解密 HTTPS、即必须安装根证书；只要 GitHub、公共 CDN、
Spotify、翻译等「换 IP 直连」类加速，则不需要证书。切换方式：把 `appsettings.json` 的 `"decryptHttps"` 改为 `true`
（或界面「加速设置」中的「解密 HTTPS（需安装根证书）」开关），启动时即会生成并请求信任根证书。

## 六、验证结果

- `dotnet build SteamTools.Accelerator.sln -c Release`：**Build succeeded，0 错误**（警告全部来自 FluentAvalonia 源码与 RID 提示，不影响构建）。
- 控制台版 `check`：配置、规则、脚本解析通过（25 条规则、1 个脚本）。
- 控制台版 `run --port 26502`：端口成功监听（`0.0.0.0:26502`），经代理请求 `http://example.com` 返回 HTTP 200。
- GUI `--check`：`CHECK_OK`，主窗口、网络加速页与加速页四标签均成功构造，样式与 `StaticResource` 全部解析。
- GUI `--check-start`：`MODE=system PORT=26501`、`START=True`、`LISTEN_127_0_0_1_26501=True`、停止后 `RUNNING_AFTER_STOP=False`，系统代理注册表前后一致（`ProxyEnable=0`）。
- **页面实机核验**（`--page` / `--tab` / `--autostart` 启动后截屏）：
  - 网络加速页：`已启用 9 / 25 条规则，共 10 个分组`，分组列表从 Twitch 起，无 Steam 分组。
  - 加速日志页：启动后即出 7 条日志（免证书模式说明、镜像规则跳过告警、系统代理已设置、代理已启动），级别着色与暂停/清空按钮正常。
  - 流量统计页：启动加速并制造流量后为 `活动连接 4 / 累计连接 7 / 隧道连接 4 / 请求数 3 / 上传 0 B / 下载 3.87 KB`（上传为 0 是因为探测用的都是无正文的 GET），Top 域名列出 `example.com`、`github.com`、`neverssl.com`、`edge.microsoft.com`、`twitch.tv`。
  - 网络检测页：点击「开始检测」后 8 个域名全部返回解析地址与耗时（`完成：4 / 8 个域名可连通`），不可达项显示「连接超时」。
  - 加速服务页：Twitch 展开显示 7 条，目标列区分镜像域名与「直连」，`0/7 项已启用`、`3/3 项已启用` 等计数与数据一致，无 Steam 条目。
- 免证书模式（`decryptHttps=false`）：`--check-start` 后 `certs` 目录**不存在**、`Cert:\CurrentUser\Root|My` 中 `Accelerator Certificate Authority` 数量为 **0**，端口监听与系统代理写入/还原均正常；经代理实测 `https://github.com`、`http://example.com` 可达，镜像类域名在当前网络下直连不通（属预期）。

## 七、已知限制

- 自动信任根证书需要管理员权限；非管理员运行时日志会出现 `Failed to make system trust root certificate ... You may need admin rights`，此时 HTTPS 站点仍会报证书不受信任，需以管理员运行一次「安装证书」或手动导入 `certs/Accelerator.Certificate.cer`。
- Linux 不会自动信任根证书，HTTPS 解密需手动安装导出的 `.cer`；系统代理自动设置仅实现于 Windows。
- hosts 透明代理模式在 443 端口需要 root/管理员权限；配置中的 `manageHosts` 可关闭自动改写。
- 系统代理写入的是**单值格式** `127.0.0.1:26501`（而非 `http=...;https=...`），因为 Windows「手动设置代理」界面只解析单值格式，多协议串会导致地址栏被整串填充、端口为空、点保存即丢端口。原值（含 `ProxyOverride`、`AutoConfigURL`）备份在程序目录 `system-proxy-backup.json`，停止时还原；进程被强杀则下次启动或手动删除该文件后停止即可恢复。
- 分组图标为本地占位图（原项目图标由云端下发）；「开机自动启动」「仅脚本时启动」当前仅持久化到 `appsettings.json`，未写入注册表启动项。
- 原项目的云端规则自动更新、脚本在线下载/更新、计时统计等功能已按“仅保留网络加速核心”的要求移除；规则与脚本改为本地文件维护。

