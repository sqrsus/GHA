using System;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows.Input;
using SteamTools.Accelerator.Gui;
using SteamTools.Accelerator.Gui.Models;
using System.Application.Services;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 「加速服务」视图模型：承载完整的加速服务项目列表（分组 → 条目）。
    /// 与「网络加速」页共用同一个 ProxyService 数据源，这里做明细粒度呈现。
    /// </summary>
    public class AccelerateServiceViewModel : INotifyPropertyChanged
    {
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

            ProxyService.Current.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName == nameof(ProxyService.EnabledCount) ||
                    e.PropertyName == nameof(ProxyService.GroupCount))
                    RaiseSummary();
            };
        }

        public ObservableCollection<ProxyGroup> Groups => ProxyService.Current.ProxyDomainsList;

        public int GroupCount => ProxyService.Current.GroupCount;

        public int RuleCount => ProxyService.Current.RuleCount;

        public int EnabledCount => ProxyService.Current.EnabledCount;

        public string EnabledSummary => $"已启用 {EnabledCount} / {RuleCount} 条，共 {GroupCount} 个分组";

        public bool IsEmpty => Groups.Count == 0;

        public ICommand EnableAllCommand { get; }

        public ICommand DisableAllCommand { get; }

        public ICommand RefreshCommand { get; }

        public ICommand ProxySettingsCommand { get; }

        private void RaiseSummary()
        {
            OnPropertyChanged(nameof(GroupCount));
            OnPropertyChanged(nameof(RuleCount));
            OnPropertyChanged(nameof(EnabledCount));
            OnPropertyChanged(nameof(EnabledSummary));
            OnPropertyChanged(nameof(IsEmpty));
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
