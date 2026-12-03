using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace System.Application.UI.Views.Pages.Accelerate
{
    /// <summary>「网络检测」子页面，点击开始检测后逐项刷新状态与耗时。</summary>
    public class Accelerate_NetworkTestPage : UserControl
    {
        public Accelerate_NetworkTestPage()
        {
            InitializeComponent();
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
