using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace System.Application.UI.Views.Pages.Accelerate
{
    /// <summary>「加速服务」子页面：完整的加速服务项目列表（分组 → 条目的勾选与折叠）。</summary>
    public class Accelerate_ServicePage : UserControl
    {
        public Accelerate_ServicePage()
        {
            InitializeComponent();
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
