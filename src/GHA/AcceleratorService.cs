using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using Titanium.Web.Proxy;
using Titanium.Web.Proxy.EventArguments;
using Titanium.Web.Proxy.Exceptions;
using Titanium.Web.Proxy.Http;
using Titanium.Web.Proxy.Models;
using Titanium.Web.Proxy.Network;
using Titanium.Web.Proxy.StreamExtended.Models;

namespace GHA
{
    /// <summary>
    /// 网络加速核心。从上游代理服务实现中剥离 UI、云服务与 DI 后独立化：
    /// 保留域名规则匹配、HTTP→HTTPS、重定向、上游 IP/SNI 改写、证书、hosts 与系统代理模式。
    /// </summary>
    public sealed class AcceleratorService : IDisposable
    {
        private readonly AcceleratorOptions _options;
        private readonly IReadOnlyCollection<AccelerationRule> _rules;
        private readonly DnsResolver _dns = new DnsResolver();
        private readonly HostsFileService _hosts;
        private readonly SystemProxyService _systemProxy = new SystemProxyService(AppContext.BaseDirectory);
        private readonly ProxyServer _proxy = new ProxyServer();
        private ExplicitProxyEndPoint? _explicitEndPoint;
        private bool _disposed;
        private bool _stopped;

        /// <summary>实际监听端口。原版在 26501 被占用时会改用随机空闲端口。</summary>
        private int _listenPort;

        // 已提示过分片的规则名：分片是按会话生效的，每条连接都打日志会刷屏，只提示一次。
        private readonly HashSet<string> _fragmentLogged = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        // 代理内部异常日志的合并状态：同一类错误在短时间内会按连接刷屏，合并后只保留计数。
        private readonly object _errorLogSync = new object();
        private string _lastErrorText = string.Empty;
        private DateTime _lastErrorAt;
        private int _mergedErrorCount;
        private static readonly TimeSpan ErrorMergeWindow = TimeSpan.FromSeconds(15);

        public AcceleratorService(AcceleratorOptions options, IReadOnlyCollection<AccelerationRule> rules)
        {
            _options = options;
            _rules = rules;
            _hosts = new HostsFileService(options.HostsFile);
        }

        public bool ProxyRunning => _proxy.ProxyRunning;

        /// <summary>运行期流量统计（连接 / 请求 / 字节），对外提供只读快照。</summary>
        public TrafficStatistics Traffic { get; } = new TrafficStatistics();

        public IReadOnlyCollection<AccelerationRule> Rules => _rules;

        public async Task<bool> StartAsync()
        {
            try
            {
                // 上一次若以 hosts 模式异常退出，带标记的条目会残留。此时即使改用 system 模式启动，
                // 这些条目仍会把域名指向本机未监听的 443，表现为"检测正常但浏览器打不开"；
                // 而 DNS 查询绕过 hosts，检测端更发现不了。因此无论当前模式，启动前先清理一次。
                if (_hosts.ContainsManagedBlock())
                {
                    if (_hosts.RemoveHostsByTag())
                        Logger.Info("已清理上次运行遗留的 hosts 条目。");
                    else
                        Logger.Warn("检测到遗留的 hosts 条目但清理失败，可能需要管理员权限；" +
                                    "这会导致对应域名被指向本机，浏览器访问失败。");
                }

                if (_options.DecryptHttps)
                {
                    // 原版流程：启动前必须已信任根证书；未信任则先删旧证书、重建并信任，失败即拒绝启动。
                    // 解密是改上游端点与 SNI 的前提，证书不可用会导致握手全部失败，因此不做降级。
                    ConfigureCertificateManager();
                    _proxy.CertificateManager.RootCertificate = _proxy.CertificateManager.LoadRootCertificate();

                    if (!IsCertificateInstalled(_proxy.CertificateManager.RootCertificate))
                    {
                        Logger.Info("根证书未安装或已失效，开始重建并信任。");
                        DeleteCertificate();
                        if (!SetupCertificate())
                        {
                            Logger.Error("证书准备失败，代理未启动。");
                            return false;
                        }
                    }
                    else
                    {
                        Logger.Info("根证书已信任，启用 HTTPS 解密（命中规则的连接才会被解密）。");
                    }
                }
                else
                {
                    Logger.Info("免证书模式：不解密 HTTPS，仅做隧道转发与上游端点替换；不会生成或安装根证书。");
                    LogDecryptOnlyRules();
                }

                _proxy.ExceptionFunc = LogProxyException;
                _proxy.EnableConnectionPool = true;

                // 解密连接默认不协商 HTTP/2，理由见 AcceleratorOptions.EnableHttp2 的注释：
                // 本程序的功能（上游端点替换、SNI 改写）都在 CONNECT 层完成，与 HTTP 版本无关，
                // 而 Titanium 的 h2 是有状态的最小实现，头块一旦解错会让整条连接的请求全部失败。
                // 关闭后浏览器在解密连接上走 HTTP/1.1；隧道是字节透传，对端 h2 不受影响。
                _proxy.EnableHttp2 = _options.EnableHttp2;
                if (_options.EnableHttp2)
                    Logger.Info("解密连接已启用 HTTP/2（实验特性，异常流量下可能中断单条连接）。");

                // 解密会话里，Titanium 会在完成客户端握手前先向上游建立连接（HTTP/2 探测 + 预取）。
                // 默认 20 秒的建连超时一旦撞上被污染/失效的 IP，客户端握手就会被挂住二十秒，
                // 浏览器先行放弃，日志里刷出成片的 "Couldn't authenticate host ... Stream is already closed"。
                // 收到 10 秒：跨境站点正常建连远小于此值，异常地址也能尽快失败。
                _proxy.ConnectTimeOutSeconds = 10;
                _proxy.CheckCertificateRevocation = X509RevocationMode.NoCheck;

                _proxy.BeforeRequest += OnRequest;
                _proxy.BeforeResponse += OnResponse;
                _proxy.ServerCertificateValidationCallback += OnCertificateValidation;

                // 流量统计接线：
                //   连接数 —— socket 级计数，隧道/解密模式均有效；
                //   上/下行字节 —— CONNECT 隧道由 OnBeforeTunnelConnect 里的原始字节事件统计（免解密也有效）；
                //   请求数/响应数 —— 只有可解析的会话才有（明文 HTTP 或已解密 HTTPS）。
                // 注：Titanium 的 OnRequestBodyWrite / OnResponseBodyWrite 只在 DEBUG 构建里触发，
                // 因此明文 HTTP 的字节仍按 Content-Length 头估算（chunked 响应不计入）。
                _proxy.ClientConnectionCountChanged += (_, __) => Traffic.SetActiveConnections(_proxy.ClientConnectionCount);
                _proxy.OnClientConnectionCreate += (_, __) =>
                {
                    Traffic.CountConnection();
                    return Task.CompletedTask;
                };

                var ip = IPAddress.Parse(_options.ProxyIp);

                if (!_options.IsHostsMode)
                {
                    // 原版：端口被占用时改用随机空闲端口，而不是直接启动失败。
                    _listenPort = _options.ProxyPort;
                    if (PortInUse(_listenPort))
                    {
                        _listenPort = GetRandomUnusedPort();
                        Logger.Warn($"端口 {_options.ProxyPort} 已被占用，改用 {_listenPort}。");
                    }

                    _explicitEndPoint = new ExplicitProxyEndPoint(ip, _listenPort, _options.DecryptHttps);
                    if (!_options.DecryptHttps) _explicitEndPoint.GenericCertificate = CreateTunnelPlaceholderCertificate();
                    _explicitEndPoint.BeforeTunnelConnectRequest += OnBeforeTunnelConnect;
                    _proxy.AddEndPoint(_explicitEndPoint);
                }
                else
                {
                    _listenPort = _options.HostProxyPort;
                    _proxy.AddEndPoint(new TransparentProxyEndPoint(ip, _options.HostProxyPort, _options.DecryptHttps));
                    if (_options.HostHttpPort > 0)
                        _proxy.AddEndPoint(new TransparentProxyEndPoint(ip, _options.HostHttpPort, false));

                    if (_options.ManageHosts && !ApplyHosts()) return false;
                }

                if (_options.EnableSocks5)
                    _proxy.AddEndPoint(new SocksProxyEndPoint(ip, _options.Socks5Port, _options.DecryptHttps));

                if (_options.EnableUpstream && !string.IsNullOrWhiteSpace(_options.UpstreamHost))
                {
                    _proxy.UpStreamHttpsProxy = new ExternalProxy(_options.UpstreamHost, _options.UpstreamPort)
                    {
                        ProxyDnsRequests = true,
                        BypassLocalhost = true,
                        ProxyType = ParseExternalProxyType(_options.UpstreamType),
                        UserName = _options.UpstreamUser,
                        Password = _options.UpstreamPassword
                    };
                    _proxy.ForwardToUpstreamGateway = true;
                }

                _proxy.Start();

                if (!_options.IsHostsMode && _explicitEndPoint != null)
                {
                    if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
                    {
                        _systemProxy.Apply(ResolveSystemProxyHost(), _listenPort);
                    }
                    else
                    {
                        Logger.Warn("当前平台不自动修改系统代理；请将 HTTP/HTTPS 代理指向 " +
                                    $"{_options.ProxyIp}:{_listenPort}。");
                    }
                }

                Logger.Info($"代理已启动，模式：{_options.Mode}；规则 {_rules.Count} 条，启用 {_rules.Count(r => r.Enable)} 条。");
                return await Task.FromResult(true);
            }
            catch (Exception ex)
            {
                Logger.Error($"启动代理失败：{ex}");
                Stop();
                return false;
            }
        }

        public void Stop()
        {
            // 界面关闭时 Shutdown 与 Dispose 都会走到这里，重复执行会导致
            // 「系统代理已还原」「代理已停止」各打两遍，因此只做一次。
            if (_stopped) return;
            _stopped = true;

            try
            {
                if (_proxy.ProxyRunning)
                {
                    _proxy.BeforeRequest -= OnRequest;
                    _proxy.BeforeResponse -= OnResponse;
                    _proxy.ServerCertificateValidationCallback -= OnCertificateValidation;
                    if (_explicitEndPoint != null)
                        _explicitEndPoint.BeforeTunnelConnectRequest -= OnBeforeTunnelConnect;
                    _proxy.Stop();
                }

                if (!_options.IsHostsMode && _explicitEndPoint != null &&
                    RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
                {
                    _systemProxy.Restore();
                }

                if (_options.IsHostsMode && _options.ManageHosts) _hosts.RemoveHostsByTag();

                FlushMergedErrors();
                Logger.Info("代理已停止。");
            }
            catch (Exception ex)
            {
                Logger.Error("停止代理时出错：" + ex.Message);
            }
        }

        /// <summary>根证书所在目录（pfx 私钥与 cer 公钥）。供界面打开目录使用。</summary>
        public string CertificateDirectory => Path.Combine(AppContext.BaseDirectory, "certs");

        /// <summary>安装（创建并尝试信任）根证书。与启动流程使用同一实现。</summary>
        public bool EnsureCertificate()
        {
            ConfigureCertificateManager();
            _proxy.CertificateManager.RootCertificate = _proxy.CertificateManager.LoadRootCertificate();
            return SetupCertificate();
        }

        /// <summary>
        /// 删除本地根证书文件，并从当前用户受信任根证书存储中移除。
        ///
        /// 注意 Subject 与 Issuer 的区别：证书本身的 Subject 是 "{name} Certificate"，
        /// "{name} Certificate Authority" 只是它的 Issuer。早期按 Issuer 字样查找，
        /// 结果一条都匹配不到，导致每次重建都把新证书追加进存储、旧证书永久残留。
        /// 这里先按当前根证书实例移除（原版做法），再按精确 Subject 兜底清理历史残留。
        /// </summary>
        public bool DeleteCertificate()
        {
            try
            {
                var dir = CertificateDirectory;
                var name = _options.CertificateName;
                var subject = $"CN={name} Certificate";

                ConfigureCertificateManager();
                var manager = _proxy.CertificateManager;
                if (manager.RootCertificate == null)
                    manager.RootCertificate = manager.LoadRootCertificate();

                try
                {
                    manager.RemoveTrustedRootCertificate();
                }
                catch (Exception ex)
                {
                    Logger.Warn("按证书实例移除失败，改用 Subject 匹配清理：" + ex.Message);
                }

                // 必须置空，否则后续 CreateRootCertificate 会认为根证书已存在而直接返回，
                // 结果存储里没有证书、SetupCertificate 判定未受信任，启动被拒。
                manager.RootCertificate = null;

                using (var store = new X509Store(StoreName.Root, StoreLocation.CurrentUser))
                {
                    store.Open(OpenFlags.ReadWrite);
                    var stale = store.Certificates
                        .Find(X509FindType.FindBySubjectName, $"{name} Certificate", false)
                        .Cast<X509Certificate2>()
                        .Where(c => string.Equals(c.Subject, subject, StringComparison.OrdinalIgnoreCase))
                        .ToList();

                    foreach (var cert in stale) store.Remove(cert);
                    if (stale.Count > 0) Logger.Info($"已从受信任根证书存储移除 {stale.Count} 条历史证书。");
                }

                foreach (var file in new[] { $"{name}.Certificate.pfx", $"{name}.Certificate.cer" })
                {
                    var path = Path.Combine(dir, file);
                    if (File.Exists(path)) File.Delete(path);
                }

                Logger.Info("已删除根证书。");
                return true;
            }
            catch (Exception ex)
            {
                Logger.Error("删除证书失败：" + ex.Message);
                return false;
            }
        }

        private bool ApplyHosts()
        {
            var entries = new List<HostsEntry>();
            foreach (var rule in _rules.Where(r => r.Enable))
            {
                foreach (var host in rule.Hosts)
                {
                    if (host.Contains(' '))
                    {
                        var parts = host.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
                        if (parts.Length >= 2) entries.Add(new HostsEntry(parts[0], parts[1]));
                    }
                    else
                    {
                        entries.Add(new HostsEntry(IPAddress.Loopback.ToString(), host));
                    }
                }
            }

            if (entries.Count == 0) return true;
            return _hosts.UpdateHosts(entries);
        }

        /// <summary>
        /// 配置证书管理器。与 <see cref="SetupCertificate"/> 分开，是因为原版流程需要
        /// 「先按既有 pfx 加载 → 判断是否已信任 → 未信任才重建」，配置必须早于判断。
        /// </summary>
        private void ConfigureCertificateManager()
        {
            var dir = CertificateDirectory;
            Directory.CreateDirectory(dir);
            var name = _options.CertificateName;

            _proxy.CertificateManager.CertificateEngine = CertificateEngine.BouncyCastle;
            _proxy.CertificateManager.PfxFilePath = Path.Combine(dir, $"{name}.Certificate.pfx");
            _proxy.CertificateManager.RootCertificateIssuerName = $"{name} Certificate Authority";
            _proxy.CertificateManager.RootCertificateName = $"{name} Certificate";
            _proxy.CertificateManager.CertificateValidDays = _options.CertificateValidDays;
        }

        /// <summary>
        /// 创建根证书并信任，返回最终是否已受信任（与原版 <c>SetupCertificate</c> 一致）。
        /// 调用前需已完成 <see cref="ConfigureCertificateManager"/>；未信任则返回 false，
        /// 由调用方决定是否中止启动——原版正是在此处中止。
        /// </summary>
        private bool SetupCertificate()
        {
            if (!_proxy.CertificateManager.CreateRootCertificate(true) ||
                _proxy.CertificateManager.RootCertificate == null)
            {
                Logger.Error("创建根证书失败。");
                return false;
            }

            var cerPath = Path.Combine(CertificateDirectory, $"{_options.CertificateName}.Certificate.cer");
            ExportCer(_proxy.CertificateManager.RootCertificate, cerPath);
            Logger.Info($"根证书已导出：{cerPath}");

            if (_options.TrustCertificate && RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
            {
                try
                {
                    _proxy.CertificateManager.TrustRootCertificate();
                }
                catch (Exception ex)
                {
                    Logger.Warn("自动信任根证书失败，请手动安装 .cer 文件：" + ex.Message);
                }
            }
            else if (RuntimeInformation.IsOSPlatform(OSPlatform.Linux))
            {
                Logger.Warn("Linux 平台需手动信任根证书，否则 HTTPS 解密会触发证书警告。");
            }

            _proxy.CertificateManager.EnsureRootCertificate();

            var installed = IsCertificateInstalled(_proxy.CertificateManager.RootCertificate);
            if (!installed)
                Logger.Error("根证书仍未受信任：请手动安装 certs 目录下的 .cer 后重试。");

            return installed;
        }

        private static void ExportCer(X509Certificate2 certificate, string path)
        {
            var content = new StringBuilder();
            content.AppendLine("-----BEGIN CERTIFICATE-----");
            content.AppendLine(Convert.ToBase64String(certificate.Export(X509ContentType.Cert),
                Base64FormattingOptions.InsertLineBreaks));
            content.AppendLine("-----END CERTIFICATE-----");
            File.WriteAllText(path, content.ToString(), new System.Text.UTF8Encoding(false));
        }

        /// <summary>
        /// 根证书是否已装入当前用户的受信任根存储。
        ///
        /// 用指纹比对而不是 <c>X509Certificate2Collection.Contains</c>：后者依赖对象相等性，
        /// 对「从 pfx 加载（含私钥）」与「存储中枚举（可能不含私钥）」的两个实例并不可靠，
        /// 会稳定返回 false，导致每次启动都重复重建根证书（实测每次约 18 秒）。
        /// 指纹（SHA-1 哈希）只取决于证书内容，不受私钥与实例来源影响。
        /// </summary>
        private static bool IsCertificateInstalled(X509Certificate2? certificate)
        {
            if (certificate == null || certificate.NotAfter <= DateTime.Now) return false;
            if (RuntimeInformation.IsOSPlatform(OSPlatform.Linux)) return true;

            using var store = new X509Store(StoreName.Root, StoreLocation.CurrentUser);
            store.Open(OpenFlags.ReadOnly);

            foreach (var stored in store.Certificates)
            {
                if (string.Equals(stored.Thumbprint, certificate.Thumbprint, StringComparison.OrdinalIgnoreCase))
                    return true;
            }

            return false;
        }

        private static ExternalProxyType ParseExternalProxyType(string value)
        {
            return Enum.TryParse<ExternalProxyType>(value, true, out var type) ? type : ExternalProxyType.Socks5;
        }

        private static Task OnCertificateValidation(object sender, CertificateValidationEventArgs e)
        {
            e.IsValid = true;
            return Task.CompletedTask;
        }

        private async Task OnRequest(object sender, SessionEventArgs e)
        {
            var request = e.HttpClient.Request;
            if (request.Host == null) return;

            // 两级代理模式下规则交由上游处理。
            if (_rules.Count == 0 || _options.EnableUpstream) return;

            Traffic.CountRequest(request.Host);

            // 取最具体的一条规则：主机名完全相等的优先，其次后缀匹配中 pattern 最长者。
            // 这样 gist.github.com 会命中专用规则，而不是被 github.com 先吃掉。
            var rule = RuleMatcher.FindBest(_rules.Where(r => r.Enable), request.RequestUri.AbsoluteUri);

            if (rule == null)
            {
                // 未命中任何规则。此处只处理 hosts / 透明代理模式：那时域名被指向本机，
                // 必须自行解析真实地址，否则会连回自己形成环回。
                //
                // 系统代理模式下客户端永远是 127.0.0.1，若也走这段，就会把上游端口
                // 错设成客户端源端口（高位随机数），明文请求直接超时。原版这个分支
                // 本就为透明代理而写，这里按模式收紧。
                if (_options.IsHostsMode &&
                    e.ClientRemoteEndPoint != null &&
                    IPAddress.IsLoopback(e.ClientRemoteEndPoint.Address))
                {
                    var ip = await ResolveUsableAsync(request.Host, 443);
                    if (ip == null) e.TerminateSession();
                    else e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, e.ClientRemoteEndPoint.Port);
                }
                return;
            }

            // 原版：明文请求直接把 RequestUri 改写为 https 后继续处理，不发 301。
            // 解密会话中该改写对后续上游连接直接生效；之前用 301 会让客户端多一次往返。
            if (string.Equals(request.RequestUri.Scheme, "http", StringComparison.OrdinalIgnoreCase))
            {
                request.RequestUri = new Uri(request.RequestUri.AbsoluteUri.Remove(0, 4).Insert(0, "https"));
            }

            if (rule.Redirect && !string.IsNullOrWhiteSpace(rule.ForwardDomainName))
            {
                var url = rule.ForwardDomainName
                    .Replace("{path}", request.RequestUri.AbsolutePath)
                    .Replace("{args}", request.RequestUri.Query);

                // 原版区分两种重定向目标：绝对地址替换 scheme://host，相对路径只替换 host。
                request.RequestUri = new Uri(IsHttpUrl(url)
                    ? request.RequestUri.AbsoluteUri.Replace(
                        request.RequestUri.Scheme + "://" + request.RequestUri.Host, url)
                    : request.RequestUri.AbsoluteUri.Replace(request.RequestUri.Host, url));
                return;
            }

            if (e.HttpClient.UpStreamEndPoint == null)
            {
                var address = ResolveTargetAddress(rule, request.Host);
                var ip = await ResolveUsableAsync(address, rule.Port);
                if (ip == null || IPAddress.IsLoopback(ip) || ip.Equals(IPAddress.Any))
                {
                    Logger.Warn($"跳过规则 {rule.Name}：目标 {address} 解析为不可用地址。");
                    return;
                }
                e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, rule.Port);
            }

            var extensions = e.HttpClient.ConnectRequest?.ClientHelloInfo?.Extensions;
            if (extensions != null)
            {
                if (!string.IsNullOrWhiteSpace(rule.ServerName))
                {
                    if (extensions.TryGetValue("server_name", out var sni))
                    {
                        extensions["server_name"] = new SslExtension(sni.Value, sni.Name, rule.ServerName, sni.Position);
                    }
                }
                else if (UsesMirror(rule))
                {
                    // 只有「指向第三方镜像」的规则才需要抹掉 SNI：镜像并没有该域名的证书，
                    // 原版靠"不校验上游证书 + 不带 SNI 落到默认站点"换取可用。
                    //
                    // 直连规则（ForwardDomainName / ForwardDomainIP 为空）绝不能删 SNI：
                    // 此时上游就是原站本身，SNI 是它定位虚拟主机与证书的唯一依据。
                    // 实测删掉后 github.com 的上游握手会被 CDN 直接断开，
                    // 日志表现为 "Stream is already closed" 且页面打不开。
                    extensions.Remove("server_name");
                }
            }

            Logger.Debug($"命中规则 {rule.Name}: {request.RequestUri.AbsoluteUri}");
        }

        /// <summary>
        /// 系统代理应写入的主机名。监听地址为 0.0.0.0 / :: 时不能直接写进代理串
        /// （0.0.0.0 不是合法的连接目标），统一回落为 127.0.0.1；
        /// 同时避免使用 localhost，防止先解析到 ::1 而代理只监听 IPv4。
        /// </summary>
        private string ResolveSystemProxyHost()
        {
            var ip = _options.ProxyIp;
            if (string.IsNullOrWhiteSpace(ip)) return "127.0.0.1";
            if (ip == "0.0.0.0" || ip == "::" || ip == "*") return "127.0.0.1";
            return ip;
        }

        /// <summary>解析显式配置的 DNS 服务器；未配置或格式非法时返回 null。</summary>
        private IPAddress[]? ConfiguredDns()
        {
            return !string.IsNullOrWhiteSpace(_options.DnsServer) &&
                   IPAddress.TryParse(_options.DnsServer.Trim(), out var dns)
                ? new[] { dns }
                : null;
        }

        /// <summary>
        /// 取规则的转发目标。原版规则均指向自有镜像节点，离线规则集中部分条目为「直连」，
        /// 此时回退为原始请求域名，仍保留自定义 DNS 解析与 SNI 改写能力。
        /// </summary>
        private static string ResolveTargetAddress(AccelerationRule rule, string requestHost)
        {
            var address = rule.ForwardDomainIsNameOrIP ? rule.ForwardDomainName : rule.ForwardDomainIP;
            if (string.IsNullOrWhiteSpace(address)) return requestHost;

            // 重定向（Redirect）规则的 ForwardDomainName 是带 scheme 的完整地址，例如
            // "https://www.recaptcha.net"。直接拿去解析必然失败，结果是上游仍连原域名——
            // 对 recaptcha 这类「原域名本来就不通」的规则等于没有加速，隧道阶段就会断链。
            // 这里取其中的主机名，让上游先连到可达的落地站，再由 OnRequest 改写请求地址。
            if (rule.Redirect && Uri.TryCreate(address, UriKind.Absolute, out var uri) &&
                !string.IsNullOrWhiteSpace(uri.Host))
            {
                return uri.Host;
            }

            return address;
        }

        /// <summary>
        /// 该规则是否由本机直连上游（原版的 Local / ServerAccelerate）。
        /// 只有这两类需要在代理侧解析并替换上游端点；其余类型交给上游或按重定向处理。
        /// </summary>
        private static bool IsDirectUpstreamRule(AccelerationRule rule)
            => string.Equals(rule.ProxyType, "Local", StringComparison.OrdinalIgnoreCase)
               || string.Equals(rule.ProxyType, "ServerAccelerate", StringComparison.OrdinalIgnoreCase);

        /// <summary>判断重定向目标是否为绝对 http(s) 地址（原版 Browser2.IsHttpUrl 的等价实现）。</summary>
        private static bool IsHttpUrl(string url)
            => !string.IsNullOrWhiteSpace(url)
               && (url.StartsWith("http://", StringComparison.OrdinalIgnoreCase)
                   || url.StartsWith("https://", StringComparison.OrdinalIgnoreCase));

        /// <summary>端口是否已被监听（用于原版「端口占用则换随机端口」的行为）。</summary>
        private static bool PortInUse(int port)
        {
            try
            {
                var properties = System.Net.NetworkInformation.IPGlobalProperties.GetIPGlobalProperties();
                foreach (var endpoint in properties.GetActiveTcpListeners())
                {
                    if (endpoint.Port == port) return true;
                }
            }
            catch
            {
                // 查询失败时按未占用处理，交由后续启动异常兜底
            }

            return false;
        }

        /// <summary>取一个当前空闲的端口（由系统分配后再释放）。</summary>
        private static int GetRandomUnusedPort()
        {
            var listener = new TcpListener(IPAddress.Loopback, 0);
            try
            {
                listener.Start();
                return ((IPEndPoint)listener.LocalEndpoint).Port;
            }
            finally
            {
                listener.Stop();
            }
        }

        private Task OnResponse(object sender, SessionEventArgs e)
        {
            Traffic.CountResponse();

            // 字节数按报文长度统计。
            // 解密模式下 HTTPS 会话被还原成 HTTP 后才会触发本回调，此时必须按 Content-Length 计入；
            // 纯隧道透传的会话根本不会触发本回调，其字节由隧道层原始收发事件统计，因此不会重复计数。
            Traffic.CountBytes(false, ResolveLength(e.HttpClient.Response));
            Traffic.CountBytes(true, ResolveLength(e.HttpClient.Request));

            return Task.CompletedTask;
        }

        private async Task OnBeforeTunnelConnect(object sender, TunnelConnectSessionEventArgs e)
        {
            // 原版：先置为透传，仅命中规则的连接才在下方改为解密。
            e.DecryptSsl = false;

            // 隧道层的字节统计。加密载荷无法在 HTTP 层拆包，但 Titanium 在 CONNECT 会话上
            // 暴露原始字节事件：DataSent = 客户端发往目标（上行），DataReceived = 目标回给客户端（下行）。
            // 免证书模式下这是唯一能拿到真实吞吐的位置，也是「上传 / 下载」长期为 0 B 的根因修复点。
            e.DataSent += (_, args) => Traffic.CountBytes(true, args.Count);
            e.DataReceived += (_, args) => Traffic.CountBytes(false, args.Count);

            if (e.HttpClient?.Request?.Host == null) return;

            Traffic.CountTunnel(e.HttpClient.Request.Host);

            // 隧道阶段用主机名匹配：CONNECT 行没有路径，带路径的规则必须靠这一步才能进入解密。
            var rule = RuleMatcher.FindBestForTunnel(_rules.Where(r => r.Enable), e.HttpClient.Request.Url);
            if (rule == null) return;

            // 分片只对免解密隧道有意义：解密模式下由本地 TLS 栈重新发起握手，分段不会到达 DPI。
            // 保留该能力供兼容模式使用，默认（解密）模式下恒不触发。
            if (!_options.DecryptHttps && rule.FragmentClientHello && _options.FragmentClientHelloDelayMs > 0)
            {
                e.ClientHelloSplitDelayMs = _options.FragmentClientHelloDelayMs;
                LogFragmentOnce(rule);
            }

            if (_options.DecryptHttps)
            {
                // 原版核心：命中规则的连接一律解密，使后续 OnRequest 能读到请求行与 ClientHello，
                // 从而改写上游端点与 server_name 扩展。未命中规则的连接在上方已返回，保持透传。
                e.DecryptSsl = true;

                // 原版同样在这一层顺带改一次上游端点（OnRequest 里还会再判断一次），
                // 这样即使某个会话不进入 BeforeRequest，端点替换也已经生效。
                if (IsDirectUpstreamRule(rule))
                {
                    var address = ResolveTargetAddress(rule, e.HttpClient.Request.Host);
                    var ip = await ResolveUsableAsync(address, rule.Port);
                    if (ip != null && !IPAddress.IsLoopback(ip) && !ip.Equals(IPAddress.Any))
                        e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, rule.Port);
                }

                return;
            }

            // 以下为免证书兼容模式（decryptHttps=false），行为保持此前实现不变。
            // 镜像规则依赖把 SNI 改写成镜像域名，而 SNI 只有解密后才能改；
            // 此时若仍指向镜像 IP，握手会因 SNI 仍是原域名被重置（实测 RST），比直连更差，故直接放行。
            if (UsesMirror(rule)) return;

            if (IsDirectUpstreamRule(rule))
            {
                var address = ResolveTargetAddress(rule, e.HttpClient.Request.Host);
                var ip = await ResolveUsableAsync(address, rule.Port);
                if (ip != null && !IPAddress.IsLoopback(ip) && !ip.Equals(IPAddress.Any))
                    e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, rule.Port);
            }
        }

        /// <summary>每条规则只提示一次分片已生效，避免按连接刷屏。</summary>
        private void LogFragmentOnce(AccelerationRule rule)
        {
            lock (_fragmentLogged)
            {
                if (!_fragmentLogged.Add(rule.Name)) return;
            }

            Logger.Info($"规则 {rule.Name} 已启用 ClientHello 分片（两段间隔 {_options.FragmentClientHelloDelayMs} ms，仅隧道模式）。");
        }

        /// <summary>
        /// 取报文长度：只读 Content-Length 头所对应的 <see cref="RequestResponseBase.ContentLength"/>。
        /// 不能用 Body —— 204 / 304 等无正文响应会抛 BodyNotFoundException，
        /// 该异常在 BeforeResponse 里抛出会中断整条会话（日志中的「Response don't have a body.」即此）。
        /// </summary>
        private static long ResolveLength(RequestResponseBase? message)
        {
            if (message == null) return -1;
            var length = message.ContentLength;
            return length > 0 ? length : -1;
        }

        /// <summary>
        /// 解析转发目标地址，并在多个候选里挑一个真正能连上的。
        ///
        /// 之前（照抄原版）只取「第一个 A 记录」，不做任何校验。实测在本机网络下这套逻辑会稳定踩坑：
        ///   · github.com —— 系统 DNS 给出 20.247.166.64 / 57.155.223.240 这类不可达地址，
        ///     公共 DNS 给出 20.205.243.166（可达）；
        ///   · gist.github.com —— 恰好相反，阿里返回 8.7.198.45、腾讯返回 159.24.3.173 都不可达，
        ///     而系统 DNS 顺着 CNAME 给出可用的 20.205.243.166。
        /// 也就是说「哪个 DNS 更准」不是固定属性，不能靠优先级拍死，必须按实际连通性选。
        ///
        /// 做法：configured → 公共 → 系统 全部结果去重后并发 TCP 探活，取第一个连通的；
        /// 全部失败时仍返回第一个候选（交给上游报错，日志里能看到具体 IP）。
        /// 结果按 host+port 缓存，成功 5 分钟、失败 20 秒，避免每条连接都做 DNS 与探活。
        /// </summary>
        private async Task<IPAddress?> ResolveUsableAsync(string address, int port)
        {
            if (string.IsNullOrWhiteSpace(address)) return null;

            var key = address + "|" + port;
            if (_resolveCache.TryGetValue(key, out var cached) && cached.ExpireAt > DateTime.UtcNow)
                return cached.Address;

            var result = await resolveUncachedAsync(address, port);

            _resolveCache[key] = new ResolvedTarget
            {
                Address = result,
                ExpireAt = DateTime.UtcNow.Add(result == null
                    ? TimeSpan.FromSeconds(20)
                    : TimeSpan.FromMinutes(5))
            };

            return result;
        }

        private async Task<IPAddress?> resolveUncachedAsync(string address, int port)
        {
            if (ConfiguredDns() == null && IPAddress.TryParse(address, out var literal))
                return literal;

            var candidates = await collectCandidatesAsync(address);
            if (candidates.Length == 0) return null;
            if (candidates.Length == 1) return candidates[0];

            var probes = candidates.Select(ip => probeAsync(ip, port)).ToList();
            while (probes.Count > 0)
            {
                var finished = await Task.WhenAny(probes);
                probes.Remove(finished);

                var ip = await finished;
                if (ip != null) return ip;
            }

            // 全部不可达：仍返回第一个，让后续错误信息带上真实 IP，便于判断是不是 DNS 污染。
            return candidates[0];
        }

        private async Task<IPAddress[]> collectCandidatesAsync(string address)
        {
            var list = await DnsResolver.CollectCandidatesAsync(address, ConfiguredDns(),
                _options.PreferPublicDns, _options.Ipv6, _dns);

            return list.Where(ip => ip != null
                                    && !IPAddress.IsLoopback(ip)
                                    && !ip.Equals(IPAddress.Any)
                                    && !ip.Equals(IPAddress.IPv6Any)
                                    && !ip.IsIPv6LinkLocal)
                       .ToArray();
        }

        /// <summary>探活单个候选地址。只做 TCP 建连，不发送任何应用层数据。</summary>
        private static async Task<IPAddress?> probeAsync(IPAddress ip, int port)
        {
            try
            {
                using var client = new TcpClient(ip.AddressFamily);
                using var cts = new CancellationTokenSource(ProbeTimeoutMs);
                await client.ConnectAsync(ip, port, cts.Token);
                return ip;
            }
            catch
            {
                return null;
            }
        }

        /// <summary>单次探活超时。跨境地址正常建连远小于此值，超时即判定不可用。</summary>
        private const int ProbeTimeoutMs = 1500;

        /// <summary>解析结果缓存；失败结果只缓存 20 秒，便于网络恢复后尽快重试。</summary>
        private readonly ConcurrentDictionary<string, ResolvedTarget> _resolveCache =
            new ConcurrentDictionary<string, ResolvedTarget>(StringComparer.OrdinalIgnoreCase);

        private sealed class ResolvedTarget
        {
            public IPAddress? Address { get; set; }

            public DateTime ExpireAt { get; set; }
        }

        /// <summary>
        /// 代理内部异常统一出口。做三件事，目的都是让日志只反映真实故障：
        ///
        ///   1. 补会话域名 —— 库的英文套话本身看不出是哪个站点；
        ///   2. 按故障归属分级 —— 客户端主动断开、上游不可达属外部条件，
        ///      记成 ERROR 会让真正的程序缺陷淹没在噪声里；
        ///   3. 同类异常（类别 + 域名 + 描述前缀）在 15 秒窗口内合并计数。
        /// </summary>
        private void LogProxyException(Exception ex)
        {
            var fault = ClassifyFault(ex, out var hint);
            var hostPart = DescribeSessionHost(ex);
            var text = "代理内部异常：" + DescribeException(ex) + hostPart + hint;

            // 聚合键剔除随时间变化的部分（端口、IP、毫秒），否则同一故障每出现一次都被当成新错误。
            var key = fault + "|" + hostPart + "|" + Headline(DescribeException(ex));
            var merged = 0;

            lock (_errorLogSync)
            {
                var now = DateTime.UtcNow;
                if (key == _lastErrorText && now - _lastErrorAt < ErrorMergeWindow)
                {
                    _mergedErrorCount++;
                    _lastErrorAt = now;
                    return;
                }

                merged = _mergedErrorCount;
                _mergedErrorCount = 0;
                _lastErrorText = key;
                _lastErrorAt = now;
            }

            if (merged > 0)
                Logger.Warn($"上一类代理异常在 {ErrorMergeWindow.TotalSeconds:0} 秒内重复出现 {merged} 次，已合并显示。");

            switch (fault)
            {
                case ProxyFault.DnsNoRecord:
                    // Windows 连接性探测会周期性查询只有 AAAA 记录的名字，按 ERROR 记会持续刷屏。
                    Logger.Info(text);
                    break;

                case ProxyFault.ClientAbort:
                case ProxyFault.UpstreamUnreachable:
                case ProxyFault.UpstreamProtocol:
                case ProxyFault.DerivedInvalidUri:
                    Logger.Warn(text);
                    break;

                default:
                    Logger.Error(text);
                    break;
            }

            // 一行式描述不足以定位「不支持请求的操作」这类没有内层异常的框架错误，
            // 需要调用栈才能看出是哪一步抛的。默认关闭；排查时设置 GHA_LOG_STACK=1。
            if (LogFullStack && fault == ProxyFault.ProxyDefect) Logger.Error(ex.ToString());
        }

        /// <summary>取描述前半段并抹掉数字串，作为聚合键的可读部分。</summary>
        private static string Headline(string description)
        {
            const int max = 96;
            var head = description.Length <= max ? description : description.Substring(0, max);
            return Regex.Replace(head, "[0-9]+", "#");
        }

        /// <summary>是否输出完整调用栈（环境变量 GHA_LOG_STACK=1 时开启）。</summary>
        private static readonly bool LogFullStack =
            string.Equals(Environment.GetEnvironmentVariable("GHA_LOG_STACK"), "1", StringComparison.Ordinal);

        /// <summary>
        /// 本次异常是否只是「客户端在 TLS 握手完成前断开」。
        ///
        /// Titanium 在伪造证书握手失败时统一抛
        /// <c>Couldn't authenticate host 'x' with certificate 'y'</c>，
        /// 但内层原因可能完全不同：最典型的是内层 <c>Stream is already closed</c>，
        /// 即客户端（浏览器）在服务端开始握手时已经关掉这条连接——Chrome 会为每个域名
        /// 预开多条连接、页面一取消就整批断开，这是正常现象而非加速故障。
        /// </summary>
        private static bool IsClientAbort(Exception ex)
        {
            for (var current = ex; current != null; current = current.InnerException)
            {
                var message = current.Message;
                if (!string.IsNullOrEmpty(message) &&
                    message.IndexOf("Couldn't authenticate host", StringComparison.OrdinalIgnoreCase) >= 0)
                    return true;
            }

            return false;
        }

        /// <summary>把尚未汇报的合并计数补一条 WARN，避免「被合并的错误」在日志里彻底消失。</summary>
        private void FlushMergedErrors()
        {
            int merged;
            lock (_errorLogSync)
            {
                merged = _mergedErrorCount;
                _mergedErrorCount = 0;
            }

            if (merged > 0)
                Logger.Warn($"本次运行中同类代理异常另有 {merged} 次重复（已合并显示）。");
        }

        /// <summary>从代理异常（可能被多层包装）中取出会话域名，拼成「（host）」后缀。</summary>
        private static string DescribeSessionHost(Exception ex)
        {
            try
            {
                for (var current = ex; current != null; current = current.InnerException)
                {
                    var host = (current as ProxyHttpException)?.Session?.HttpClient?.Request?.Host;
                    if (!string.IsNullOrWhiteSpace(host)) return $"（{host}）";
                }
            }
            catch
            {
                // 会话可能已释放，取不到域名不影响记录异常本身
            }

            return string.Empty;
        }

        /// <summary>故障归属。既决定日志级别，也决定是否需要人工干预。</summary>
        private enum ProxyFault
        {
            /// <summary>客户端在握手完成前断开：预连接、页面取消、扩展拦截，均非本程序故障。</summary>
            ClientAbort,

            /// <summary>上游不可达：DNS 污染、IP 失效、SNI 阻断。</summary>
            UpstreamUnreachable,

            /// <summary>上游返回了无法解析的响应（状态行畸形等），属对端行为。</summary>
            UpstreamProtocol,

            /// <summary>域名没有对应类型的记录，典型是只有 AAAA 的 IPv6 专用探测名。</summary>
            DnsNoRecord,

            /// <summary>头块解码失败的派生现象：请求行缺失导致 URL 无法构造。</summary>
            DerivedInvalidUri,

            /// <summary>代理自身缺陷：证书生成、协议实现、URL 构造等。</summary>
            ProxyDefect
        }

        /// <summary>
        /// 把异常链归到一个故障类别，并给出可操作的中文说明。
        ///
        /// 判定的顺序是按「越靠上游越关键」排的：客户端自己断开 > 派生现象 > 解析问题
        /// > 协议实现缺陷 > 网络可达性。顺序错会导致某一类永远被前面的规则吞掉。
        /// </summary>
        private static ProxyFault ClassifyFault(Exception ex, out string hint)
        {
            var chain = DescribeException(ex);
            hint = string.Empty;

            if (IsClientAbort(ex))
            {
                hint = "（客户端在 TLS 握手完成前断开：浏览器预连接、页面取消或证书校验被拒，可忽略）";
                return ProxyFault.ClientAbort;
            }

            // 「Invalid URI: 'http://'」是头块解码失败的下游产物：method / authority / path
            // 全为空时 Request.Url 会拼出裸 "http://"。它本身不是独立故障，
            // 单独归类才能避免一个真实缺陷产出两条 ERROR。
            if (chain.IndexOf("Invalid URI", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（请求头不完整，无法构造目标地址；多由 HTTP/2 头块解码失败派生，该流已被中断）";
                return ProxyFault.DerivedInvalidUri;
            }

            for (var current = ex; current != null; current = current.InnerException)
            {
                if (current is SocketException socket && socket.SocketErrorCode == SocketError.NoData)
                {
                    hint = "（域名存在但没有该类型的记录：若只有 AAAA（如 ipv6.msftconnecttest.com），"
                           + "属 IPv6 专用名，可忽略）";
                    return ProxyFault.DnsNoRecord;
                }
            }

            if (chain.IndexOf("Failed to decode HTTP/2 headers", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（HTTP/2 头块解码失败：HPACK 状态与对端不同步，该流已被中断；"
                       + "可在 appsettings.json 关闭 enableHttp2 规避）";
                return ProxyFault.ProxyDefect;
            }

            if (chain.IndexOf("Couldn't create a certificate", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（伪造证书生成失败：请删除程序目录下的 certs 文件夹后重启，以重建根证书）";
                return ProxyFault.ProxyDefect;
            }

            if (chain.IndexOf("Could not establish connection to", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（上游地址不可达：多为 DNS 返回了污染或已失效的 IP，也可能是该地址被阻断）";
                return ProxyFault.UpstreamUnreachable;
            }

            if (chain.IndexOf("Invalid http status code", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（上游返回了无法解析的状态行：多为服务端对该请求直接断开或返回非标准响应，"
                       + "属对端行为）";
                return ProxyFault.UpstreamProtocol;
            }

            if (chain.IndexOf("Stream is already closed", StringComparison.OrdinalIgnoreCase) >= 0 ||
                chain.IndexOf("Connection was aborted", StringComparison.OrdinalIgnoreCase) >= 0 ||
                chain.IndexOf("read operation failed", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                hint = "（上游在握手阶段断开：该域名多被 SNI 阻断，属目标不可达，不是本机故障）";
                return ProxyFault.UpstreamUnreachable;
            }

            return ProxyFault.ProxyDefect;
        }

        /// <summary>把异常链拼成一行，代理层的包装异常往往只有 InnerException 里才有真实原因。</summary>
        private static string DescribeException(Exception ex)
        {
            var text = ex.Message;
            for (var inner = ex.InnerException; inner != null; inner = inner.InnerException)
            {
                if (string.IsNullOrWhiteSpace(inner.Message)) continue;
                text += " ← " + inner.Message;
            }

            return text;
        }

        /// <summary>
        /// 免解密模式下 Titanium 仍会检查显式端点是否具备证书，从而触发根证书创建与安装。
        /// 这里给一个仅存在于内存、不写入证书存储的临时自签证书，绕开该检查；它从不参与握手。
        /// </summary>
        private static X509Certificate2 CreateTunnelPlaceholderCertificate()
        {
            using var rsa = RSA.Create(2048);
            var request = new CertificateRequest("CN=Accelerator Tunnel Placeholder", rsa,
                HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
            using var cert = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddYears(1));
            return new X509Certificate2(cert.Export(X509ContentType.Pfx, "tunnel"), "tunnel",
                X509KeyStorageFlags.Exportable);
        }

        /// <summary>规则是否指向第三方镜像（需要改写 SNI 才能工作）。</summary>
        private static bool UsesMirror(AccelerationRule rule)
            => !string.IsNullOrWhiteSpace(rule.ForwardDomainName) || !string.IsNullOrWhiteSpace(rule.ForwardDomainIP);

        /// <summary>免解密模式下，把这些依赖解密的规则显式列出来，避免“勾了却没效果”的误解。</summary>
        private void LogDecryptOnlyRules()
        {
            var mirror = _rules.Where(r => r.Enable && UsesMirror(r)).Select(r => r.Name).Distinct().ToArray();
            if (mirror.Length > 0)
                Logger.Warn("以下规则使用第三方镜像、需改写 SNI，免证书模式下不生效（保持直连）：" + string.Join("、", mirror));

            var redirect = _rules.Where(r => r.Enable && r.Redirect).Select(r => r.Name).ToArray();
            if (redirect.Length > 0)
                Logger.Warn("以下规则依赖 HTTPS 解密（路径重定向），免证书模式下不生效：" + string.Join("、", redirect));
        }

        public void Dispose()
        {
            if (_disposed) return;
            Stop();
            _proxy.Dispose();
            _disposed = true;
        }
    }
}
