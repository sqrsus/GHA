using System.Threading.Tasks;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;

namespace SteamTools.Accelerator.Gui
{
    /// <summary>轻量提示窗口，替代原项目基于 Toast 的通知。</summary>
    public partial class MessageWindow : Window
    {
        public MessageWindow()
        {
            AvaloniaXamlLoader.Load(this);
        }

        public static Task ShowAsync(string title, string message)
        {
            var window = new MessageWindow { Title = title };
            window.FindControl<TextBlock>("Body").Text = message;

            var owner = (Avalonia.Application.Current?.ApplicationLifetime
                as Avalonia.Controls.ApplicationLifetimes.IClassicDesktopStyleApplicationLifetime)?.MainWindow;

            if (owner != null && owner.IsVisible)
            {
                window.ShowDialog(owner);
            }
            else
            {
                window.Show();
            }

            return Task.CompletedTask;
        }

        private void OnOk(object sender, RoutedEventArgs e) => Close();
    }
}
