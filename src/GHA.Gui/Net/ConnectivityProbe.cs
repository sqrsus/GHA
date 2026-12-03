using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using GHA;

namespace GHA.Gui
{
    /// <summary>
    /// 单个域名的连通性探测结果：解析地址、是否可用、耗时与展示文案。
    /// </summary>
    public sealed class ProbeResult
    {
        public bool Ok { get; set; }

        /// <summary>被探测的主机名，多域名规则下用于说明是哪一条通过。</summary>
        public string Host { get; set; } = "";

        public string Address { get; set; } = "—";

        public string StatusText { get; set; } = "待检测";

        public string Color { get; set; } = "#9CA3AF";

        public long ElapsedMs { get; set; }
    }

    /// <summary>
    /// 连通性探测：DNS 多来源取候选 → 逐个 TCP 443 → TLS 握手（带 SNI 与证书校验）→ 一次 HTTP HEAD。
    ///
    /// 两个设计要点：
    ///   1. 必须走到 HTTP 状态行。只做 TCP 握手会产生假阳性：某些地址能完成三次握手、甚至完成 TLS，
    ///      但应用层永远不返回数据，此时浏览器打不开而检测显示正常。
    ///   2. 必须遍历候选地址。同一域名的不同解析来源会给出不同 A 记录，可用性又随时间变化，
    ///      只测第一个候选会把"当前这个地址不通"误报成"域名不可用"。
    ///
    /// 解析顺序与加速服务共用 <see cref="DnsResolver.CollectCandidatesAsync"/>，
    /// 保证"检测用的地址"就是"代理会连的地址"。探测本身直连、不经过代理进程，
    /// 因此它验证的是解析与线路，而不是代理转发是否正常。
    /// </summary>
    public static class ConnectivityProbe
    {
        private const int DefaultTimeoutMs = 12000;
        private const int PerEndpointTimeoutMs = 4000;
        private const int HttpsPort = 443;

        /// <summary>把规则里的域名规范化：去掉协议、路径、通配符与端口，只留主机名。</summary>
        public static string NormalizeHost(string value)
        {
            if (string.IsNullOrWhiteSpace(value)) return null;

            var host = value.Trim();

            var scheme = host.IndexOf("://", StringComparison.Ordinal);
            if (scheme >= 0) host = host.Substring(scheme + 3);

            var slash = host.IndexOf('/');
            if (slash >= 0) host = host.Substring(0, slash);

            if (host.StartsWith("*.", StringComparison.Ordinal)) host = host.Substring(2);

            var colon = host.IndexOf(':');
            if (colon > 0) host = host.Substring(0, colon);

            return host.Length == 0 ? null : host;
        }

        public static async Task<ProbeResult> RunAsync(string host, int timeoutMs = DefaultTimeoutMs)
        {
            var target = NormalizeHost(host);
            var watch = Stopwatch.StartNew();

            if (target == null)
            {
                return Fail(target ?? "", null, "无可用域名", watch);
            }

            using var budget = new CancellationTokenSource(timeoutMs);

            // ---------- 1. DNS：收集全部候选，与加速服务同一实现 ----------
            IPAddress[] candidates = Array.Empty<IPAddress>();
            try
            {
                var options = AcceleratorHost.Options;
                var configured = ParseDns(options?.DnsServer);
                var preferPublic = options == null || options.PreferPublicDns || options.IsHostsMode;

                candidates = await DnsResolver.CollectCandidatesAsync(target, configured, preferPublic, false);
            }
            catch
            {
                // 解析异常统一按解析失败展示
            }

            var usable = FilterUsable(candidates);
            if (usable.Length == 0)
            {
                return Fail(target, null, "DNS 解析失败", watch);
            }

            // ---------- 2. 逐个候选做端到端探测，任一成功即可 ----------
            ProbeResult last = null;

            foreach (var address in usable)
            {
                if (budget.IsCancellationRequested) break;

                using var perEndpoint = CancellationTokenSource.CreateLinkedTokenSource(budget.Token);
                perEndpoint.CancelAfter(PerEndpointTimeoutMs);

                var result = await ProbeEndpointAsync(target, address, perEndpoint.Token, watch);
                if (result.Ok) return result;

                last = result;
            }

            return last ?? Fail(target, null, "检测超时", watch);
        }

        /// <summary>对单个地址做 TCP → TLS → HTTP 的完整探测。</summary>
        private static async Task<ProbeResult> ProbeEndpointAsync(
            string target, IPAddress address, CancellationToken token, Stopwatch watch)
        {
            using var tcp = new TcpClient();
            try
            {
                await tcp.ConnectAsync(address, HttpsPort, token);
            }
            catch (OperationCanceledException)
            {
                return Fail(target, address, "连接超时", watch);
            }
            catch
            {
                return Fail(target, address, "连接失败", watch);
            }

            var policyErrors = SslPolicyErrors.None;

            using var ssl = new SslStream(tcp.GetStream(), false, (_, __, ___, errors) =>
            {
                policyErrors = errors;
                return true;
            });

            try
            {
                await ssl.AuthenticateAsClientAsync(
                    new SslClientAuthenticationOptions { TargetHost = target }, token);
            }
            catch (OperationCanceledException)
            {
                return Fail(target, address, "TLS 超时", watch);
            }
            catch
            {
                return Fail(target, address, "TLS 握手失败", watch);
            }

            if (policyErrors != SslPolicyErrors.None)
            {
                return Fail(target, address, "证书异常：" + DescribePolicyErrors(policyErrors), watch);
            }

            var request = $"HEAD / HTTP/1.1\r\nHost: {target}\r\n" +
                          "User-Agent: GHA-Probe/1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n";

            try
            {
                var bytes = Encoding.ASCII.GetBytes(request);
                await ssl.WriteAsync(bytes, token);
                await ssl.FlushAsync(token);

                using var reader = new StreamReader(ssl, Encoding.ASCII, false, 1024, leaveOpen: true);
                var statusLine = await reader.ReadLineAsync().WaitAsync(token);
                var code = ParseStatusCode(statusLine);

                if (code <= 0)
                {
                    return Fail(target, address, "HTTP 响应异常", watch);
                }

                watch.Stop();

                // 收到合法状态行即证明端到端可用；4xx/5xx 属于站点侧语义，不是链路故障。
                return new ProbeResult
                {
                    Ok = true,
                    Host = target,
                    Address = address.ToString(),
                    StatusText = $"{code} · {watch.ElapsedMilliseconds} ms",
                    Color = "#34D399",
                    ElapsedMs = watch.ElapsedMilliseconds
                };
            }
            catch (OperationCanceledException)
            {
                return Fail(target, address, "HTTP 无响应", watch);
            }
            catch
            {
                return Fail(target, address, "HTTP 无响应", watch);
            }
        }

        private static ProbeResult Fail(string host, IPAddress address, string status, Stopwatch watch)
        {
            return new ProbeResult
            {
                Ok = false,
                Host = host,
                Address = address?.ToString() ?? "—",
                StatusText = status,
                Color = "#F87171",
                ElapsedMs = watch.ElapsedMilliseconds
            };
        }

        private static IPAddress[] ParseDns(string dns)
        {
            return !string.IsNullOrWhiteSpace(dns) && IPAddress.TryParse(dns.Trim(), out var parsed)
                ? new[] { parsed }
                : null;
        }

        private static IPAddress[] FilterUsable(IPAddress[] addresses)
        {
            if (addresses == null || addresses.Length == 0) return Array.Empty<IPAddress>();

            var result = new List<IPAddress>(addresses.Length);
            foreach (var ip in addresses)
            {
                if (ip == null) continue;
                if (IPAddress.IsLoopback(ip)) continue;
                if (ip.Equals(IPAddress.Any) || ip.Equals(IPAddress.IPv6Any)) continue;
                result.Add(ip);
            }

            return result.ToArray();
        }

        private static int ParseStatusCode(string statusLine)
        {
            if (string.IsNullOrWhiteSpace(statusLine)) return 0;

            // 形如 "HTTP/1.1 200 OK"
            var parts = statusLine.Split(' ', 3, StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length < 2) return 0;

            return int.TryParse(parts[1], out var code) && code >= 100 && code <= 599 ? code : 0;
        }

        private static string DescribePolicyErrors(SslPolicyErrors errors)
        {
            if ((errors & SslPolicyErrors.RemoteCertificateNotAvailable) != 0) return "未提供证书";
            if ((errors & SslPolicyErrors.RemoteCertificateNameMismatch) != 0) return "域名不匹配";
            if ((errors & SslPolicyErrors.RemoteCertificateChainErrors) != 0) return "证书链不受信任";
            return errors.ToString();
        }
    }
}
