using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using System.Application.UI.ViewModels;

namespace System.Application.UI.Views.Pages
{
    /// <summary>
    /// 网络加速页面：展示加速分组与规则的启用概览，并可直接切换分组开关。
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
