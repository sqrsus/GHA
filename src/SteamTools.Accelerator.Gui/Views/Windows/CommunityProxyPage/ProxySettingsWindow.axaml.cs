using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using SteamTools.Accelerator.Gui;
using System.Application.Services;
using System.Application.UI.ViewModels;

namespace System.Application.UI.Views.Windows
{
    /// <summary>
    /// 网络加速设置窗口，移植自原版 ProxySettingsWindow。
    /// 关闭时把界面设置回写到 appsettings.json；若代理正在运行，需重启后生效。
    /// </summary>
    public class ProxySettingsWindow : Window
    {
        public ProxySettingsWindow()
        {
            InitializeComponent();
            DataContext = new ProxySettingsWindowViewModel();
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }

        protected override void OnClosed(System.EventArgs e)
        {
            base.OnClosed(e);
            AcceleratorHost.ApplyUiToOptions(ProxyService.Current.IsEnableScript);
            AcceleratorHost.SaveSettings();
        }
    }
}
