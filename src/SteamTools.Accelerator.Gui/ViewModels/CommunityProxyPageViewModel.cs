using System;
using System.ComponentModel;
using System.Windows.Input;
using SteamTools.Accelerator.Gui;
using System.Application.Services;
using System.Application.Settings;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 网络加速页面视图模型。命令与界面控件一一对应，
    /// 具体动作全部转调 ProxyService（运行状态/分组）与 AcceleratorHost（配置、证书、hosts）。
    /// </summary>
    public class CommunityProxyPageViewModel : INotifyPropertyChanged
    {
        private int _activeTab;

        public static CommunityProxyPageViewModel Instance { get; } = new CommunityProxyPageViewModel();

        public CommunityProxyPageViewModel()
        {
            StartProxyButton_Click = new DelegatingCommand(async param =>
            {
                var start = param == null || !string.Equals(param.ToString(), "False", StringComparison.OrdinalIgnoreCase);
                if (start)
                {
                    var ok = await ProxyService.Current.StartAsync();
                    if (!ok)
                        await MessageWindow.ShowAsync("启动加速失败",
                            "代理未能启动，常见原因：端口被占用、证书创建失败或 hosts 无写入权限。");
                }
                else
                {
                    ProxyService.Current.Stop();
                }
            });

            // 一键加速：勾选全部规则后直接启动，对应工具栏主按钮。
            OneKeyAccelerateCommand = new DelegatingCommand(async () =>
            {
                ProxyService.Current.EnableAll();
                var ok = await ProxyService.Current.StartAsync();
                if (!ok)
                    await MessageWindow.ShowAsync("启动加速失败",
                        "代理未能启动，常见原因：端口被占用、证书创建失败或 hosts 无写入权限。");
            });

            RefreshCommand = new DelegatingCommand(() => ProxyService.Current.Reload());

            SelectTabCommand = new DelegatingCommand(param =>
            {
                if (param == null || !int.TryParse(param.ToString(), out var index)) return;
                ActiveTab = index;
            });

            ToggleScriptCommand = new DelegatingCommand(() =>
                ProxyService.Current.IsEnableScript = !ProxyService.Current.IsEnableScript);

            UseSystemProxyCommand = new DelegatingCommand(() => ProxySettings.EnableWindowsProxy.Value = true);

            UseHostsModeCommand = new DelegatingCommand(() => ProxySettings.EnableWindowsProxy.Value = false);

            ProxySettingsCommand = new DelegatingCommand(() =>
            {
                var window = new Views.Windows.ProxySettingsWindow();
                window.Show();
                window.Activate();
            });

            SetupCertificateCommand = new DelegatingCommand(async () =>
            {
                var ok = AcceleratorHost.EnsureCertificate();
                if (!ok)
                    await MessageWindow.ShowAsync("安装证书失败", "根证书创建失败，请查看运行日志。");
            });

            TrustCerCommand = SetupCertificateCommand;

            DeleteCertificateCommand = new DelegatingCommand(async () =>
            {
                var ok = AcceleratorHost.DeleteCertificate();
                if (!ok)
                    await MessageWindow.ShowAsync("删除证书失败", "证书可能正被其他程序占用。");
            });

            OpenCertificateDirCommand = new DelegatingCommand(() =>
                AcceleratorHost.OpenPath(AcceleratorHost.EnsureDirectory(AcceleratorHost.CertificateDirectory)));

            EditHostsFileCommand = new DelegatingCommand(() =>
                AcceleratorHost.OpenFile(AcceleratorHost.HostsFilePath));

            OpenHostsDirCommand = new DelegatingCommand(() =>
            {
                var path = AcceleratorHost.HostsFilePath;
                var dir = System.IO.Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir)) AcceleratorHost.OpenPath(dir);
            });

            ResetHostsFileCommand = new DelegatingCommand(() => AcceleratorHost.ResetHosts());
        }

        /// <summary>当前标签页：0 平台加速、1 游戏加速、2 网络检测。</summary>
        public int ActiveTab
        {
            get => _activeTab;
            set
            {
                if (_activeTab == value) return;
                _activeTab = value;
                OnPropertyChanged(nameof(IsPlatformTab));
                OnPropertyChanged(nameof(IsGameTab));
                OnPropertyChanged(nameof(IsNetworkTab));
                OnPropertyChanged(nameof(IsEmptyTab));
                OnPropertyChanged(nameof(EmptyHint));
            }
        }

        public bool IsPlatformTab => _activeTab == 0;

        public bool IsGameTab => _activeTab == 1;

        public bool IsNetworkTab => _activeTab == 2;

        public bool IsEmptyTab => _activeTab != 0;

        public string EmptyHint => IsGameTab
            ? "当前规则集未包含游戏加速条目。如需启用，可在 groups.json 中为分组补充 category = game，并在 rules.json 中添加对应规则。"
            : "网络检测功能未包含在本次裁剪范围内，此版本仅保留网络加速核心能力。";

        /// <summary>原版为 macOS 专用按钮，此版本恒不可见，保留控件以维持布局一致。</summary>
        public bool IsMacOS => false;

        public ICommand StartProxyButton_Click { get; }

        public ICommand OneKeyAccelerateCommand { get; }

        public ICommand RefreshCommand { get; }

        public ICommand SelectTabCommand { get; }

        public ICommand ToggleScriptCommand { get; }

        public ICommand UseSystemProxyCommand { get; }

        public ICommand UseHostsModeCommand { get; }

        public ICommand ProxySettingsCommand { get; }

        public ICommand SetupCertificateCommand { get; }

        public ICommand TrustCerCommand { get; }

        public ICommand DeleteCertificateCommand { get; }

        public ICommand OpenCertificateDirCommand { get; }

        public ICommand EditHostsFileCommand { get; }

        public ICommand OpenHostsDirCommand { get; }

        public ICommand ResetHostsFileCommand { get; }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }

    /// <summary>网络加速设置窗口视图模型，仅提供窗口标题与代理类型选项。</summary>
    public class ProxySettingsWindowViewModel
    {
        public string Title => Resx.R.Current.Res.Title;

        public string[] ProxyTypes => AcceleratorHost.UpstreamTypes;

        public string[] SystemProxyIps { get; } = { "127.0.0.1", "0.0.0.0" };

        public string[] ProxyDNSs { get; } = { "", "223.5.5.5", "119.29.29.29", "1.1.1.1" };
    }
}
