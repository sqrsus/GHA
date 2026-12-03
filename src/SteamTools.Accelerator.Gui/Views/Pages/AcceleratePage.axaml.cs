using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using System.Application.UI.ViewModels;

namespace System.Application.UI.Views.Pages
{
    /// <summary>
    /// 「加速」页面：加速日志 / 流量统计 / 网络检测 / 加速服务 四个标签页。
    /// 数据源与「网络加速」页共用同一份 ProxyService，仅呈现粒度不同。
    /// </summary>
    public class AcceleratePage : UserControl
    {
        public AcceleratePage()
        {
            InitializeComponent();
            DataContext = AcceleratePageViewModel.Instance;
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
