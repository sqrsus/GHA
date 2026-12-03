using SteamTools.Accelerator.Gui;

namespace System.Application.UI.ViewModels
{
    /// <summary>网络加速设置窗口视图模型，仅提供窗口标题与代理类型选项。</summary>
    public class ProxySettingsWindowViewModel
    {
        public string Title => Resx.R.Current.Res.Title;

        public string[] ProxyTypes => AcceleratorHost.UpstreamTypes;

        public string[] SystemProxyIps { get; } = { "127.0.0.1", "0.0.0.0" };

        public string[] ProxyDNSs { get; } = { "", "223.5.5.5", "119.29.29.29", "1.1.1.1" };
    }
}
