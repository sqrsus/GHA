using System;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows.Input;
using Avalonia.Media;
using Avalonia.Threading;
using SteamTools.Accelerator;
using SteamTools.Accelerator.Gui;

namespace System.Application.UI.ViewModels
{
    /// <summary>「加速日志」列表项，包装核心层 LogEntry 并附带配色。</summary>
    public sealed class AccelerateLogItem
    {
        public AccelerateLogItem(LogEntry entry)
        {
            TimeText = entry.TimeText;
            Level = entry.Level;
            Message = entry.Message;

            if (entry.IsError)
            {
                LevelBrush = new SolidColorBrush(Color.Parse("#F87171"));
                BadgeBrush = new SolidColorBrush(Color.Parse("#33EF4444"));
            }
            else if (entry.IsWarn)
            {
                LevelBrush = new SolidColorBrush(Color.Parse("#FBBF24"));
                BadgeBrush = new SolidColorBrush(Color.Parse("#33F59E0B"));
            }
            else
            {
                LevelBrush = new SolidColorBrush(Color.Parse("#9CA3AF"));
                BadgeBrush = new SolidColorBrush(Color.Parse("#1F9CA3AF"));
            }
        }

        public string TimeText { get; }

        public string Level { get; }

        public string Message { get; }

        public IBrush LevelBrush { get; }

        public IBrush BadgeBrush { get; }
    }

    /// <summary>
    /// 「加速日志」视图模型。数据来自核心层 Logger 的内存缓冲与 Written 事件，
    /// 不需要读日志文件；工作线程写入经 UI 线程调度后入列。
    /// </summary>
    public class AccelerateLogViewModel : INotifyPropertyChanged
    {
        private const int MaxEntries = 500;
        private bool _isPaused;

        public AccelerateLogViewModel()
        {
            foreach (var entry in Logger.Snapshot())
                Append(entry);

            Logger.Written += OnLogWritten;

            TogglePauseCommand = new DelegatingCommand(() =>
            {
                IsPaused = !IsPaused;
                PauseText = IsPaused ? "继续" : "暂停";
            });

            ClearCommand = new DelegatingCommand(() =>
            {
                Entries.Clear();
                Logger.Clear();
                OnPropertyChanged(nameof(CountText));
            });
        }

        public ObservableCollection<AccelerateLogItem> Entries { get; } = new ObservableCollection<AccelerateLogItem>();

        public string PauseText { get; private set; } = "暂停";

        public string CountText => $"{Entries.Count} 条";

        public bool IsPaused
        {
            get => _isPaused;
            private set
            {
                if (_isPaused == value) return;
                _isPaused = value;
                OnPropertyChanged(nameof(IsPaused));
            }
        }

        public ICommand TogglePauseCommand { get; }

        public ICommand ClearCommand { get; }

        private void OnLogWritten(LogEntry entry)
        {
            if (IsPaused) return;
            Dispatcher.UIThread.Post(() => Append(entry));
        }

        private void Append(LogEntry entry)
        {
            Entries.Add(new AccelerateLogItem(entry));
            while (Entries.Count > MaxEntries) Entries.RemoveAt(0);
            OnPropertyChanged(nameof(CountText));
        }

        public event PropertyChangedEventHandler PropertyChanged;

        private void OnPropertyChanged(string name)
            => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
    }
}
