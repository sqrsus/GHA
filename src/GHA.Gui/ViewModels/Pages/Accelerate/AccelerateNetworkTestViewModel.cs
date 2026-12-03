using System.Collections.Generic;
using System.ComponentModel;
using System.Linq;
using System.Threading.Tasks;
using System.Windows.Input;
using Avalonia.Media;
using GHA.Gui;

namespace GHA.UI.ViewModels
{
    /// <summary>网络检测结果条目：单个域名的解析、TLS 握手与 HTTP 响应。</summary>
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

        public void Apply(ProbeResult result)
        {
            AddressText = result.Address;
            Status = result.StatusText;
            StatusBrush = new SolidColorBrush(Color.Parse(result.Color));
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }

    /// <summary>
    /// 「网络检测」视图模型：对一组常用域名做 DNS 解析 → TLS 握手 → HTTP HEAD 检测。
    /// 检测走核心层同一个 DnsResolver 与同一套公共 DNS 顺序，因此结果能反映加速实际使用的解析路径；
    /// 同时因为走到了应用层，可以识别"端口能连但内容取不到"的地址。
    /// </summary>
    public class AccelerateNetworkTestViewModel : INotifyPropertyChanged
    {
        private static readonly string[] DefaultTargets =
        {
            "github.com",
            "raw.githubusercontent.com",
            "cdn.jsdelivr.net",
            "unpkg.com",
            "www.recaptcha.net",
            "www.roblox.com",
            "mod.io"
        };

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

            var results = await Task.WhenAll(Targets.Select(async item =>
                (item, result: await ConnectivityProbe.RunAsync(item.Host))));

            var ok = 0;
            foreach (var (item, result) in results)
            {
                item.Apply(result);
                if (result.Ok) ok++;
            }

            Summary = $"完成：{ok} / {Targets.Count} 个域名可访问";
            IsTesting = false;
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
