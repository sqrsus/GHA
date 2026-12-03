using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Threading.Tasks;
using System.Windows.Input;
using Avalonia.Media;
using SteamTools.Accelerator;
using SteamTools.Accelerator.Gui;

namespace System.Application.UI.ViewModels
{
    /// <summary>网络检测结果条目：单个域名的解析与 TCP 连通性。</summary>
    public sealed class NetworkTestItem : INotifyPropertyChanged
    {
        private string _status = "待检测";
        private string _addressText = "—";
        private IBrush _statusBrush = new SolidColorBrush(Color.Parse("#9CA3AF"));

        public NetworkTestItem(string host)
        {
            Host = host;
        }

        public string Host { get; }

        public string Status
        {
            get => _status;
            private set { _status = value; OnPropertyChanged(nameof(Status)); }
        }

        public string AddressText
        {
            get => _addressText;
            private set { _addressText = value; OnPropertyChanged(nameof(AddressText)); }
        }

        public IBrush StatusBrush
        {
            get => _statusBrush;
            private set { _statusBrush = value; OnPropertyChanged(nameof(StatusBrush)); }
        }

        public void Reset()
        {
            Status = "待检测";
            AddressText = "—";
            StatusBrush = new SolidColorBrush(Color.Parse("#9CA3AF"));
        }

        public void SetAddress(string address) => AddressText = address;

        public void Set(string status, string color, string address = null)
        {
            Status = status;
            StatusBrush = new SolidColorBrush(Color.Parse(color));
            if (address != null) AddressText = address;
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }

    /// <summary>
    /// 「网络检测」视图模型：对一组常用域名做 DNS 解析 + 443 端口 TCP 连接测试。
    /// 目标取自规则集中的平台（不含已移除的平台），检测走核心层同一个 DnsResolver，
    /// 因此结果能反映加速实际使用的解析路径。
    /// </summary>
    public class AccelerateNetworkTestViewModel : INotifyPropertyChanged
    {
        private static readonly string[] DefaultTargets =
        {
            "github.com",
            "raw.githubusercontent.com",
            "twitch.tv",
            "open.spotify.com",
            "translate.googleapis.com",
            "www.recaptcha.net",
            "www.roblox.com",
            "mod.io"
        };

        private readonly DnsResolver _dns = new DnsResolver();
        private bool _isTesting;
        private string _summary = "尚未检测";

        public AccelerateNetworkTestViewModel()
        {
            foreach (var host in DefaultTargets) Targets.Add(new NetworkTestItem(host));

            TestCommand = new DelegatingCommand(async () => await RunAsync());
        }

        public List<NetworkTestItem> Targets { get; } = new List<NetworkTestItem>();

        public bool IsTesting
        {
            get => _isTesting;
            private set
            {
                if (_isTesting == value) return;
                _isTesting = value;
                OnPropertyChanged(nameof(IsTesting));
                OnPropertyChanged(nameof(IsIdle));
            }
        }

        public bool IsIdle => !_isTesting;

        public string Summary
        {
            get => _summary;
            private set { _summary = value; OnPropertyChanged(nameof(Summary)); }
        }

        public ICommand TestCommand { get; }

        private async Task RunAsync()
        {
            if (IsTesting) return;

            IsTesting = true;
            Summary = "检测中…";
            foreach (var item in Targets) item.Reset();

            var results = await Task.WhenAll(Targets.Select(TestOneAsync));

            var ok = results.Count(x => x);
            Summary = $"完成：{ok} / {Targets.Count} 个域名可连通";
            IsTesting = false;
        }

        private async Task<bool> TestOneAsync(NetworkTestItem item)
        {
            var watch = Stopwatch.StartNew();

            IPAddress[] addresses = null;
            try
            {
                addresses = await _dns.ResolveAsync(item.Host);
            }
            catch
            {
                // 解析异常统一按解析失败展示
            }

            if (addresses == null || addresses.Length == 0)
            {
                item.Set("DNS 解析失败", "#F87171");
                return false;
            }

            var address = addresses[0];
            item.SetAddress(address.ToString());

            try
            {
                using var client = new TcpClient();
                var connect = client.ConnectAsync(address, 443);
                var finished = await Task.WhenAny(connect, Task.Delay(3000));
                if (finished != connect)
                {
                    item.Set("连接超时", "#F87171");
                    return false;
                }

                await connect;
                item.Set($"{watch.ElapsedMilliseconds} ms", "#34D399");
                return true;
            }
            catch
            {
                item.Set("连接失败", "#F87171");
                return false;
            }
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
