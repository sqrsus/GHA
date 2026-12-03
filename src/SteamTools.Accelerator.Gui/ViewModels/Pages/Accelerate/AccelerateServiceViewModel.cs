using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Windows.Input;
using Avalonia.Media;
using SteamTools.Accelerator;
using SteamTools.Accelerator.Gui;
using SteamTools.Accelerator.Gui.Models;
using System.Application.Services;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 运行态面板中的单个加速项目：在原规则条目上附加连通性检测结果。
    /// </summary>
    public sealed class RunningServiceItem : INotifyPropertyChanged
    {
        private string _status = "待检测";
        private string _addressText = "—";
        private IBrush _statusBrush = new SolidColorBrush(Color.Parse("#9CA3AF"));

        public RunningServiceItem(ProxyRuleItem rule)
        {
            Rule = rule;
            Hosts = rule.Rule.DomainNames
                .Select(ConnectivityProbe.NormalizeHost)
                .Where(x => !string.IsNullOrWhiteSpace(x))
                .Distinct()
                .ToList();
            Host = Hosts.FirstOrDefault();
        }

        public ProxyRuleItem Rule { get; }

        public string Name => Rule.Name;

        /// <summary>该规则匹配的主机名（已去掉路径与端口），按顺序逐个探测，任一可达即算连通。</summary>
        public IReadOnlyList<string> Hosts { get; }

        /// <summary>首个主机名，用于展示与日志。</summary>
        public string Host { get; }

        public string DomainsText => Rule.DomainsText;

        public string TargetText => Rule.TargetText;

        public string Status
        {
            get => _status;
            private set { _status = value; OnPropertyChanged(); }
        }

        public string AddressText
        {
            get => _addressText;
            private set { _addressText = value; OnPropertyChanged(); }
        }

        public IBrush StatusBrush
        {
            get => _statusBrush;
            private set { _statusBrush = value; OnPropertyChanged(); }
        }

        public void Reset()
        {
            Status = "待检测";
            AddressText = "—";
            StatusBrush = new SolidColorBrush(Color.Parse("#9CA3AF"));
        }

        public void Apply(ProbeResult result)
        {
            Status = result.StatusText;
            AddressText = result.Address;
            StatusBrush = new SolidColorBrush(Color.Parse(result.Color));
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }

    /// <summary>
    /// 「加速服务」视图模型。
    /// 未启动：分组主从视图（左分组列表 + 右选中分组的条目），对齐原版平台加速标签页；
    /// 已启动：运行态面板（计时、模式、已启用项目及连通性检测、已启用脚本）。
    /// </summary>
    public class AccelerateServiceViewModel : INotifyPropertyChanged
    {
        private bool _isTesting;
        private string _testSummary = "尚未检测";

        public AccelerateServiceViewModel()
        {
            EnableAllCommand = new DelegatingCommand(() =>
            {
                ProxyService.Current.EnableAll();
                RaiseSummary();
            });

            DisableAllCommand = new DelegatingCommand(() =>
            {
                foreach (var group in ProxyService.Current.ProxyDomainsList) group.ThreeStateEnable = false;
                RaiseSummary();
            });

            RefreshCommand = new DelegatingCommand(() =>
            {
                ProxyService.Current.Reload();
                RaiseSummary();
            });

            ProxySettingsCommand = new DelegatingCommand(() =>
            {
                var window = new Views.Windows.ProxySettingsWindow();
                window.Show();
                window.Activate();
            });

            TestCommand = new DelegatingCommand(async () => await TestAllAsync());

            StopCommand = new DelegatingCommand(() => ProxyService.Current.Stop());

            ProxyService.Current.PropertyChanged += OnProxyServiceChanged;
        }

        /// <summary>全部分组，供左侧主列表使用。</summary>
        public ObservableCollection<ProxyGroup> Groups => ProxyService.Current.ProxyDomainsList;

        /// <summary>当前选中的分组，右侧列表随之切换。</summary>
        public ProxyGroup SelectGroup
        {
            get => ProxyService.Current.SelectGroup;
            set
            {
                if (ReferenceEquals(ProxyService.Current.SelectGroup, value)) return;
                ProxyService.Current.SelectGroup = value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(SelectedSummary));
            }
        }

        public string SelectedSummary => SelectGroup == null
            ? "未选择分组"
            : $"{SelectGroup.Summary}";

        /// <summary>运行态展示的已启用项目（含连通性检测结果）。</summary>
        public ObservableCollection<RunningServiceItem> EnabledItems { get; } =
            new ObservableCollection<RunningServiceItem>();

        /// <summary>运行态展示的已启用脚本。</summary>
        public IReadOnlyCollection<ScriptRule> EnabledScripts => ProxyService.Current.EnableProxyScripts.ToList();

        public bool IsRunning => ProxyService.Current.ProxyStatus;

        public bool IsConfigVisible => !IsRunning;

        public bool IsRunningVisible => IsRunning;

        public bool IsEnableScript => ProxyService.Current.IsEnableScript;

        public int GroupCount => ProxyService.Current.GroupCount;

        public int RuleCount => ProxyService.Current.RuleCount;

        public int EnabledCount => ProxyService.Current.EnabledCount;

        public string EnabledSummary => $"已启用 {EnabledCount} / {RuleCount} 条，共 {GroupCount} 个分组";

        public string RunningSummary => $"已启用 {EnabledItems.Count} 个加速项目";

        public bool IsEmpty => Groups.Count == 0;

        public bool HasEnabledItems => EnabledItems.Count > 0;

        public bool IsRunningEmpty => EnabledItems.Count == 0;

        public bool IsTesting
        {
            get => _isTesting;
            private set
            {
                if (_isTesting == value) return;
                _isTesting = value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(IsTestIdle));
            }
        }

        public bool IsTestIdle => !_isTesting;

        public string TestSummary
        {
            get => _testSummary;
            private set { _testSummary = value; OnPropertyChanged(); }
        }

        public ICommand EnableAllCommand { get; }

        public ICommand DisableAllCommand { get; }

        public ICommand RefreshCommand { get; }

        public ICommand ProxySettingsCommand { get; }

        public ICommand TestCommand { get; }

        public ICommand StopCommand { get; }

        /// <summary>启动/停止时重建运行态项目列表，并复位检测结果。</summary>
        private void RebuildRunningItems()
        {
            EnabledItems.Clear();

            foreach (var item in ProxyService.Current.EnableProxyDomains)
            {
                EnabledItems.Add(new RunningServiceItem(item));
            }

            TestSummary = EnabledItems.Count == 0 ? "没有已启用的加速项目" : "尚未检测";
            RaiseSummary();
            OnPropertyChanged(nameof(HasEnabledItems));
            OnPropertyChanged(nameof(IsRunningEmpty));
            OnPropertyChanged(nameof(RunningSummary));
        }

        /// <summary>逐项做 DNS 解析 + 443 端口连通性检测，仅由用户手动触发。</summary>
        private async System.Threading.Tasks.Task TestAllAsync()
        {
            if (IsTesting || !IsRunning) return;

            IsTesting = true;
            TestSummary = "检测中…";
            foreach (var item in EnabledItems) item.Reset();

            var results = await System.Threading.Tasks.Task.WhenAll(
                EnabledItems.Select(async item => (item, result: await TestItemAsync(item))));

            var ok = 0;
            foreach (var (item, result) in results)
            {
                item.Apply(result);
                if (result.Ok) ok++;
            }

            TestSummary = $"完成：{ok} / {EnabledItems.Count} 个项目可连通";
            IsTesting = false;
        }

        /// <summary>规则内可能有多个域名，逐个探测，任一可连通即视为该项目可用。</summary>
        private static async System.Threading.Tasks.Task<ProbeResult> TestItemAsync(RunningServiceItem item)
        {
            ProbeResult last = null;

            foreach (var host in item.Hosts)
            {
                last = await ConnectivityProbe.RunAsync(host);
                if (last.Ok) return last;
            }

            return last ?? new ProbeResult { Ok = false, StatusText = "无可用域名", Color = "#F87171" };
        }

        private void OnProxyServiceChanged(object sender, PropertyChangedEventArgs e)
        {
            switch (e.PropertyName)
            {
                case nameof(ProxyService.ProxyStatus):
                    OnPropertyChanged(nameof(IsRunning));
                    OnPropertyChanged(nameof(IsConfigVisible));
                    OnPropertyChanged(nameof(IsRunningVisible));
                    if (IsRunning) RebuildRunningItems();
                    else
                    {
                        EnabledItems.Clear();
                        OnPropertyChanged(nameof(HasEnabledItems));
                        OnPropertyChanged(nameof(IsRunningEmpty));
                        TestSummary = "尚未检测";
                    }
                    break;
                case nameof(ProxyService.SelectGroup):
                    OnPropertyChanged(nameof(SelectGroup));
                    OnPropertyChanged(nameof(SelectedSummary));
                    break;
                case nameof(ProxyService.EnabledCount):
                    RaiseSummary();
                    break;
                case nameof(ProxyService.GroupCount):
                    RaiseSummary();
                    break;
                case nameof(ProxyService.IsEnableScript):
                    OnPropertyChanged(nameof(IsEnableScript));
                    break;
                case nameof(ProxyService.EnableProxyScripts):
                    OnPropertyChanged(nameof(EnabledScripts));
                    break;
            }
        }

        private void RaiseSummary()
        {
            OnPropertyChanged(nameof(GroupCount));
            OnPropertyChanged(nameof(RuleCount));
            OnPropertyChanged(nameof(EnabledCount));
            OnPropertyChanged(nameof(EnabledSummary));
            OnPropertyChanged(nameof(IsEmpty));
            OnPropertyChanged(nameof(SelectedSummary));
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
