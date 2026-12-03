using System;
using System.ComponentModel;
using System.Windows.Input;
using Avalonia.Media;
using SteamTools.Accelerator.Gui;
using System.Application.Services;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 主窗口视图模型：负责顶部导航在两个页面之间的切换。
    /// 与原版一致，页面视图模型挂在主视图模型上（原版通过 TabItems / SelectedItem 路由），
    /// 这里按同样的思路用 PageIndex 表示当前路由。
    /// </summary>
    public class MainWindowViewModel : INotifyPropertyChanged
    {
        private int _pageIndex;

        public static MainWindowViewModel Current { get; } = new MainWindowViewModel();

        public MainWindowViewModel()
        {
            CommunityProxyPage = CommunityProxyPageViewModel.Instance;
            AcceleratePage = AcceleratePageViewModel.Instance;

            SelectPageCommand = new DelegatingCommand(param =>
            {
                if (param == null || !int.TryParse(param.ToString(), out var index)) return;
                PageIndex = index;
            });

            // 运行状态变化时同步顶部状态灯
            ProxyService.Current.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName != nameof(ProxyService.ProxyStatus)) return;
                OnPropertyChanged(nameof(IsRunning));
                OnPropertyChanged(nameof(StatusText));
                OnPropertyChanged(nameof(StatusBrush));
            };
        }

        /// <summary>当前页面：0 网络加速、1 加速。</summary>
        public int PageIndex
        {
            get => _pageIndex;
            set
            {
                if (_pageIndex == value) return;
                _pageIndex = value;
                OnPropertyChanged(nameof(IsNetworkPage));
                OnPropertyChanged(nameof(IsAcceleratePage));
            }
        }

        public bool IsNetworkPage => _pageIndex == 0;

        public bool IsAcceleratePage => _pageIndex == 1;

        public CommunityProxyPageViewModel CommunityProxyPage { get; }

        public AcceleratePageViewModel AcceleratePage { get; }

        public bool IsRunning => ProxyService.Current.ProxyStatus;

        public string StatusText => IsRunning ? "加速运行中" : "未启动";

        public IBrush StatusBrush => new SolidColorBrush(
            Color.Parse(IsRunning ? "#22C55E" : "#6B7280"));

        public ICommand SelectPageCommand { get; }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
