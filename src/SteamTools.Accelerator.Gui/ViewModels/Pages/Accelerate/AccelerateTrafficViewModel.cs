using System;
using System.Collections.ObjectModel;
using System.ComponentModel;
using Avalonia.Threading;
using SteamTools.Accelerator;
using SteamTools.Accelerator.Gui;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 「流量统计」视图模型。每秒从核心层 TrafficStatistics 取一次快照，
    /// 连接数/隧道数为 socket 级统计（免解密模式同样有效），
    /// 请求数与上下行字节只有在启用 HTTPS 解密后才可见。
    /// </summary>
    public class AccelerateTrafficViewModel : INotifyPropertyChanged
    {
        private readonly DispatcherTimer _timer;
        private int _activeConnections;
        private long _totalConnections;
        private long _tunnelConnections;
        private long _requests;
        private long _responses;
        private string _uploadText = "0 B";
        private string _downloadText = "0 B";
        private bool _isRunning;

        public AccelerateTrafficViewModel()
        {
            _timer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
            _timer.Tick += (_, __) => Refresh();
            try
            {
                _timer.Start();
            }
            catch (Exception)
            {
                // 平台线程服务尚未注册时（例如非 UI 线程创建视图模型）不启动定时刷新，
                // 界面在首次显示后仍会通过 Refresh 拉取一次数据。
            }

            Refresh();
        }

        public ObservableCollection<TrafficHostItem> TopHosts { get; } = new ObservableCollection<TrafficHostItem>();

        public int ActiveConnections
        {
            get => _activeConnections;
            private set { _activeConnections = value; OnPropertyChanged(nameof(ActiveConnections)); }
        }

        public long TotalConnections
        {
            get => _totalConnections;
            private set { _totalConnections = value; OnPropertyChanged(nameof(TotalConnections)); }
        }

        public long TunnelConnections
        {
            get => _tunnelConnections;
            private set { _tunnelConnections = value; OnPropertyChanged(nameof(TunnelConnections)); }
        }

        public long Requests
        {
            get => _requests;
            private set { _requests = value; OnPropertyChanged(nameof(Requests)); }
        }

        public long Responses
        {
            get => _responses;
            private set { _responses = value; OnPropertyChanged(nameof(Responses)); }
        }

        public string UploadText
        {
            get => _uploadText;
            private set { _uploadText = value; OnPropertyChanged(nameof(UploadText)); }
        }

        public string DownloadText
        {
            get => _downloadText;
            private set { _downloadText = value; OnPropertyChanged(nameof(DownloadText)); }
        }

        public bool IsRunning
        {
            get => _isRunning;
            private set
            {
                if (_isRunning == value) return;
                _isRunning = value;
                OnPropertyChanged(nameof(IsRunning));
                OnPropertyChanged(nameof(StatusText));
            }
        }

        public string StatusText => IsRunning ? "加速运行中，数据每秒刷新" : "加速未启动，统计为 0";

        /// <summary>未解密时的口径说明，避免把 0 字节误读为没有流量。</summary>
        public string BytesHint => AcceleratorHost.Options.DecryptHttps
            ? "已启用 HTTPS 解密，字节数含明文 HTTP 与解密后的 HTTPS 载荷（按报文长度统计，分块传输不计入）。"
            : "当前为免解密模式：连接数、隧道数与请求数来自连接层，对 HTTPS 同样有效；HTTPS 载荷端到端加密无法拆包，字节数只统计长度已知的明文报文。";

        public bool HasHosts => TopHosts.Count > 0;

        private void Refresh()
        {
            if (!AcceleratorHost.TryGetTraffic(out var snapshot))
            {
                IsRunning = false;
                ActiveConnections = 0;
                return;
            }

            IsRunning = AcceleratorHost.IsRunning;
            ActiveConnections = snapshot.ActiveConnections;
            TotalConnections = snapshot.TotalConnections;
            TunnelConnections = snapshot.TunnelConnections;
            Requests = snapshot.Requests;
            Responses = snapshot.Responses;
            UploadText = FormatBytes(snapshot.BytesUpload);
            DownloadText = FormatBytes(snapshot.BytesDownload);
            OnPropertyChanged(nameof(BytesHint));

            TopHosts.Clear();
            foreach (var host in snapshot.TopHosts) TopHosts.Add(host);
            OnPropertyChanged(nameof(HasHosts));
        }

        private static string FormatBytes(long bytes)
        {
            if (bytes <= 0) return "0 B";
            string[] units = { "B", "KB", "MB", "GB", "TB" };
            double value = bytes;
            var unit = 0;
            while (value >= 1024 && unit < units.Length - 1)
            {
                value /= 1024;
                unit++;
            }

            return unit == 0 ? $"{value:0} {units[unit]}" : $"{value:0.##} {units[unit]}";
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
