using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using Titanium.Web.Proxy;
using Titanium.Web.Proxy.EventArguments;
using Titanium.Web.Proxy.Http;
using Titanium.Web.Proxy.Models;
using Titanium.Web.Proxy.Network;
using Titanium.Web.Proxy.StreamExtended.Models;

namespace SteamTools.Accelerator
{
    /// <summary>
    /// 网络加速核心。从上游代理服务实现中剥离 UI、云服务与 DI 后独立化：
    /// 保留域名规则匹配、HTTP→HTTPS、重定向、上游 IP/SNI 改写、脚本注入、证书、hosts 与系统代理模式。
    /// </summary>
    public sealed class AcceleratorService : IDisposable
    {
        private readonly AcceleratorOptions _options;
        private readonly IReadOnlyCollection<AccelerationRule> _rules;
        private readonly IReadOnlyCollection<ScriptRule> _scripts;
        private readonly DnsResolver _dns = new DnsResolver();
        private readonly HostsFileService _hosts;
        private readonly SystemProxyService _systemProxy = new SystemProxyService(AppContext.BaseDirectory);
        private readonly ProxyServer _proxy = new ProxyServer();
        private readonly HttpClient _relayClient = new HttpClient();
        private ExplicitProxyEndPoint? _explicitEndPoint;
        private bool _disposed;

        public AcceleratorService(AcceleratorOptions options, IReadOnlyCollection<AccelerationRule> rules,
            IReadOnlyCollection<ScriptRule> scripts)
        {
            _options = options;
            _rules = rules;
            _scripts = scripts;
            _hosts = new HostsFileService(options.HostsFile);
        }

        public bool ProxyRunning => _proxy.ProxyRunning;

        /// <summary>运行期流量统计（连接 / 请求 / 字节），对外提供只读快照。</summary>
        public TrafficStatistics Traffic { get; } = new TrafficStatistics();

        public IReadOnlyCollection<AccelerationRule> Rules => _rules;

        public IReadOnlyCollection<ScriptRule> Scripts => _scripts;

        private IEnumerable<HttpHeader> JsHeader =>
            new List<HttpHeader> { new HttpHeader("Content-Type", "text/javascript;charset=UTF-8") };

        public async Task<bool> StartAsync()
        {
            try
            {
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

                _proxy.ExceptionFunc = ex => Logger.Error("代理内部异常：" + DescribeException(ex));
                _proxy.EnableHttp2 = true;
                _proxy.EnableConnectionPool = true;
                _proxy.CheckCertificateRevocation = X509RevocationMode.NoCheck;

                _proxy.BeforeRequest += OnRequest;
                _proxy.BeforeResponse += OnResponse;
                _proxy.ServerCertificateValidationCallback += OnCertificateValidation;

                // 流量统计接线：连接数为 socket 级（隧道模式同样有效）；
                // 请求数与字节数依赖解密（BeforeResponse 只在可解析的会话上触发）。
                // 注：Titanium 的 OnRequestBodyWrite / OnResponseBodyWrite 仅在 DEBUG 构建中存在，
                // 因此字节数改用 HTTP 头里的 Content-Length，chunked 响应不计入。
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

                Logger.Info($"代理已启动，模式：{_options.Mode}；规则 {_rules.Count} 条，脚本 {_scripts.Count} 个。");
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

            if (_options.EnableScript && _scripts.Count > 0)
                entries.Add(new HostsEntry(IPAddress.Loopback.ToString(), _options.LocalDomain));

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

            // 本地域名：提供脚本内容与 CORS 预检（hosts 指向回环，由代理自身接管）。
            if (request.Host.IndexOf(_options.LocalDomain, StringComparison.OrdinalIgnoreCase) >= 0)
            {
                if (string.Equals(request.Method, "OPTIONS", StringComparison.OrdinalIgnoreCase))
                {
                    e.Ok(string.Empty, CorsHeaders());
                    return;
                }

                var requestType = request.Headers.GetFirstHeader("requestType")?.Value;
                if (string.Equals(requestType, "xhr", StringComparison.OrdinalIgnoreCase))
                {
                    await RelayXhrAsync(e);
                    return;
                }

                var js = _scripts.FirstOrDefault(s => s.JsPathUrl == request.RequestUri.LocalPath);
                e.Ok(js?.Content ?? "404", JsHeader);
                return;
            }

            // 两级代理模式下规则交由上游处理；仅保留脚本注入。
            if (_rules.Count == 0 || _options.EnableUpstream) return;

            Traffic.CountRequest(request.Host);

            var matched = false;
            foreach (var rule in _rules)
            {
                if (!rule.Enable) continue;
                foreach (var host in rule.DomainNames)
                {
                    if (!RuleMatcher.MatchesUrl(request.RequestUri.AbsoluteUri, host)) continue;
                    matched = true;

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
                        var ip = (await _dns.ResolveAsync(address, ResolveServerList(address), _options.Ipv6))?.FirstOrDefault();
                        if (ip == null || IPAddress.IsLoopback(ip) || ip.Equals(IPAddress.Any))
                        {
                            Logger.Warn($"跳过规则 {rule.Name}：目标 {address} 解析为不可用地址。");
                            break;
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
                    return;
                }
            }

            if (!matched && e.ClientRemoteEndPoint != null && IPAddress.IsLoopback(e.ClientRemoteEndPoint.Address))
            {
                var ip = (await _dns.ResolveAsync(request.Host, AliOrNull(), _options.Ipv6))?.FirstOrDefault();
                if (ip == null || IPAddress.IsLoopback(ip)) e.TerminateSession();
                else e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, e.ClientRemoteEndPoint.Port);
            }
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

        private IPAddress[]? AliOrNull()
        {
            return _options.UseAliDnsInHostsMode && _options.IsHostsMode ? DnsResolver.AliDns : null;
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

        private IPAddress[]? ResolveServerList(string address)
        {
            if (!string.IsNullOrWhiteSpace(_options.DnsServer) && IPAddress.TryParse(_options.DnsServer, out var dns))
                return new[] { dns };
            return AliOrNull();
        }

        private IEnumerable<HttpHeader> CorsHeaders(string? origin = null)
        {
            return new List<HttpHeader>
            {
                new HttpHeader("Access-Control-Allow-Origin", origin ?? "*"),
                new HttpHeader("Access-Control-Allow-Headers", "*"),
                new HttpHeader("Access-Control-Allow-Methods", "*"),
                new HttpHeader("Access-Control-Allow-Credentials", "true")
            };
        }

        private async Task RelayXhrAsync(SessionEventArgs e)
        {
            var request = e.HttpClient.Request;
            var url = Uri.UnescapeDataString(request.RequestUri.Query.Replace("?request=", string.Empty));
            var origin = request.Headers.GetFirstHeader("Origin")?.Value ?? "*";
            var cookie = request.Headers.GetFirstHeader("x-accelerator-cookie")?.Value ??
                         request.Headers.GetFirstHeader("Cookie")?.Value;

            try
            {
                using var message = new HttpRequestMessage(
                    string.Equals(request.Method, "POST", StringComparison.OrdinalIgnoreCase)
                        ? HttpMethod.Post : HttpMethod.Get, url);
                if (!string.IsNullOrEmpty(cookie)) message.Headers.TryAddWithoutValidation("Cookie", cookie);

                var response = await _relayClient.SendAsync(message);
                var body = await response.Content.ReadAsStringAsync();
                e.Ok(body, CorsHeaders(origin));
            }
            catch (Exception ex)
            {
                Logger.Warn("本地 XHR 转发失败：" + ex.Message);
                e.Ok("500", CorsHeaders(origin));
            }
        }

        private async Task OnResponse(object sender, SessionEventArgs e)
        {
            Traffic.CountResponse();

            // 字节数按报文长度估算：优先读 Content-Length 头，其次取代理解析出的长度与已缓冲正文长度。
            Traffic.CountBytes(false, ResolveLength(e.HttpClient.Response));
            Traffic.CountBytes(true, ResolveLength(e.HttpClient.Request));

            // 免解密模式下拿不到 HTTPS 响应体，也不应改写任何内容。
            if (!_options.DecryptHttps) return;
            if (!_options.EnableScript || _scripts.Count == 0) return;

            var request = e.HttpClient.Request;
            var response = e.HttpClient.Response;
            if (!string.Equals(request.Method, "GET", StringComparison.OrdinalIgnoreCase) ||
                response.StatusCode != 200 ||
                response.ContentType?.IndexOf("text/html", StringComparison.OrdinalIgnoreCase) < 0)
                return;

            var scriptHtml = new StringBuilder();
            foreach (var script in _scripts)
            {
                var excluded = script.ExcludeDomainNames.Any(h => RuleMatcher.IsWildcard(request.RequestUri.AbsoluteUri, h));
                if (excluded) continue;

                foreach (var host in script.MatchDomainNames)
                {
                    var matched = host.StartsWith("/", StringComparison.Ordinal)
                        ? Regex.IsMatch(request.RequestUri.AbsoluteUri, host.Substring(1), RegexOptions.Compiled)
                        : RuleMatcher.IsWildcard(request.RequestUri.AbsoluteUri, host);
                    if (!matched) continue;

                    var csp = response.Headers.GetFirstHeader("Content-Security-Policy");
                    if (csp != null) response.Headers.RemoveHeader(csp);

                    scriptHtml.AppendLine(
                        $"<script type=\"text/javascript\" src=\"https://{_options.LocalDomain}{script.JsPathUrl}\"></script>");
                    break;
                }
            }

            if (scriptHtml.Length == 0) return;

            var doc = await e.GetResponseBodyAsString();
            var index = doc.LastIndexOf("</body>", StringComparison.OrdinalIgnoreCase);
            if (index < 0) index = doc.LastIndexOf("</head>", StringComparison.OrdinalIgnoreCase);
            if (index < 0) return;

            e.SetResponseBodyString(doc.Insert(index, scriptHtml.ToString()));
        }

        private async Task OnBeforeTunnelConnect(object sender, TunnelConnectSessionEventArgs e)
        {
            // 默认纯隧道透传：不改写 TLS，浏览器与源站端到端握手，无需根证书。
            e.DecryptSsl = false;
            if (e.HttpClient?.Request?.Host == null) return;

            Traffic.CountTunnel(e.HttpClient.Request.Host);

            if (e.HttpClient.Request.Host.IndexOf(_options.LocalDomain, StringComparison.OrdinalIgnoreCase) >= 0)
            {
                e.DecryptSsl = _options.DecryptHttps;
                return;
            }

            foreach (var rule in _rules.Where(r => r.Enable))
            {
                foreach (var host in rule.DomainNames)
                {
                    if (!RuleMatcher.MatchesUrl(e.HttpClient.Request.Url, host)) continue;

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
                        var ip = (await _dns.ResolveAsync(address, ResolveServerList(address), _options.Ipv6))?.FirstOrDefault();
                        if (ip != null && !IPAddress.IsLoopback(ip) && !ip.Equals(IPAddress.Any))
                            e.HttpClient.UpStreamEndPoint = new IPEndPoint(ip, rule.Port);
                    }

                    // 只有显式开启解密时才终止 TLS（脚本注入 / 路径重定向 / SNI 改写依赖解密）。
                    e.DecryptSsl = _options.DecryptHttps;
                    return;
                }
            }
        }

        /// <summary>取报文长度：优先 Content-Length 头，其次代理解析值，最后取已缓冲正文长度。</summary>
        private static long ResolveLength(RequestResponseBase? message)
        {
            if (message == null) return -1;

            var raw = message.Headers.GetFirstHeader("Content-Length")?.Value;
            if (long.TryParse(raw, out var parsed) && parsed > 0) return parsed;

            if (message.ContentLength > 0) return message.ContentLength;

            var body = message.Body;
            return body != null && body.Length > 0 ? body.Length : -1;
        }

        /// <summary>把异常链拼成一行，代理层的包装异常往往只有 InnerException 里才有真实原因。</summary>
        private static string DescribeException(Exception ex)        {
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

            if (_options.EnableScript && _scripts.Count > 0)
                Logger.Warn($"已有 {_scripts.Count} 个脚本，但脚本注入需要解密 HTTPS，免证书模式下不会注入。");
        }

        public void Dispose()
        {
            if (_disposed) return;
            Stop();
            _proxy.Dispose();
            _relayClient.Dispose();
            _disposed = true;
        }
    }
}
