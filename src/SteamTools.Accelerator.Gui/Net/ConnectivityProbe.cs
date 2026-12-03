using System;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Threading.Tasks;
using SteamTools.Accelerator;

namespace SteamTools.Accelerator.Gui
{
    /// <summary>
    /// 单个域名的连通性探测结果：解析地址、是否连通、耗时与展示文案。
    /// </summary>
    public sealed class ProbeResult
    {
        public bool Ok { get; set; }

        public string Address { get; set; } = "—";

        public string StatusText { get; set; } = "待检测";

        public string Color { get; set; } = "#9CA3AF";

        public long ElapsedMs { get; set; }
    }

    /// <summary>
    /// 连通性探测：先按核心层同一套 DNS 解析域名，再对 443 端口建立 TCP 连接并计时。
    /// 「网络检测」页与「加速服务」运行态的项目测速共用这一份实现。
    /// </summary>
    public static class ConnectivityProbe
    {
        private const int DefaultTimeoutMs = 3000;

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
            if (target == null)
            {
                return new ProbeResult { Ok = false, StatusText = "无可用域名", Color = "#F87171" };
            }

            var watch = Stopwatch.StartNew();

            IPAddress[] addresses = null;
            try
            {
                addresses = await new DnsResolver().ResolveAsync(target);
            }
            catch
            {
                // 解析异常统一按解析失败展示
            }

            if (addresses == null || addresses.Length == 0)
            {
                return new ProbeResult { Ok = false, StatusText = "DNS 解析失败", Color = "#F87171" };
            }

            var address = addresses[0];

            try
            {
                using var client = new TcpClient();
                var connect = client.ConnectAsync(address, 443);
                var finished = await Task.WhenAny(connect, Task.Delay(timeoutMs));
                if (finished != connect)
                {
                    return new ProbeResult
                    {
                        Ok = false,
                        Address = address.ToString(),
                        StatusText = "连接超时",
                        Color = "#F87171"
                    };
                }

                await connect;
                watch.Stop();
                return new ProbeResult
                {
                    Ok = true,
                    Address = address.ToString(),
                    StatusText = $"{watch.ElapsedMilliseconds} ms",
                    Color = "#34D399",
                    ElapsedMs = watch.ElapsedMilliseconds
                };
            }
            catch
            {
                return new ProbeResult
                {
                    Ok = false,
                    Address = address.ToString(),
                    StatusText = "连接失败",
                    Color = "#F87171"
                };
            }
        }
    }
}
