using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using System.Application.UI.ViewModels;

namespace System.Application.UI.Views.Pages
{
    /// <summary>
    /// 原版网络加速页面（SteamTools CommunityProxyPage）的移植版本。
    /// 布局、控件与样式类保持原样，仅将数据源替换为本项目的 ProxyService 兼容层。
    /// </summary>
    public class CommunityProxyPage : UserControl
    {
        public CommunityProxyPage()
        {
            InitializeComponent();
            DataContext = CommunityProxyPageViewModel.Instance;
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
