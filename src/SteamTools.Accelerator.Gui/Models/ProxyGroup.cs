using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Linq;
using System.Runtime.CompilerServices;
using Avalonia.Media;

namespace SteamTools.Accelerator.Gui.Models
{
    /// <summary>界面绑定的单条加速规则，包装 AccelerationRule。</summary>
    public sealed class ProxyRuleItem : INotifyPropertyChanged
    {
        private readonly Action _onChanged;

        public ProxyRuleItem(AccelerationRule rule, Action onChanged)
        {
            Rule = rule;
            _onChanged = onChanged;
        }

        public AccelerationRule Rule { get; }

        public string Name => Rule.Name;

        public bool Enable
        {
            get => Rule.Enable;
            set
            {
                if (Rule.Enable == value) return;
                Rule.Enable = value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(ThreeStateEnable));
                _onChanged?.Invoke();
            }
        }

        /// <summary>供界面展示的主域名。</summary>
        public string PrimaryDomain => Rule.DomainNames.FirstOrDefault() ?? "";

        /// <summary>全部匹配域名，用于展开行的说明文字。</summary>
        public string DomainsText => string.Join("  ", Rule.DomainNames);

        /// <summary>转发目标；为空表示直连原域名。</summary>
        public string TargetText
        {
            get
            {
                if (Rule.Redirect) return "重定向 → " + Rule.ForwardDomainName;
                var address = ruleAddress();
                return string.IsNullOrWhiteSpace(address) ? "直连" : address;
            }
        }

        private string ruleAddress() => Rule.ForwardDomainIsNameOrIP ? Rule.ForwardDomainName : Rule.ForwardDomainIP;

        /// <summary>供原版界面的 DomainNamesArray[0] 绑定使用。</summary>
        public string[] DomainNamesArray => Rule.DomainNames.ToArray();

        public bool? ThreeStateEnable
        {
            get => Enable;
            set
            {
                if (value.HasValue) Enable = value.Value;
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }

    /// <summary>加速分组，对应原项目的 AccelerateProjectGroupDTO。</summary>
    public sealed class ProxyGroup : INotifyPropertyChanged
    {
        private bool _isExpanded;

        public ProxyGroup(string name, IEnumerable<ProxyRuleItem> items, string iconGlyph, string color, int order)
        {
            Name = name;
            ObservableItems = new ObservableCollection<ProxyRuleItem>(items);
            IconGlyph = string.IsNullOrWhiteSpace(iconGlyph) ? name.Substring(0, 1) : iconGlyph;
            IconBrush = CreateBrush(color);
            Order = order;

            foreach (var item in ObservableItems)
                item.PropertyChanged += (_, __) =>
                {
                    OnPropertyChanged(nameof(ThreeStateEnable));
                    OnPropertyChanged(nameof(Summary));
                };
        }

        public string Name { get; }

        public int Order { get; }

        public ObservableCollection<ProxyRuleItem> ObservableItems { get; }

        /// <summary>分组徽标字符：原项目图标由云端下发，离线版以品牌色圆角块 + 标识字符替代。</summary>
        public string IconGlyph { get; }

        public IBrush IconBrush { get; }

        /// <summary>是否展开子项列表。</summary>
        public bool IsExpanded
        {
            get => _isExpanded;
            set
            {
                if (_isExpanded == value) return;
                _isExpanded = value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(ExpandGlyph));
            }
        }

        public string ExpandGlyph => _isExpanded ? "▲" : "▼";

        public string Summary => $"{ObservableItems.Count(i => i.Enable)}/{ObservableItems.Count} 项已启用";

        /// <summary>分组复选框：全开为 true，全关为 false，部分开启为 null。</summary>
        public bool? ThreeStateEnable
        {
            get
            {
                if (ObservableItems.Count == 0) return false;
                if (ObservableItems.All(i => i.Enable)) return true;
                if (ObservableItems.All(i => !i.Enable)) return false;
                return null;
            }
            set
            {
                if (!value.HasValue) return;
                foreach (var item in ObservableItems) item.Enable = value.Value;
                OnPropertyChanged();
                OnPropertyChanged(nameof(Summary));
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));

        private static IBrush CreateBrush(string color)
        {
            try
            {
                if (!string.IsNullOrWhiteSpace(color) && Color.TryParse(color, out var parsed))
                    return new SolidColorBrush(parsed);
            }
            catch
            {
                // 颜色值非法时退回默认蓝
            }

            return new SolidColorBrush(Color.Parse("#3B82F6"));
        }
    }
}
