using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace SteamTools.Accelerator.Gui
{
    public partial class MainWindow : Window
    {
        public MainWindow()
        {
            InitializeComponent();
        }

        private void InitializeComponent()
        {
            AvaloniaXamlLoader.Load(this);
        }
    }
}
