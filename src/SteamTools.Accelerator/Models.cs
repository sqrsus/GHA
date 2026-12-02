using System;
using System.Collections.Generic;
using System.Text.Json.Serialization;

namespace SteamTools.Accelerator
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

        /// <summary>自定义 DNS 服务器 IP；为空时使用系统 DNS。</summary>
        public string? DnsServer { get; set; }

        /// <summary>hosts 模式下非 Windows 平台使用阿里 DNS，避免解析回本地形成环路。</summary>
        public bool UseAliDnsInHostsMode { get; set; } = true;

        public bool Ipv6 { get; set; }

        public string CertificateName { get; set; } = "SteamTools";

        public int CertificateValidDays { get; set; } = 300;

        public bool TrustCertificate { get; set; } = true;

        /// <summary>
        /// 是否解密 HTTPS（TLS 中间人）。默认 false：仅做 CONNECT 隧道转发与上游端点替换，
        /// 不生成/安装根证书，TLS 由浏览器与源站端到端完成。
        /// 代价：脚本注入、路径重定向（reCAPTCHA）、SNI 改写在该模式下不生效。
        /// </summary>
        public bool DecryptHttps { get; set; }

        public bool EnableScript { get; set; } = true;

        public bool OnlySteamBrowser { get; set; }

        public string RulesFile { get; set; } = "rules.json";

        public string ScriptsDirectory { get; set; } = "scripts";

        public string LocalDomain { get; set; } = "local.steampp.net";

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

        /// <summary>platform：平台加速；game：游戏加速。</summary>
        public string Category { get; set; } = "platform";
    }

    /// <summary>响应注入脚本，对应原项目的 ScriptDTO 精简模型。</summary>
    public sealed class ScriptRule
    {
        public string Name { get; set; } = "";

        public string Version { get; set; } = "";

        public string Description { get; set; } = "";

        public List<string> MatchDomainNames { get; set; } = new List<string>();

        public List<string> ExcludeDomainNames { get; set; } = new List<string>();

        public List<string> Require { get; set; } = new List<string>();

        public string JsPathUrl { get; set; } = "";

        public string Content { get; set; } = "";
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
