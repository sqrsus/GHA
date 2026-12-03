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
        /// 是否优先使用公共 DNS（阿里 223.5.5.5 → 腾讯 119.29.29.29），仅在全部失败时回退系统 DNS。
        /// 默认开启：系统 DNS 在部分网络下会返回"能建立连接但应用层无响应"的地址，
        /// 直接采用会让加速把浏览器导向不可用 IP，表现为检测正常但页面打不开。
        /// hosts 模式下无论此值如何都会启用，否则解析会指向本机形成环路。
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
        /// 是否解密 HTTPS（TLS 中间人）。默认 false：仅做 CONNECT 隧道转发与上游端点替换，
        /// 不生成/安装根证书，TLS 由浏览器与源站端到端完成。
        /// 代价：路径重定向（reCAPTCHA）与 SNI 改写在该模式下不生效。
        /// </summary>
        public bool DecryptHttps { get; set; }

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
