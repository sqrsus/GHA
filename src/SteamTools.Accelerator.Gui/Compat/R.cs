namespace System.Application.UI.Resx
{
    /// <summary>
    /// 原项目本地化资源访问入口的兼容实现。
    /// 原版界面统一通过 {x:Static resx:R.Current} + Path=Res.xxx 取文案，
    /// 此处在不引入整套多语言框架的前提下提供同名成员，使原 XAML 可原样使用。
    /// </summary>
    public sealed class R
    {
        public static R Current { get; } = new R();

        public Res Res { get; } = new Res();
    }

    public sealed class Res
    {
        public string CommunityFix_ProxySettings => "网络加速设置";

        public string CommunityFix_StartProxy => "启动加速";

        public string CommunityFix_StopProxy => "停止加速";

        public string CommunityFix_EnableScriptService => "启用脚本";

        public string CommunityFix_ProxyMode_Hosts => "本地加速(Hosts)";

        public string CommunityFix_ProxyMode_HostsTip => "通过 hosts 将加速域名指向本地，适合无法修改系统代理的场景";

        public string CommunityFix_ProxyMode_WinSystem => "系统代理";

        public string CommunityFix_ProxyMode_WinSystemTip => "设置系统 HTTP/HTTPS 代理，兼容性更好";

        public string CommunityFix_AutoRunProxy => "开机自动启动加速";

        public string CommunityFix_ProxyOnlyOnScript => "仅启用脚本时启动代理";

        public string CommunityFix_DecryptHttps => "解密 HTTPS（需安装根证书）";

        public string CommunityFix_DecryptHttpsTip => "关闭时仅做隧道转发与域名/端点替换，不安装证书；脚本注入与路径重定向不再生效";

        public string CommunityFix_SetupCertificate => "安装证书";

        public string CommunityFix_CertificateTrust => "信任证书";

        public string CommunityFix_DeleteCertificate => "删除证书";

        public string CommunityFix_OpenCertificateDir => "打开证书目录";

        public string CommunityFix_EditHostsFile => "编辑 hosts";

        public string CommunityFix_OpenHostsDir => "打开 hosts 目录";

        public string CommunityFix_ResetHostsFile => "重置 hosts";

        public string CommunityFix_AllCheck => "全选";

        public string CommunityFix_AlreadyProxy => "已加速";

        public string CommunityFix_ProxyModeTip => "当前加速模式：";

        public string CommunityFix_AccelerationsEnable => "已启用的加速项目";

        public string CommunityFix_ScriptsEnable => "已启用的脚本";

        public string Refresh => "刷新";

        public string Title => "网络加速设置";

        public string Settings_Proxy_SystemProxyIp => "系统代理地址";

        public string Settings_Proxy_CustomDNS => "自定义 DNS";

        public string Settings_Proxy_Socks5Proxy => "启用 Socks5 代理";

        public string Settings_Proxy_ProxyPort => "代理端口";

        public string Settings_Proxy_TwoLevelAgent => "启用二级代理";

        public string Settings_Proxy_ProxyType => "代理类型";

        public string Settings_Proxy_IPAddress => "IP 地址";

        public string Settings_Proxy_Port => "端口";

        public string Settings_Proxy_UserName => "用户名";

        public string Settings_Proxy_Password => "密码";
    }
}
