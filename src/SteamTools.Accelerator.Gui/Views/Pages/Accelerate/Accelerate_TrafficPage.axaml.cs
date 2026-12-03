using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace System.Application.UI.Views.Pages.Accelerate
{
    /// <summary>「流量统计」子页面，数据由视图模型每秒刷新。</summary>
    public class Accelerate_TrafficPage : UserControl
    {
        public Accelerate_TrafficPage()
        {
            InitializeComponent();
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
