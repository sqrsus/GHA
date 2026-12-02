using DnsClient;
using DnsClient.Protocol;
using System;
using System.Collections.Generic;
using System.Linq;
using System.Net;
using System.Threading.Tasks;

namespace SteamTools.Accelerator
{
    /// <summary>DNS 解析服务，保留原项目“自定义 DNS / 阿里 DNS / 系统 DNS”三级选择逻辑。</summary>
    public sealed class DnsResolver
    {
        public static readonly IPAddress[] AliDns =
        {
            IPAddress.Parse("223.5.5.5"),
            IPAddress.Parse("223.6.6.6")
        };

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
                Logger.Debug($"DNS resolve failed for {host}: {ex.Message}");
                return null;
            }
        }

        private async Task<IPAddress[]?> QueryAsync(string host, QueryType type, IPAddress[]? servers,
            Func<IDnsQueryResponse, IEnumerable<IPAddress>> selector)
        {
            var question = new DnsQuestion(host, type);
            IDnsQueryResponse response;
            if (servers != null && servers.Length > 0)
            {
                response = await _client.QueryAsync(question, new DnsQueryAndServerOptions(servers));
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
