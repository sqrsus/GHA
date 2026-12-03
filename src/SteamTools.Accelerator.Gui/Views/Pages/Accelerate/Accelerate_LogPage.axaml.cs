using System;
using System.Collections.Specialized;
using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using System.Application.UI.ViewModels;

namespace System.Application.UI.Views.Pages.Accelerate
{
    /// <summary>
    /// 「加速日志」子页面。日志条目由视图模型持续追加，这里负责自动滚动到末尾，
    /// 保证新日志始终可见。
    /// </summary>
    public class Accelerate_LogPage : UserControl
    {
        private ScrollViewer _scroll;
        private AccelerateLogViewModel _viewModel;

        public Accelerate_LogPage()
        {
            InitializeComponent();
            _scroll = this.FindControl<ScrollViewer>("LogScroll");
            DataContextChanged += OnDataContextChanged;
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }

        private void OnDataContextChanged(object sender, EventArgs e)
        {
            if (_viewModel != null) _viewModel.Entries.CollectionChanged -= OnEntriesChanged;

            _viewModel = DataContext as AccelerateLogViewModel;
            if (_viewModel == null) return;

            _viewModel.Entries.CollectionChanged += OnEntriesChanged;
            Dispatcher.UIThread.Post(ScrollToEnd, DispatcherPriority.Background);
        }

        private void OnEntriesChanged(object sender, NotifyCollectionChangedEventArgs e)
            => Dispatcher.UIThread.Post(ScrollToEnd, DispatcherPriority.Background);

        private void ScrollToEnd() => _scroll?.ScrollToEnd();
    }
}
