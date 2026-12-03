using System.ComponentModel;
using System.Windows.Input;
using SteamTools.Accelerator.Gui;

namespace System.Application.UI.ViewModels
{
    /// <summary>
    /// 「加速」页面视图模型：四个标签页（加速日志 / 流量统计 / 网络检测 / 加速服务）的切换与子视图模型持有者。
    /// </summary>
    public class AcceleratePageViewModel : INotifyPropertyChanged
    {
        private int _activeTab;

        public static AcceleratePageViewModel Instance { get; } = new AcceleratePageViewModel();

        public AcceleratePageViewModel()
        {
            Log = new AccelerateLogViewModel();
            Traffic = new AccelerateTrafficViewModel();
            NetworkTest = new AccelerateNetworkTestViewModel();
            Service = new AccelerateServiceViewModel();

            SelectTabCommand = new DelegatingCommand(param =>
            {
                if (param == null || !int.TryParse(param.ToString(), out var index)) return;
                ActiveTab = index;
            });
        }

        /// <summary>当前标签页：0 加速日志、1 流量统计、2 网络检测、3 加速服务。</summary>
        public int ActiveTab
        {
            get => _activeTab;
            set
            {
                if (_activeTab == value) return;
                _activeTab = value;
                OnPropertyChanged(nameof(IsLogTab));
                OnPropertyChanged(nameof(IsTrafficTab));
                OnPropertyChanged(nameof(IsNetworkTab));
                OnPropertyChanged(nameof(IsServiceTab));
            }
        }

        public bool IsLogTab => _activeTab == 0;

        public bool IsTrafficTab => _activeTab == 1;

        public bool IsNetworkTab => _activeTab == 2;

        public bool IsServiceTab => _activeTab == 3;

        public AccelerateLogViewModel Log { get; }

        public AccelerateTrafficViewModel Traffic { get; }

        public AccelerateNetworkTestViewModel NetworkTest { get; }

        public AccelerateServiceViewModel Service { get; }

        public ICommand SelectTabCommand { get; }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
