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

                // 平台初始化完成后再应用启动参数（--tab），此时 DispatcherTimer 可用
                if (Program.StartupTab.HasValue)
                    System.Application.UI.ViewModels.CommunityProxyPageViewModel.Instance.ActiveTab = Program.StartupTab.Value;

                // 调试用：--autostart 直接启动加速，便于核验运行态；--probe 再触发一次连通性检测
                if (Program.Autostart)
                {
                    System.Application.UI.ViewModels.CommunityProxyPageViewModel.Instance
                        .StartProxyButton_Click.Execute("True");

                    if (Program.AutoProbe)
                    {
                        // 启动是异步的，等代理真的跑起来再触发检测，避免检测被 IsRunning 挡掉
                        _ = System.Threading.Tasks.Task.Run(async () =>
                        {
                            for (var i = 0; i < 60 && !ProxyService.Current.ProxyStatus; i++)
                                await System.Threading.Tasks.Task.Delay(200);

                            if (!ProxyService.Current.ProxyStatus) return;

                            Avalonia.Threading.Dispatcher.UIThread.Post(() =>
                                System.Application.UI.ViewModels.CommunityProxyPageViewModel.Instance
                                    .Service.TestCommand.Execute(null));
                        });
                    }
                }

                desktop.ShutdownRequested += (_, __) => ProxyService.Current.Shutdown();
            }

            base.OnFrameworkInitializationCompleted();
        }
    }
}
