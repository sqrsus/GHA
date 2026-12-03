using DnsClient;
using DnsClient.Protocol;
using System;
using System.Collections.Generic;
using System.Linq;
using System.Net;
using System.Threading.Tasks;

namespace GHA
{
    /// <summary>DNS 解析服务，保留原项目“自定义 DNS / 阿里 DNS / 系统 DNS”三级选择逻辑。</summary>
    public sealed class DnsResolver
    {
        public static readonly IPAddress[] AliDns =
        {
            IPAddress.Parse("223.5.5.5"),
            IPAddress.Parse("223.6.6.6")
        };

        public static readonly IPAddress[] TencentDns =
        {
            IPAddress.Parse("119.29.29.29"),
            IPAddress.Parse("119.28.28.28")
        };

        /// <summary>
        /// 默认公共 DNS 分组，按顺序逐组尝试。系统 DNS 在部分网络下会返回
        /// 不可用的应答（域名能连上但应用层无响应），因此默认不走系统解析。
        /// </summary>
        public static readonly IPAddress[][] PublicDnsGroups = { AliDns, TencentDns };

        private readonly LookupClient _client = new LookupClient();

        public async Task<IPAddress[]?> ResolveAsync(string host, IPAddress[]? servers = null, bool ipv6 = false)
        {
            if (string.IsNullOrWhiteSpace(host)) return null;

            try
            {
                if (ipv6)
                {
                    var aaaa = await QueryAsync(host, QueryType.AAAA, servers, r => r.Answers.AaaaRecords().Select(x => x.Address));
                    if (aaaa != null && aaaa.Length > 0) return aaaa;
                }

                return await QueryAsync(host, QueryType.A, servers, r => r.Answers.ARecords().Select(x => x.Address));
            }
            catch (Exception ex)
            {
                // 解析失败必须可见：此前用 Debug 输出，Release 构建下完全静默，
                // 结果是「公共 DNS 查询失败 → 静默回落到系统 DNS → 拿到被污染的地址」，
                // 排查时只能看到上游连不上，看不到真正的原因。
                WarnOnce(host, servers, ex.Message);
                return null;
            }
        }

        private static readonly HashSet<string> Warned = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        private static void WarnOnce(string host, IPAddress[]? servers, string message)
        {
            var key = host + "|" + (servers == null ? "system" : string.Join(",", servers.Select(s => s.ToString())));
            lock (Warned)
            {
                if (!Warned.Add(key)) return;
            }

            var target = servers == null ? "系统 DNS" : string.Join(",", servers.Select(s => s.ToString()));
            Logger.Warn($"DNS 解析失败（{host} @ {target}）：{message}");
        }

        /// <summary>
        /// 收集所有来源的候选地址（去重）：显式配置的 DNS → 公共 DNS 分组 → 系统 DNS。
        ///
        /// 不做"第一个来源成功就返回"的短路：不同解析来源对同一域名可能给出不同的 A 记录，
        /// 而这些地址的可用性会随时间变化——实测 github.com 会出现在公共 DNS 的地址不可达、
        /// 系统 DNS 的地址反而可用的情形。因此把候选全部交给调用方探活选优。
        /// </summary>
        public static async Task<IPAddress[]> CollectCandidatesAsync(
            string host, IPAddress[]? configured, bool preferPublicDns, bool ipv6,
            DnsResolver? resolver = null)
        {
            if (string.IsNullOrWhiteSpace(host)) return Array.Empty<IPAddress>();

            // 复用调用方的实例，才能命中 LookupClient 内部的应答缓存；不传则临时新建。
            var lookup = resolver ?? new DnsResolver();
            var result = new List<IPAddress>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void Merge(IPAddress[]? list)
            {
                if (list == null) return;
                foreach (var ip in list)
                {
                    if (ip == null) continue;
                    if (!seen.Add(ip.ToString())) continue;
                    result.Add(ip);
                }
            }

            if (configured != null && configured.Length > 0)
            {
                Merge(await lookup.ResolveAsync(host, configured, ipv6));
            }

            if (preferPublicDns)
            {
                foreach (var group in PublicDnsGroups)
                {
                    Merge(await lookup.ResolveAsync(host, group, ipv6));
                }
            }

            // 系统 DNS 也并入候选：即使它曾返回不可用地址，也可能给出公共 DNS 没有的可用地址。
            Merge(await lookup.ResolveAsync(host, null, ipv6));

            return result.ToArray();
        }

        private async Task<IPAddress[]?> QueryAsync(string host, QueryType type, IPAddress[]? servers,
            Func<IDnsQueryResponse, IEnumerable<IPAddress>> selector)
        {
            var question = new DnsQuestion(host, type);
            IDnsQueryResponse response;
            if (servers != null && servers.Length > 0)
            {
                // 公共 DNS 必须限制等待时间：部分网络会丢弃发往 223.5.5.5 / 119.29.29.29 的 UDP 53，
                // 用默认的「5 秒 × 2 次重试 × 2 台服务器」会把每个新域名的首次解析拖到 20 秒。
                var options = new DnsQueryAndServerOptions(servers)
                {
                    Timeout = TimeSpan.FromMilliseconds(2500),
                    Retries = 1
                };
                response = await _client.QueryAsync(question, options);
            }
            else
            {
                response = await _client.QueryAsync(question);
            }

            if (response.HasError) return null;
            var result = selector(response).ToArray();
            return result.Length > 0 ? result : null;
        }
    }
}
