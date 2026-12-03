using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Titanium.Web.Proxy;
using Titanium.Web.Proxy.EventArguments;
using Titanium.Web.Proxy.Exceptions;
using Titanium.Web.Proxy.Http;
using Titanium.Web.Proxy.Models;
using Titanium.Web.Proxy.Network;
using Titanium.Web.Proxy.StreamExtended.Models;
using Titanium.Web.Proxy.StreamExtended.Network;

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
        private readonly HostsFileService _hosts;
        private readonly SystemProxyService _systemProxy = new SystemProxyService(AppContext.BaseDirectory);
        private readonly ProxyServer _proxy = new ProxyServer();
        private ExplicitProxyEndPoint? _explicitEndPoint;
        private bool _disposed;
        private bool _stopped;

        // 解析结果缓存：同一域名的候选地址在短时间内复用，避免每次 CONNECT 都重新探测。
        private readonly ConcurrentDictionary<string, (IPAddress Ip, DateTime ExpireAt)> _addressCache =
            new ConcurrentDictionary<string, (IPAddress Ip, DateTime ExpireAt)>();

        private const int AddressCacheMinutes = 5;
        private const int ProbeTimeoutMs = 3000;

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
                    if (!SetupCertificate())
                    {
                        Logger.Error("证书准备失败，代理未启动。");
                        return false;
                    }
                }
                else
                {
                    Logger.Info("免证书模式：不解密 HTTPS，仅做隧道转发与上游端点替换；不会生成或安装根证书。");
                    LogDecryptOnlyRules();
                }

                _proxy.ExceptionFunc = LogProxyException;
                _proxy.EnableHttp2 = true;
                _proxy.EnableConnectionPool = true;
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
                    _explicitEndPoint = new ExplicitProxyEndPoint(ip, _options.ProxyPort, _options.DecryptHttps);
                    if (!_options.DecryptHttps) _explicitEndPoint.GenericCertificate = CreateTunnelPlaceholderCertificate();
                    _explicitEndPoint.BeforeTunnelConnectRequest += OnBeforeTunnelConnect;
                    _proxy.AddEndPoint(_explicitEndPoint);
                }
                else
                {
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
                        _systemProxy.Apply(ResolveSystemProxyHost(), _options.ProxyPort);
                    }
                    else
                    {
                        Logger.Warn("当前平台不自动修改系统代理；请将 HTTP/HTTPS 代理指向 " +
                                    $"{_options.ProxyIp}:{_options.ProxyPort}。");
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

                // 换网络后旧解析结果可能已失效，停止时一并清空。
                _addressCache.Clear();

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
        public bool EnsureCertificate() => SetupCertificate();

        /// <summary>删除本地根证书文件，并从当前用户受信任根证书存储中移除。</summary>
        public bool DeleteCertificate()
        {
            try
            {
                var dir = CertificateDirectory;
                var name = _options.CertificateName;

                using (var store = new X509Store(StoreName.Root, StoreLocation.CurrentUser))
                {
                    store.Open(OpenFlags.ReadWrite);
                    foreach (var cert in store.Certificates
                        .Find(X509FindType.FindBySubjectName, $"{name} Certificate Authority", false))
                    {
                        store.Remove(cert);
                    }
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

        private bool SetupCertificate()
        {
            var dir = Path.Combine(AppContext.BaseDirectory, "certs");
            Directory.CreateDirectory(dir);
            var name = _options.CertificateName;

            _proxy.CertificateManager.CertificateEngine = CertificateEngine.BouncyCastle;
            _proxy.CertificateManager.PfxFilePath = Path.Combine(dir, $"{name}.Certificate.pfx");
            _proxy.CertificateManager.RootCertificateIssuerName = $"{name} Certificate Authority";
            _proxy.CertificateManager.RootCertificateName = $"{name} Certificate";
            _proxy.CertificateManager.CertificateValidDays = _options.CertificateValidDays;
            _proxy.CertificateManager.RootCertificate = _proxy.CertificateManager.LoadRootCertificate();

            if (IsCertificateInstalled(_proxy.CertificateManager.RootCertificate)) return true;

            if (!_proxy.CertificateManager.CreateRootCertificate(true) ||
                _proxy.CertificateManager.RootCertificate == null)
            {
                Logger.Error("创建根证书失败。");
                return false;
            }

            var cerPath = Path.Combine(dir, $"{name}.Certificate.cer");
            ExportCer(_proxy.CertificateManager.RootCertificate, cerPath);
            Logger.Info($"根证书已导出：{cerPath}");

            if (_options.TrustCertificate && RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
            {
                try
                {
                    _proxy.CertificateManager.TrustRootCertificate();
                    _proxy.CertificateManager.EnsureRootCertificate();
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

            return true;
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

        private static bool IsCertificateInstalled(X509Certificate2? certificate)
        {
            if (certificate == null || certificate.NotAfter <= DateTime.Now) return false;
            if (RuntimeInformation.IsOSPlatform(OSPlatform.Linux)) return true;
            using var store = new X509Store(StoreName.Root, StoreLocation.CurrentUser);
            store.Open(OpenFlags.ReadOnly);
            return store.Certificates.Contains(certificate);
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
                // 未命中任何规则：只处理被 hosts/透明代理导到本机的流量，其余直接放行。
                if (e.ClientRemoteEndPoint != null && IPAddress.IsLoopback(e.ClientRemoteEndPoint.Address))
                {
                    var ip = await ResolveFirstAsync(request.Host, e.ClientRemoteEndPoint.Port);
                    if (ip == null) e.TerminateSession();
                    else e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, e.ClientRemoteEndPoint.Port);
                }
                return;
            }

            // 命中规则的 HTTP 请求统一升级到 HTTPS。
            // 明文连接无法在会话内升级为 TLS，直接改 RequestUri 会让上游中止会话，
            // 因此改为显式 301，由客户端重新发起 TLS 连接后再进入下面的一致性处理。
            if (string.Equals(request.RequestUri.Scheme, "http", StringComparison.OrdinalIgnoreCase))
            {
                var httpsUrl = request.RequestUri.AbsoluteUri.Remove(0, 4).Insert(0, "https");
                Logger.Debug($"命中规则 {rule.Name}：HTTP 跳转 HTTPS {httpsUrl}");
                e.Redirect(httpsUrl, true);
                return;
            }

            if (rule.Redirect && !string.IsNullOrWhiteSpace(rule.ForwardDomainName))
            {
                var url = rule.ForwardDomainName
                    .Replace("{path}", request.RequestUri.AbsolutePath)
                    .Replace("{args}", request.RequestUri.Query);
                request.RequestUri = new Uri(request.RequestUri.AbsoluteUri
                    .Replace(request.RequestUri.Scheme + "://" + request.RequestUri.Host, url));
                return;
            }

            if (e.HttpClient.UpStreamEndPoint == null)
            {
                var address = ResolveTargetAddress(rule, request.Host);
                var ip = await ResolveFirstAsync(address, rule.Port);
                if (ip == null)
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
                else
                {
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

        /// <summary>
        /// 是否优先使用公共 DNS。hosts 模式下必须启用：此时 hosts 已把域名指向本机，
        /// 继续用系统解析会得到回环地址，形成环路。
        /// </summary>
        private bool UsePublicDns => _options.PreferPublicDns || _options.IsHostsMode;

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
            return string.IsNullOrWhiteSpace(address) ? requestHost : address;
        }

        private Task OnResponse(object sender, SessionEventArgs e)
        {
            Traffic.CountResponse();

            // CONNECT 隧道会话的字节由隧道层原始收发统计（见 OnBeforeTunnelConnect），
            // 这里只补明文 HTTP，避免同一段流量被记两遍。
            if (e.HttpClient.ConnectRequest == null)
            {
                Traffic.CountBytes(false, ResolveLength(e.HttpClient.Response));
                Traffic.CountBytes(true, ResolveLength(e.HttpClient.Request));
            }

            return Task.CompletedTask;
        }

        private async Task OnBeforeTunnelConnect(object sender, TunnelConnectSessionEventArgs e)
        {
            // 默认纯隧道透传：不改写 TLS，浏览器与源站端到端握手，无需根证书。
            e.DecryptSsl = false;

            // 隧道层的字节统计。加密载荷无法在 HTTP 层拆包，但 Titanium 在 CONNECT 会话上
            // 暴露原始字节事件：DataSent = 客户端发往目标（上行），DataReceived = 目标回给客户端（下行）。
            // 免证书模式下这是唯一能拿到真实吞吐的位置，也是「上传 / 下载」长期为 0 B 的根因修复点。
            e.DataSent += (_, args) => Traffic.CountBytes(true, args.Count);
            e.DataReceived += (_, args) => Traffic.CountBytes(false, args.Count);

            if (e.HttpClient?.Request?.Host == null) return;

            Traffic.CountTunnel(e.HttpClient.Request.Host);

            var rule = RuleMatcher.FindBest(_rules.Where(r => r.Enable), e.HttpClient.Request.Url);
            if (rule == null) return;

            // 免解密下唯一能对抗「SNI 字符串检测」的手段：只重排 TCP 分段，不动字节。
            // 解密模式不适用——那时由本地 TLS 栈重新发起握手，分段不会到达 DPI。
            if (!_options.DecryptHttps && rule.FragmentClientHello && _options.FragmentClientHelloDelayMs > 0)
            {
                e.ClientHelloSplitDelayMs = _options.FragmentClientHelloDelayMs;
                LogFragmentOnce(rule);
            }

            // 上游端点替换在隧道层即可完成，不需要解密：TCP 连到解析出的 IP/镜像，
            // TLS 握手仍由浏览器与对端完成（SNI 保持原域名）。
            if (string.Equals(rule.ProxyType, "Local", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(rule.ProxyType, "ServerAccelerate", StringComparison.OrdinalIgnoreCase))
            {
                // 镜像规则依赖把 SNI 改写成镜像域名，而 SNI 在 ClientHello 内、只有解密后才能改。
                // 免证书模式下若仍指向镜像 IP，握手会因 SNI 仍是原域名被重置（实测 RST），
                // 比直连更差，因此这里直接放行不做改写。
                if (!_options.DecryptHttps && UsesMirror(rule)) return;

                var address = ResolveTargetAddress(rule, e.HttpClient.Request.Host);
                var ip = await ResolveFirstAsync(address, rule.Port);
                if (ip != null)
                    e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, rule.Port);
            }

            // 只有显式开启解密时才终止 TLS（路径重定向 / SNI 改写依赖解密）。
            e.DecryptSsl = _options.DecryptHttps;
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
        /// 解析并选出当前可用的目标地址。
        ///
        /// 解析会收集多个来源的候选（显式 DNS → 公共 DNS → 系统 DNS）；不同来源对同一域名
        /// 可能给出不同的 A 记录，且各地址的可用性随时间变化——实测 github.com 会在
        /// 「公共 DNS 地址不通、系统 DNS 地址可用」之间反复。因此这里并发探活取最先连通的，
        /// 而不是盲取第一个。结果按主机名缓存，避免每次 CONNECT 都探测。
        /// </summary>
        private async Task<IPAddress?> ResolveFirstAsync(string address, int port = 443)
        {
            var key = (_options.Ipv6 ? "6:" : "4:") + address.ToLowerInvariant();
            if (_addressCache.TryGetValue(key, out var cached) && cached.ExpireAt > DateTime.UtcNow)
                return cached.Ip;

            var candidates = await DnsResolver.CollectCandidatesAsync(
                address, ConfiguredDns(), UsePublicDns, _options.Ipv6);

            var usable = new List<IPAddress>();
            foreach (var ip in candidates)
            {
                if (ip == null) continue;
                if (IPAddress.IsLoopback(ip)) continue;
                if (ip.Equals(IPAddress.Any) || ip.Equals(IPAddress.IPv6Any)) continue;
                usable.Add(ip);
            }

            if (usable.Count == 0) return null;

            // 单候选无需探测（省一次往返）；多候选并发探活，取最先拿到 HTTP 响应的。
            var chosen = usable.Count == 1 ? usable[0] : await PickResponsiveAsync(usable, port, address);

            // 全部探活失败时退回第一个候选：保留"可能刚好恢复"的机会，而不是直接放弃加速。
            if (chosen == null) chosen = usable[0];

            _addressCache[key] = (chosen, DateTime.UtcNow.AddMinutes(AddressCacheMinutes));
            return chosen;
        }

        /// <summary>
        /// 并发探测候选地址，返回最先拿到 HTTP 状态行的那个；全部失败返回 null。
        ///
        /// 判据必须走到 HTTP，TCP 和 TLS 都不够：实测解析结果里混有大量"443 可连、TLS 也能
        /// 完成握手（0.19 s 左右）、但发什么请求都不返回字节"的地址。只测 TCP 或只测 TLS
        /// 都会把这类地址选中，表现正是浏览器一直转圈、而端口检测显示正常。
        /// 证书不做校验——这里只判断"这个地址背后是否真的有一个能应答 HTTP 的服务"。
        /// </summary>
        private static async Task<IPAddress?> PickResponsiveAsync(
            IReadOnlyList<IPAddress> candidates, int port, string sniHost)
        {
            using var cts = new CancellationTokenSource(ProbeTimeoutMs);
            var pending = new List<Task<IPAddress?>>(candidates.Count);

            foreach (var ip in candidates)
            {
                pending.Add(TryHttpAsync(ip, port, sniHost, cts.Token));
            }

            while (pending.Count > 0)
            {
                var finished = await Task.WhenAny(pending);
                var result = await finished;
                pending.Remove(finished);

                if (result == null) continue;

                cts.Cancel();
                return result;
            }

            return null;
        }

        private static async Task<IPAddress?> TryHttpAsync(
            IPAddress ip, int port, string sniHost, CancellationToken token)
        {
            try
            {
                using var tcp = new TcpClient(ip.AddressFamily);
                await tcp.ConnectAsync(ip, port, token);

                using var ssl = new SslStream(tcp.GetStream(), false, (_, __, ___, ____) => true);
                await ssl.AuthenticateAsClientAsync(
                    new SslClientAuthenticationOptions { TargetHost = sniHost }, token);

                var request = $"HEAD / HTTP/1.1\r\nHost: {sniHost}\r\n" +
                              "User-Agent: GHA-Probe/1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n";

                await ssl.WriteAsync(Encoding.ASCII.GetBytes(request), token);
                await ssl.FlushAsync(token);

                using var reader = new StreamReader(ssl, Encoding.ASCII, false, 1024, leaveOpen: true);
                var statusLine = await reader.ReadLineAsync().WaitAsync(token);

                if (string.IsNullOrWhiteSpace(statusLine) ||
                    !statusLine.StartsWith("HTTP/", StringComparison.OrdinalIgnoreCase))
                {
                    return null;
                }

                return ip;
            }
            catch
            {
                return null;
            }
        }

        /// <summary>
        /// 代理内部异常统一出口：补上会话域名（否则只有库的英文套话无法定位），
        /// 并把 15 秒内完全相同的错误合并计数，避免一次断网刷出整屏同样的 ERROR。
        /// </summary>
        private void LogProxyException(Exception ex)
        {
            var text = "代理内部异常：" + DescribeException(ex)
                       + DescribeSessionHost(ex) + DescribeCauseHint(ex);
            var merged = 0;

            lock (_errorLogSync)
            {
                var now = DateTime.UtcNow;
                if (text == _lastErrorText && now - _lastErrorAt < ErrorMergeWindow)
                {
                    _mergedErrorCount++;
                    _lastErrorAt = now;
                    return;
                }

                merged = _mergedErrorCount;
                _mergedErrorCount = 0;
                _lastErrorText = text;
                _lastErrorAt = now;
            }

            if (merged > 0)
                Logger.Warn($"上一类代理异常在 {ErrorMergeWindow.TotalSeconds:0} 秒内重复出现 {merged} 次，已合并显示。");

            Logger.Error(text);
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

        /// <summary>
        /// 把常见的底层失败翻译成一句可操作的中文说明。
        /// 例如 Windows 的「请求的名称有效，但是找不到请求的类型的数据」= WSA NO_DATA(11004)，
        /// 含义是域名存在但没有 A 记录，属于解析问题而非代理故障。
        /// </summary>
        private static string DescribeCauseHint(Exception ex)
        {
            for (var current = ex; current != null; current = current.InnerException)
            {
                if (current is SocketException socket && socket.SocketErrorCode == SocketError.NoData)
                    return "（目标域名没有 A 记录，DNS 返回 NO_DATA）";
            }

            return string.Empty;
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
