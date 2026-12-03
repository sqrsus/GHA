using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Threading.Tasks;
using Avalonia.Threading;
using SteamTools.Accelerator;
using SteamTools.Accelerator.Gui;
using SteamTools.Accelerator.Gui.Models;

namespace System.Application.Services
{
    /// <summary>
    /// 原项目 ProxyService 的兼容实现（仅网络加速部分）。
    /// 原版界面通过 {x:Static service:ProxyService.Current} 绑定运行状态、分组列表与计时，
    /// 此处保持同名成员，内部转调 AcceleratorHost 与 AcceleratorService。
    /// </summary>
    public sealed class ProxyService : INotifyPropertyChanged
    {
        private readonly DispatcherTimer _timer;
        private bool _proxyStatus;
        private bool _isEnableScript = true;
        private TimeSpan _accelerateTime;
        private ProxyGroup _selectGroup;
        private IReadOnlyCollection<ScriptRule> _runningScripts = Array.Empty<ScriptRule>();

        private ProxyService()
        {
            _timer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
            _timer.Tick += (_, __) => AccelerateTime = AccelerateTime.Add(TimeSpan.FromSeconds(1));
            Reload();
        }

        public static ProxyService Current { get; } = new ProxyService();

        /// <summary>代理是否正在运行，控制界面在配置页与运行页之间切换。</summary>
        public bool ProxyStatus
        {
            get => _proxyStatus;
            private set
            {
                if (_proxyStatus == value) return;
                _proxyStatus = value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(EnableProxyDomains));
            }
        }

        /// <summary>是否启用脚本服务，对应界面左上角开关。</summary>
        public bool IsEnableScript
        {
            get => _isEnableScript;
            set
            {
                if (_isEnableScript == value) return;
                _isEnableScript = value;
                OnPropertyChanged();
            }
        }

        public TimeSpan AccelerateTime
        {
            get => _accelerateTime;
            private set
            {
                _accelerateTime = value;
                OnPropertyChanged();
            }
        }

        /// <summary>左侧分组列表。</summary>
        public ObservableCollection<ProxyGroup> ProxyDomainsList { get; } = new ObservableCollection<ProxyGroup>();

        public ProxyGroup SelectGroup
        {
            get => _selectGroup;
            set
            {
                if (ReferenceEquals(_selectGroup, value)) return;
                _selectGroup = value;
                OnPropertyChanged();
            }
        }

        /// <summary>运行页展示的已启用加速项目。</summary>
        public IEnumerable<ProxyRuleItem> EnableProxyDomains =>
            ProxyDomainsList.SelectMany(g => g.ObservableItems).Where(i => i.Enable).ToList();

        /// <summary>运行页展示的已启用脚本。</summary>
        public IEnumerable<ScriptRule> EnableProxyScripts => _runningScripts;

        /// <summary>重新从 rules.json 构建分组，保留原选中项（如仍存在）。</summary>
        public void Reload()
        {
            AcceleratorHost.Load();
            RebuildGroups();
        }

        private void RebuildGroups()
        {
            var selectedName = SelectGroup?.Name;
            ProxyDomainsList.Clear();

            var meta = AcceleratorHost.Groups;

            var ordered = AcceleratorHost.Rules
                .GroupBy(r => string.IsNullOrWhiteSpace(r.Group) ? r.Name : r.Group)
                .Select(g => new
                {
                    Key = g.Key,
                    Rules = g,
                    Meta = meta.FirstOrDefault(x => string.Equals(x.Name, g.Key, StringComparison.OrdinalIgnoreCase))
                })
                .OrderBy(x => x.Meta?.Order ?? int.MaxValue)
                .ThenBy(x => x.Key, StringComparer.Ordinal);

            foreach (var group in ordered)
            {
                var items = group.Rules.Select(rule => new ProxyRuleItem(rule, OnRuleChanged)).ToList();
                var proxyGroup = new ProxyGroup(
                    group.Key,
                    items,
                    group.Meta?.Icon ?? "",
                    group.Meta?.Color ?? "#3B82F6",
                    group.Meta?.Order ?? int.MaxValue);

                // 默认展开首个分组，其余折叠，与截图中的列表形态一致。
                proxyGroup.IsExpanded = ProxyDomainsList.Count == 0;
                ProxyDomainsList.Add(proxyGroup);
            }

            SelectGroup = ProxyDomainsList.FirstOrDefault(g => g.Name == selectedName)
                          ?? ProxyDomainsList.FirstOrDefault();

            OnPropertyChanged(nameof(GroupCount));
            OnPropertyChanged(nameof(EnabledCount));
        }

        private void OnRuleChanged()
        {
            OnPropertyChanged(nameof(EnableProxyDomains));
            OnPropertyChanged(nameof(EnabledCount));
        }

        /// <summary>分组总数，用于界面统计文案。</summary>
        public int GroupCount => ProxyDomainsList.Count;

        /// <summary>全部规则条数。</summary>
        public int RuleCount => ProxyDomainsList.Sum(g => g.ObservableItems.Count);

        /// <summary>已勾选规则数量。</summary>
        public int EnabledCount => ProxyDomainsList.SelectMany(g => g.ObservableItems).Count(i => i.Enable);

        /// <summary>一键加速：勾选全部规则。</summary>
        public void EnableAll()
        {
            foreach (var group in ProxyDomainsList) group.ThreeStateEnable = true;
            OnPropertyChanged(nameof(EnabledCount));
        }

        public async Task<bool> StartAsync()
        {
            if (ProxyStatus) return true;

            var ok = await AcceleratorHost.StartAsync(IsEnableScript);
            if (!ok) return false;

            _runningScripts = IsEnableScript
                ? ScriptManager.Load(AcceleratorHost.ScriptsDirectory)
                : Array.Empty<ScriptRule>();

            AccelerateTime = TimeSpan.Zero;
            _timer.Start();
            ProxyStatus = true;
            OnPropertyChanged(nameof(EnableProxyScripts));
            return true;
        }

        public void Stop()
        {
            _timer.Stop();
            AcceleratorHost.Stop();
            AccelerateTime = TimeSpan.Zero;
            _runningScripts = Array.Empty<ScriptRule>();
            ProxyStatus = false;
            OnPropertyChanged(nameof(EnableProxyScripts));
        }

        /// <summary>窗口关闭时调用，确保代理与系统代理/hosts 被还原。</summary>
        public void Shutdown()
        {
            if (ProxyStatus) Stop();
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
