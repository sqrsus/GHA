using System;
using System.ComponentModel;
using System.Windows.Input;
using Avalonia.Media;
using SteamTools.Accelerator.Gui;
using System.Application.Services;
using System.Application.Settings;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 网络加速页面视图模型（单页形态）：承载标题区操作与「加速服务 / 网络检测」两个标签页。
    /// 加速服务由 <see cref="AccelerateServiceViewModel"/> 负责，未启动时为分组主从列表，
    /// 启动后切换为运行态面板；网络检测由 <see cref="AccelerateNetworkTestViewModel"/> 负责。
    /// </summary>
    public class CommunityProxyPageViewModel : INotifyPropertyChanged
    {
        private int _activeTab;

        public static CommunityProxyPageViewModel Instance { get; } = new CommunityProxyPageViewModel();

        public CommunityProxyPageViewModel()
        {
            Service = new AccelerateServiceViewModel();
            NetworkTest = new AccelerateNetworkTestViewModel();

            SelectTabCommand = new DelegatingCommand(param =>
            {
                if (param == null || !int.TryParse(param.ToString(), out var index)) return;
                ActiveTab = index;
            });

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

            // 一键加速：勾选全部规则后直接启动，对应标题区主按钮。
            OneKeyAccelerateCommand = new DelegatingCommand(async () =>
            {
                ProxyService.Current.EnableAll();
                var ok = await ProxyService.Current.StartAsync();
                if (!ok)
                    await MessageWindow.ShowAsync("启动加速失败",
                        "代理未能启动，常见原因：端口被占用、证书创建失败或 hosts 无写入权限。");
            });

            RefreshCommand = new DelegatingCommand(() => ProxyService.Current.Reload());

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

            ProxyService.Current.PropertyChanged += OnProxyServiceChanged;
        }

        /// <summary>当前标签页：0 加速服务、1 网络检测。</summary>
        public int ActiveTab
        {
            get => _activeTab;
            set
            {
                if (_activeTab == value) return;
                _activeTab = value;
                OnPropertyChanged(nameof(IsServiceTab));
                OnPropertyChanged(nameof(IsNetworkTab));
            }
        }

        public bool IsServiceTab => _activeTab == 0;

        public bool IsNetworkTab => _activeTab == 1;

        public AccelerateServiceViewModel Service { get; }

        public AccelerateNetworkTestViewModel NetworkTest { get; }

        public bool IsRunning => ProxyService.Current.ProxyStatus;

        public bool IsStopped => !IsRunning;

        public string StatusText => IsRunning ? "加速运行中" : "未启动";

        public IBrush StatusBrush => new SolidColorBrush(Color.Parse(IsRunning ? "#22C55E" : "#6B7280"));

        public bool IsEnableScript => ProxyService.Current.IsEnableScript;

        public string ModeText => ProxySettings.EnableWindowsProxy.Value ? "系统代理" : "本地加速(Hosts)";

        public string EnabledSummary => $"已启用 {ProxyService.Current.EnabledCount} / {ProxyService.Current.RuleCount} 条规则";

        public ICommand SelectTabCommand { get; }

        public ICommand StartProxyButton_Click { get; }

        public ICommand OneKeyAccelerateCommand { get; }

        public ICommand RefreshCommand { get; }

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

        private void OnProxyServiceChanged(object sender, PropertyChangedEventArgs e)
        {
            switch (e.PropertyName)
            {
                case nameof(ProxyService.ProxyStatus):
                    OnPropertyChanged(nameof(IsRunning));
                    OnPropertyChanged(nameof(IsStopped));
                    OnPropertyChanged(nameof(StatusText));
                    OnPropertyChanged(nameof(StatusBrush));
                    break;
                case nameof(ProxyService.EnabledCount):
                    OnPropertyChanged(nameof(EnabledSummary));
                    break;
                case nameof(ProxyService.IsEnableScript):
                    OnPropertyChanged(nameof(IsEnableScript));
                    break;
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
