using System;
using System.Collections.Generic;
using System.Text.Json.Serialization;

namespace GHA
{
    /// <summary>网络加速器的运行配置，替代原项目中分散的 ProxySettings / DI 配置。</summary>
    public sealed class AcceleratorOptions
    {
        /// <summary>system：显式代理 + 系统代理；hosts：透明代理 + hosts 劫持。</summary>
        public string Mode { get; set; } = "system";

        public string ProxyIp { get; set; } = "0.0.0.0";

        public int ProxyPort { get; set; } = 26501;

        public int HostProxyPort { get; set; } = 443;

        public int HostHttpPort { get; set; } = 80;

        public bool EnableSocks5 { get; set; }

        public int Socks5Port { get; set; } = 1080;

        public bool EnableUpstream { get; set; }

        public string UpstreamType { get; set; } = "Socks5";

        public string UpstreamHost { get; set; } = "127.0.0.1";

        public int UpstreamPort { get; set; } = 1080;

        public string UpstreamUser { get; set; } = "";

        public string UpstreamPassword { get; set; } = "";

        /// <summary>自定义 DNS 服务器 IP；为空时使用公共 DNS（见 <see cref="PreferPublicDns"/>）。</summary>
        public string? DnsServer { get; set; }

        /// <summary>
        /// 是否优先使用公共 DNS（阿里 223.5.5.5 → 腾讯 119.29.29.29）。
        /// 仅「网络检测」页面使用：加速主链路已按原版改为「自定义 DNS → 系统 DNS」的
        /// 三级选择并直接取第一个地址，不再参与此开关。
        /// </summary>
        public bool PreferPublicDns { get; set; } = true;

        /// <summary>
        /// 历史字段：hosts 模式下使用阿里 DNS。已由 <see cref="PreferPublicDns"/> 统一接管
        /// （hosts 模式强制走公共 DNS），保留以便反序列化旧配置文件时不出错。
        /// </summary>
        public bool UseAliDnsInHostsMode { get; set; } = true;

        public bool Ipv6 { get; set; }

        public string CertificateName { get; set; } = "Accelerator";

        public int CertificateValidDays { get; set; } = 300;

        public bool TrustCertificate { get; set; } = true;

        /// <summary>
        /// 是否启用原版的 HTTPS 解密链路（TLS 中间人）。默认 true。
        ///
        /// 原版做法必须解密才能改上游端点与 SNI：未命中规则的连接纯隧道透传，
        /// 命中后由 <c>BeforeTunnelConnectRequest</c> 置 <c>DecryptSsl = true</c>，
        /// 再由 <c>OnRequest</c> 改写 UpStreamEndPoint 与 server_name 扩展。
        /// 因此启用解密是原版行为一致性的硬前置：启动前必须已信任根证书。
        ///
        /// 置为 false 则退回「免证书 + 隧道透传」的兼容模式：镜像与重定向规则不生效，
        /// 仅在需要避免安装根证书时使用。
        /// </summary>
        public bool DecryptHttps { get; set; } = true;

        /// <summary>
        /// 解密后的连接是否与浏览器协商 HTTP/2（ALPN h2）。默认 false。
        ///
        /// Titanium 的 HTTP/2 支持只是一层有状态的最小实现：它能转帧、能改写请求头，
        /// 但 HPACK 动态表要求解码器与客户端编码器**逐块对齐**，任何一处漏解或重建
        /// 都会让后续每个头块都解不出来（日志里的 illegal index value）。
        /// 实测浏览器在 GitHub 这类 Cookie 较多的站点必然触发，代价是整条连接的请求全失败。
        ///
        /// 而本程序的功能并不依赖 h2：上游端点替换与 SNI 改写都发生在 CONNECT 层，
        /// 与 HTTP 版本无关。关闭后浏览器降级到 HTTP/1.1，仍走同一条解密链路。
        /// 隧道（未命中规则、不解密）是端到端透传，无论此开关如何都保持对端的 h2。
        ///
        /// 只有在需要观察 h2 流量的调试场景才建议打开；打开前请确认 Http2Helper 的
        /// CONTINUATION 与动态表容量处理未被改坏。
        /// </summary>
        public bool EnableHttp2 { get; set; }

        public string RulesFile { get; set; } = "rules.json";

        /// <summary>
        /// 隧道内 ClientHello 分片的两段间隔（毫秒）。0 表示关闭分片。
        /// 只重排 TCP 分段、不改字节，因此免解密模式下同样可用，也不需要根证书。
        /// </summary>
        public int FragmentClientHelloDelayMs { get; set; } = 20;

        /// <summary>hosts 模式下是否自动写入带标记的 hosts 条目，退出时恢复。</summary>
        public bool ManageHosts { get; set; } = true;

        public string HostsFile { get; set; } = "";

        [JsonIgnore]
        public bool IsHostsMode => string.Equals(Mode, "hosts", StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>域名加速规则，对应原项目的 AccelerateProjectDTO 精简模型。</summary>
    public sealed class AccelerationRule
    {
        public string Name { get; set; } = "";

        /// <summary>界面分组名称；为空时以 Name 作为分组。</summary>
        public string Group { get; set; } = "";

        public bool Enable { get; set; } = true;

        public string ProxyType { get; set; } = "Local";

        /// <summary>命中域名，支持通配符 * 与 ?（按完整 URL 匹配）。</summary>
        public List<string> DomainNames { get; set; } = new List<string>();

        public bool Redirect { get; set; }

        /// <summary>重定向目标，支持 {path} 与 {args} 占位符。</summary>
        public string ForwardDomainName { get; set; } = "";

        /// <summary>反向代理目标 IP；为空时按 ForwardDomainName 解析。</summary>
        public string ForwardDomainIP { get; set; } = "";

        public bool ForwardDomainIsNameOrIP { get; set; } = true;

        public int Port { get; set; } = 443;

        /// <summary>伪装或覆盖的 SNI；为空时移除 server_name 扩展。</summary>
        public string ServerName { get; set; } = "";

        /// <summary>
        /// 是否把该规则的 TLS ClientHello 按 SNI 边界拆成两个 TCP 段后透传。
        /// 仅作用于 CONNECT 隧道（免解密）：用于对抗「只看首包/不做 TCP 重组」的 SNI 阻断，
        /// 对 IP 级封锁与 DNS 投毒无效。分片间隔由 FragmentClientHelloDelayMs 控制。
        /// </summary>
        public bool FragmentClientHello { get; set; }

        /// <summary>hosts 模式下写入的域名（可写 "ip host" 形式）。</summary>
        public List<string> Hosts { get; set; } = new List<string>();
    }

    /// <summary>
    /// 加速项目组元数据（对应原项目云端下发的 AccelerateProjectGroupDTO）。
    /// 原版由服务端返回名称、图标与排序，离线版改为本地 groups.json 维护。
    /// </summary>
    public sealed class AcceleratorGroup
    {
        public string Name { get; set; } = "";

        /// <summary>徽标字符，界面以圆角色块渲染，替代原云端图标。</summary>
        public string Icon { get; set; } = "";

        /// <summary>徽标底色（#RRGGBB）。</summary>
        public string Color { get; set; } = "#3B82F6";

        /// <summary>排序权重，升序排列。</summary>
        public int Order { get; set; }

        /// <summary>分组类别，当前仅保留 platform（平台加速）。</summary>
        public string Category { get; set; } = "platform";
    }

    public sealed class HostsEntry
    {
        public HostsEntry(string ip, string host)
        {
            Ip = ip;
            Host = host;
        }

        public string Ip { get; }

        public string Host { get; }
    }
}
