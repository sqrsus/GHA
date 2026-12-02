using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.CompilerServices;

namespace System.Application.Settings
{
    /// <summary>
    /// 可观察设置项，对应原项目 SerializableProperty&lt;T&gt; 的最小实现。
    /// 原版界面统一通过 Path=Value 双向绑定，此处保持同名结构。
    /// </summary>
    public sealed class SettingsItem<T> : INotifyPropertyChanged
    {
        private T _value;

        public SettingsItem(T value)
        {
            _value = value;
        }

        public T Value
        {
            get => _value;
            set
            {
                if (EqualityComparer<T>.Default.Equals(_value, value)) return;
                _value = value;
                OnPropertyChanged();
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string name = null)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));

        public override string ToString() => Convert.ToString(_value);
    }

    /// <summary>
    /// 原项目 NetworkAccelerator 设置项的兼容实现，字段与原版一一对应，
    /// 由 AcceleratorHost 在启动/保存时映射到 AcceleratorOptions。
    /// </summary>
    public static class ProxySettings
    {
        /// <summary>true 使用系统代理模式，false 使用 hosts 模式。</summary>
        public static SettingsItem<bool> EnableWindowsProxy { get; } = new SettingsItem<bool>(true);

        public static SettingsItem<string> SystemProxyIp { get; } = new SettingsItem<string>("127.0.0.1");

        public static SettingsItem<string> ProxyMasterDns { get; } = new SettingsItem<string>("");

        public static SettingsItem<bool> ProgramStartupRunProxy { get; } = new SettingsItem<bool>(false);

        public static SettingsItem<bool> OnlyEnableProxyScript { get; } = new SettingsItem<bool>(false);

        /// <summary>是否解密 HTTPS（需要安装根证书）。默认关闭：仅隧道转发，不装证书。</summary>
        public static SettingsItem<bool> DecryptHttps { get; } = new SettingsItem<bool>(false);

        public static SettingsItem<bool> Socks5ProxyEnable { get; } = new SettingsItem<bool>(false);

        public static SettingsItem<decimal> Socks5ProxyPortId { get; } = new SettingsItem<decimal>(1080);

        public static SettingsItem<bool> TwoLevelAgentEnable { get; } = new SettingsItem<bool>(false);

        public static SettingsItem<int> TwoLevelAgentProxyType { get; } = new SettingsItem<int>(0);

        public static SettingsItem<string> TwoLevelAgentIp { get; } = new SettingsItem<string>("127.0.0.1");

        public static SettingsItem<decimal> TwoLevelAgentPortId { get; } = new SettingsItem<decimal>(1080);

        public static SettingsItem<string> TwoLevelAgentUserName { get; } = new SettingsItem<string>("");

        public static SettingsItem<string> TwoLevelAgentPassword { get; } = new SettingsItem<string>("");
    }
}
