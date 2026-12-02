using System;
using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using System.Application.Services;

namespace SteamTools.Accelerator.Gui
{
    public class App : Application
    {
        public override void Initialize()
        {
            RedirectConsoleToFile();
            AvaloniaXamlLoader.Load(this);
        }

        /// <summary>
        /// WinExe 无控制台，把核心服务（Logger）输出重定向到程序目录日志文件，便于排查。
        /// </summary>
        private static void RedirectConsoleToFile()
        {
            try
            {
                var logPath = System.IO.Path.Combine(System.AppContext.BaseDirectory, "accelerator.log");
                var writer = new System.IO.StreamWriter(logPath, append: true) { AutoFlush = true };
                Console.SetOut(writer);
                Console.WriteLine();
                Console.WriteLine("==== GUI 启动 " + DateTime.Now + " ====");
            }
            catch
            {
                // 日志不可写时不影响启动
            }
        }

        public override void OnFrameworkInitializationCompleted()
        {
            if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
            {
                desktop.MainWindow = new MainWindow();
                desktop.ShutdownRequested += (_, __) => ProxyService.Current.Shutdown();
            }

            base.OnFrameworkInitializationCompleted();
        }
    }
}
