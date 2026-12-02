# 网络加速规则核对清单

本清单由 `rules.json` 与 `groups.json` 自动生成，内容与程序实际读取的数据一一对应，可直接逐条核对。

## 一、总览

| # | 分组 | 条目数 | 默认启用 | 徽标 | 数据来源 |
| --- | --- | --- | --- | --- | --- |
| 1 | Steam 服务 | 5 | 1 | S #2A475E | 原版仓库 Mock 数据 |
| 2 | Twitch 直播 | 7 | 0 | T #9146FF | 原版仓库 Mock 数据 |
| 3 | Origin | 1 | 0 | O #F56C2D | 原版仓库 Mock 数据 |
| 4 | Uplay | 1 | 0 | U #0070FF | 原版仓库 Mock 数据 |
| 5 | 公共 CDN | 3 | 3 | C #F5A623 | 本次补充 |
| 6 | Google 翻译 | 1 | 0 | 译 #4285F4 | 本次补充 |
| 7 | Spotify | 2 | 0 | ♪ #1DB954 | 本次补充 |
| 8 | 国外验证平台 | 3 | 3 | ✓ #8B5CF6 | 本次补充 |
| 9 | Github | 3 | 3 | G #6E7681 | 原版仓库 Mock 数据 |
| 10 | Roblox | 2 | 0 | R #E2231A | 本次补充 |
| 11 | Mod.io | 2 | 0 | M #0EA5E9 | 本次补充 |
| — | **合计** | **30** | **10** | — | — |

## 二、逐条明细

### Steam 服务（5 项，默认启用 1 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Steam 社区 | steamcommunity.com | steamcommunity.rmbgame.net | 443 | ✅ | 原版 |
| Steam 商店 | store.steampowered.com、api.steampowered.com、checkout.steampowered.com | steamstore.rmbgame.net | 443 | — | 原版 |
| Steam 更新 | media.steampowered.com、client-update.akamai.steamstatic.com | steammedia.rmbgame.net | 443 | — | 原版 |
| Steam 图片 | steamcdn-a.akamaihd.net、steamuserimages-a.akamaihd.net、cdn.akamai.steamstatic.com | steamimage.rmbgame.net | 443 | — | 原版 |
| Steam 好友聊天 | steam-chat.com | steamchat.rmbgame.net | 443 | — | 原版 |

### Twitch 直播（7 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Twitch 直播网页加载 | twitch.tv | twitch.rmbgame.net | 443 | — | 原版 |
| Twitch 直播聊天 | irc-ws.chat.twitch.tv | 直连（原域名） | 443 | — | 原版 |
| Twitch 登录 | passport.twitch.tv | 直连（原域名） | 443 | — | 原版 |
| Twitch 第三方关联登录 | id.twitch.tv | 直连（原域名） | 443 | — | 原版 |
| Twitch 直播掉宝服务(1) | countess.twitch.tv | 直连（原域名） | 443 | — | 原版 |
| Twitch 直播掉宝服务(2) | video-edge-d6c541.pdx01.abs.hls.ttvnw.net、hls.ttvnw.net | 直连（原域名） | 443 | — | 原版 |
| Twitch 直播掉宝服务(3) | pubsub-edge.twitch.tv | 直连（原域名） | 443 | — | 原版 |

### Origin（1 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Origin 游戏下载(akamai) | origin-a.akamaihd.net | originakamaidownload.rmbgame.net | 443 | — | 原版 |

### Uplay（1 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Uplay 更新(akamai) | static3.cdn.ubi.com、static2.cdn.ubi.com | ubisoftstatic3.rmbgame.net | 443 | — | 原版 |

### 公共 CDN（3 项，默认启用 3 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| 公共 CDN (jsDelivr) | cdn.jsdelivr.net、fastly.jsdelivr.net、gcore.jsdelivr.net | 直连（原域名） | 443 | ✅ | 补充 |
| 公共 CDN (UNPKG) | unpkg.com | 直连（原域名） | 443 | ✅ | 补充 |
| 公共 CDN (cdnjs / ASP.NET) | cdnjs.cloudflare.com、ajax.aspnetcdn.com、code.jquery.com、stackpath.bootstrapcdn.com | 直连（原域名） | 443 | ✅ | 补充 |

### Google 翻译（1 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Google 翻译 | translate.googleapis.com、translate.google.com、translate.googleusercontent.com | 直连（原域名） | 443 | — | 补充 |

### Spotify（2 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Spotify 网页 | open.spotify.com、spotify.com、open-exp.spotify.com | 直连（原域名） | 443 | — | 补充 |
| Spotify 客户端接口 | api.spotify.com、spclient.wg.spotify.com、apresolve.spotify.com、gew1-spclient.spotify.com | 直连（原域名） | 443 | — | 补充 |

### 国外验证平台（3 项，默认启用 3 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Google reCAPTCHA | www.google.com/recaptcha、www.gstatic.com/recaptcha | 重定向 → https://www.recaptcha.net | 443 | ✅ | 补充 |
| hCaptcha 验证码 | hcaptcha.com | 直连（原域名） | 443 | ✅ | 补充 |
| Cloudflare 验证码 | challenges.cloudflare.com | 直连（原域名） | 443 | ✅ | 补充 |

### Github（3 项，默认启用 3 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Github 网站 | github.com | 直连（原域名） | 443 | ✅ | 原版 |
| Github Raw(图片加载) | githubusercontent.com、raw.github.com、github.githubassets.com | 直连（原域名） | 443 | ✅ | 原版 |
| Github Gist | gist.github.com | 直连（原域名） | 443 | ✅ | 原版 |

### Roblox（2 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Roblox 网站 | roblox.com | 直连（原域名） | 443 | — | 补充 |
| Roblox 资源 CDN | rbxcdn.com、rbx.com | 直连（原域名） | 443 | — | 补充 |

### Mod.io（2 项，默认启用 0 项）

| 条目 | 匹配域名 | 转发目标 | 端口 | 默认 | 来源 |
| --- | --- | --- | --- | --- | --- |
| Mod.io 网站 | mod.io | 直连（原域名） | 443 | — | 补充 |
| Mod.io 资源 CDN | cdn.mod.io、thumb.mod.io | 直连（原域名） | 443 | — | 补充 |

## 三、需要你确认的 6 处判断

1. **第三方镜像归属**：`Steam 服务`、`Twitch 网页`、`Origin`、`Uplay` 的转发目标沿用原版 `*.rmbgame.net` 镜像。实测这些域名可解析且 443 可连通，但属于原作者/第三方服务器，长期可用性不由本项目保证。若你希望完全不依赖第三方，可将 `forwardDomainName` 置空（程序会回退为直连原域名 + 自定义 DNS + 去除 SNI）。
2. **`github.rmbgame.net` 已失效**（DNS 无记录），因此 `Github` 三个条目改为直连，未沿用原版镜像。
3. **`twitchchat.rmbgame.net` 443 不可连通**，`Twitch 直播聊天` 改为直连。原版 `Twitch 登录` 等条目硬编码了 2019 年的 AWS IP，已统一改为直连，避免 IP 失效导致打不开。
4. **`Google reCAPTCHA`** 采用重定向到 `https://www.recaptcha.net`（原版做法），仅对 `www.google.com/recaptcha`、`www.gstatic.com/recaptcha` 路径生效，不影响 Google 搜索等其他页面。
5. **补充分组的域名**（公共 CDN、Google 翻译、Spotify、Roblox、Mod.io）由我按各平台常用域名整理，原版仓库无对应数据，需你确认是否与实际使用场景一致、是否需要增删。
6. **分组图标**：原版图标由云端按 ImageId 下发，离线版改为品牌色圆角块 + 标识字符（S/T/O/U/C/译/♪/✓/G/R/M），非官方 Logo。若需要真实 Logo，需你提供图标文件或授权来源。

## 四、规则匹配与生效方式（便于判断数据是否合理）

- **匹配方式**：`domainNames` 中不含通配符时按 URL 子串匹配，因此填 `github.com` 会同时覆盖 `gist.github.com`、`api.github.com`；含 `*`/`?` 时按通配符整体匹配。命中顺序按 `rules.json` 数组顺序，先命中先生效，故同一分组内更具体的条目应排在前面。
- **直连条目的效果**：不使用镜像时，仍会执行 HTTP→HTTPS 升级、用自定义 DNS（默认系统 DNS，可配 223.5.5.5 等）解析目标、并移除 TLS ClientHello 中的 SNI，用于规避基于 SNI 的阻断；不改变目标 IP 归属。
- **hosts 模式**：`hosts` 字段是 hosts 模式下写入的域名列表，仅在 `appsettings.json` 中 `mode=hosts` 时生效，退出时按标记回滚。
