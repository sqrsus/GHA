using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Linq;
using System.Threading;

namespace SteamTools.Accelerator
{
    /// <summary>
    /// 运行期流量统计。所有计数在代理工作线程上累加，界面按需读取快照。
    /// 说明：连接数来自代理服务器的 socket 级计数，隧道模式下同样有效；
    /// 请求/响应与字节数只有在解密 HTTPS 后才可见（明文 HTTP 亦可），
    /// 隧道透传的加密载荷无法拆包统计，这一点在界面文案中如实标注。
    /// </summary>
    public sealed class TrafficStatistics
    {
        private long _totalConnections;
        private long _requests;
        private long _responses;
        private long _bytesUpload;
        private long _bytesDownload;
        private long _matchedHosts;
        private int _activeConnections;

        private readonly ConcurrentDictionary<string, int> _hostCounter =
            new ConcurrentDictionary<string, int>(StringComparer.OrdinalIgnoreCase);

        /// <summary>代理侧当前活动客户端连接数。</summary>
        public int ActiveConnections => Volatile.Read(ref _activeConnections);

        public void SetActiveConnections(int count) => Volatile.Write(ref _activeConnections, count);

        /// <summary>socket 级累计连接数，含隧道连接。</summary>
        public void CountConnection() => Interlocked.Increment(ref _totalConnections);

        /// <summary>HTTP 请求（明文或解密后的 HTTPS）。</summary>
        public void CountRequest(string host)
        {
            Interlocked.Increment(ref _requests);
            CountHost(host);
        }

        public void CountResponse() => Interlocked.Increment(ref _responses);

        /// <summary>CONNECT 隧道建立，含未解密的 HTTPS。</summary>
        public void CountTunnel(string host)
        {
            Interlocked.Increment(ref _matchedHosts);
            CountHost(host);
        }

        public void CountBytes(bool upload, long length)
        {
            if (length <= 0) return;
            if (upload) Interlocked.Add(ref _bytesUpload, length);
            else Interlocked.Add(ref _bytesDownload, length);
        }

        public void Reset()
        {
            Interlocked.Exchange(ref _totalConnections, 0);
            Interlocked.Exchange(ref _requests, 0);
            Interlocked.Exchange(ref _responses, 0);
            Interlocked.Exchange(ref _bytesUpload, 0);
            Interlocked.Exchange(ref _bytesDownload, 0);
            Interlocked.Exchange(ref _matchedHosts, 0);
            Volatile.Write(ref _activeConnections, 0);
            _hostCounter.Clear();
        }

        public TrafficSnapshot Snapshot()
        {
            var hosts = _hostCounter
                .OrderByDescending(x => x.Value)
                .ThenBy(x => x.Key, StringComparer.OrdinalIgnoreCase)
                .Take(10)
                .Select(x => new TrafficHostItem(x.Key, x.Value))
                .ToArray();

            return new TrafficSnapshot(
                Volatile.Read(ref _activeConnections),
                Interlocked.Read(ref _totalConnections),
                Interlocked.Read(ref _matchedHosts),
                Interlocked.Read(ref _requests),
                Interlocked.Read(ref _responses),
                Interlocked.Read(ref _bytesUpload),
                Interlocked.Read(ref _bytesDownload),
                hosts);
        }

        private void CountHost(string host)
        {
            var name = NormalizeHost(host);
            if (name.Length == 0) return;
            _hostCounter.AddOrUpdate(name, 1, (_, old) => old + 1);
        }

        /// <summary>去掉默认端口，避免 github.com 与 github.com:443 被统计成两个条目。</summary>
        private static string NormalizeHost(string host)
        {
            if (string.IsNullOrWhiteSpace(host)) return string.Empty;

            var value = host.Trim();
            var index = value.LastIndexOf(':');
            if (index <= 0 || index == value.Length - 1) return value;

            var port = value.Substring(index + 1);
            return port == "80" || port == "443" ? value.Substring(0, index) : value;
        }
    }

    /// <summary>单次读取的流量快照。</summary>
    public readonly struct TrafficSnapshot
    {
        public TrafficSnapshot(int activeConnections, long totalConnections, long tunnelConnections,
            long requests, long responses, long bytesUpload, long bytesDownload,
            IReadOnlyList<TrafficHostItem> topHosts)
        {
            ActiveConnections = activeConnections;
            TotalConnections = totalConnections;
            TunnelConnections = tunnelConnections;
            Requests = requests;
            Responses = responses;
            BytesUpload = bytesUpload;
            BytesDownload = bytesDownload;
            TopHosts = topHosts;
        }

        public int ActiveConnections { get; }

        public long TotalConnections { get; }

        /// <summary>代理接管的 CONNECT 隧道数（含未解密的 HTTPS）。</summary>
        public long TunnelConnections { get; }

        public long Requests { get; }

        public long Responses { get; }

        public long BytesUpload { get; }

        public long BytesDownload { get; }

        public IReadOnlyList<TrafficHostItem> TopHosts { get; }
    }

    /// <summary>按域名聚合的命中次数，用于流量页的排行榜。</summary>
    public sealed class TrafficHostItem
    {
        public TrafficHostItem(string host, int count)
        {
            Host = host;
            Count = count;
        }

        public string Host { get; }

        public int Count { get; }
    }
}
