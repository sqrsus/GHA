using System;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows.Input;
using SteamTools.Accelerator.Gui;
using SteamTools.Accelerator.Gui.Models;
using System.Application.Services;
using System.Application.Settings;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 「网络加速」页面视图模型：承载运行状态、概览统计与快捷操作。
    /// 数据与「加速 → 加速服务」共用同一个 ProxyService，页面只做概览粒度呈现。
    /// </summary>
    public class CommunityProxyPageViewModel : INotifyPropertyChanged
    {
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

        /// <summary>分组列表，供概览页的分组快捷开关使用。</summary>
        public ObservableCollection<ProxyGroup> Groups => ProxyService.Current.ProxyDomainsList;

        public int GroupCount => ProxyService.Current.GroupCount;

        public int RuleCount => ProxyService.Current.RuleCount;

        public int EnabledCount => ProxyService.Current.EnabledCount;

        public string EnabledSummary => $"已启用 {EnabledCount} / {RuleCount} 条规则，共 {GroupCount} 个分组";

        public bool IsEmpty => GroupCount == 0;

        /// <summary>当前代理模式文案。</summary>
        public string ModeText => ProxySettings.EnableWindowsProxy.Value ? "系统代理" : "本地加速(Hosts)";

        /// <summary>原版为 macOS 专用按钮，此版本恒不可见，保留控件以维持布局一致。</summary>
        public bool IsMacOS => false;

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
                case nameof(ProxyService.EnabledCount):
                    OnPropertyChanged(nameof(EnabledCount));
                    OnPropertyChanged(nameof(EnabledSummary));
                    break;
                case nameof(ProxyService.GroupCount):
                    OnPropertyChanged(nameof(GroupCount));
                    OnPropertyChanged(nameof(RuleCount));
                    OnPropertyChanged(nameof(EnabledSummary));
                    OnPropertyChanged(nameof(IsEmpty));
                    break;
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
