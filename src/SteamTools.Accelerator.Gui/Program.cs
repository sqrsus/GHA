using System;
using System.Linq;
using Avalonia;

namespace SteamTools.Accelerator.Gui
{
    public static class Program
    {
        [STAThread]
        public static void Main(string[] args)
        {
            if (args.Any(a => string.Equals(a, "--check", StringComparison.OrdinalIgnoreCase)))
            {
                RunSelfCheck();
                return;
            }

            if (args.Any(a => string.Equals(a, "--check-start", StringComparison.OrdinalIgnoreCase)))
            {
                RunStartCheck();
                return;
            }

            if (args.Any(a => string.Equals(a, "--check-settings", StringComparison.OrdinalIgnoreCase)))
            {
                RunSettingsCheck();
                return;
            }

            if (args.Any(a => string.Equals(a, "--render", StringComparison.OrdinalIgnoreCase)))
            {
                RunRenderCheck();
                return;
            }

            BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }

        /// <summary>
        /// 无界面自检：实例化「加速设置」窗口，验证其 XAML、样式与 ReflectionBinding 目标均可用。
        /// </summary>
        private static void RunSettingsCheck()
        {
            var resultPath = System.IO.Path.Combine(AppContext.BaseDirectory, "check-settings.txt");
            try
            {
                BuildAvaloniaApp().SetupWithoutStarting();
                var window = new System.Application.UI.Views.Windows.ProxySettingsWindow();
                var text = "SETTINGS_OK window=" + window.GetType().FullName + "; content=" +
                           (window.Content?.GetType().FullName ?? "null");
                System.IO.File.WriteAllText(resultPath, text);
                Environment.Exit(0);
            }
            catch (Exception ex)
            {
                System.IO.File.WriteAllText(resultPath, "SETTINGS_FAIL " + ex);
                Environment.Exit(1);
            }
        }

        /// <summary>
        /// 无界面自检：构建 Avalonia 应用并实例化主窗口，用于验证 XAML 与资源可正常加载。
        /// 结果同时写入程序目录的 check-result.txt（WinExe 无控制台时便于读取）。
        /// </summary>
        private static void RunSelfCheck()
        {
            var resultPath = System.IO.Path.Combine(AppContext.BaseDirectory, "check-result.txt");
            try
            {
                BuildAvaloniaApp().SetupWithoutStarting();
                var window = new MainWindow();
                var page = window.Content;
                var text = "CHECK_OK window=" + window.GetType().FullName + "; content=" + (page?.GetType().FullName ?? "null");
                System.IO.File.WriteAllText(resultPath, text);
                Environment.Exit(0);
            }
            catch (Exception ex)
            {
                System.IO.File.WriteAllText(resultPath, "CHECK_FAIL " + ex);
                Environment.Exit(1);
            }
        }

        /// <summary>
        /// 启动链路自检：按界面设置加载配置并启动代理，验证端口可连接后停止。
        /// 用于确认界面到核心服务的接线有效（不涉及界面渲染）。
        /// </summary>
        private static void RunStartCheck()
        {
            var resultPath = System.IO.Path.Combine(AppContext.BaseDirectory, "check-start-result.txt");
            var lines = new System.Collections.Generic.List<string>();
            try
            {
                AcceleratorHost.Load();
                lines.Add("MODE=" + AcceleratorHost.Options.Mode + " PORT=" + AcceleratorHost.Options.ProxyPort +
                          " RULES=" + AcceleratorHost.Rules.Count);
                lines.Add("CA_DIR=" + AcceleratorHost.CertificateDirectory);

                var ok = AcceleratorHost.StartAsync(true).GetAwaiter().GetResult();
                lines.Add("START=" + ok);
                if (ok)
                {
                    var port = AcceleratorHost.Options.ProxyPort;
                    var reachable = false;
                    try
                    {
                        using var client = new System.Net.Sockets.TcpClient();
                        var task = client.ConnectAsync("127.0.0.1", port);
                        reachable = task.Wait(TimeSpan.FromSeconds(5)) && client.Connected;
                    }
                    catch (Exception ex)
                    {
                        lines.Add("PROBE_ERROR=" + ex.Message);
                    }

                    lines.Add("LISTEN_127_0_0_1_" + port + "=" + reachable);
                    lines.Add("SYS_PROXY_AFTER_START=" + SteamTools.Accelerator.SystemProxyService.DescribeCurrent());
                    lines.Add("BACKUP_FILE_AFTER_START=" +
                              System.IO.File.Exists(System.IO.Path.Combine(AppContext.BaseDirectory, "system-proxy-backup.json")));
                }

                AcceleratorHost.Stop();
                lines.Add("STOPPED=true");
                lines.Add("RUNNING_AFTER_STOP=" + AcceleratorHost.IsRunning);
                lines.Add("SYS_PROXY_AFTER_STOP=" + SteamTools.Accelerator.SystemProxyService.DescribeCurrent());
                lines.Add("BACKUP_FILE_AFTER_STOP=" +
                          System.IO.File.Exists(System.IO.Path.Combine(AppContext.BaseDirectory, "system-proxy-backup.json")));

                System.IO.File.WriteAllLines(resultPath, lines);
                Environment.Exit(0);
            }
            catch (Exception ex)
            {
                lines.Add("CHECK_FAIL " + ex);
                System.IO.File.WriteAllLines(resultPath, lines);
                try { AcceleratorHost.Stop(); } catch { }
                Environment.Exit(1);
            }
        }

        /// <summary>
        /// 渲染自检：分别渲染「配置」与「已加速」两种界面状态为 PNG，用于核对运行态页面绑定是否正确。
        /// 结束时会停止代理并还原系统代理设置。
        /// </summary>
        private static void RunRenderCheck()
        {
            var dir = AppContext.BaseDirectory;
            var lines = new System.Collections.Generic.List<string>();
            try
            {
                BuildAvaloniaApp().SetupWithoutStarting();
                var window = new MainWindow();
                var page = window.Content as Avalonia.Controls.Control;

                lines.Add("RENDER_CONFIG=" + RenderToFile(page, System.IO.Path.Combine(dir, "render-config.png")));

                var ok = System.Application.Services.ProxyService.Current.StartAsync().GetAwaiter().GetResult();
                lines.Add("START=" + ok);

                System.Threading.Thread.Sleep(300);
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                lines.Add("RENDER_RUNNING=" + RenderToFile(page, System.IO.Path.Combine(dir, "render-running.png")));

                System.Application.Services.ProxyService.Current.Stop();
                lines.Add("STOPPED=true");
                System.IO.File.WriteAllLines(System.IO.Path.Combine(dir, "render-result.txt"), lines);
                Environment.Exit(0);
            }
            catch (Exception ex)
            {
                lines.Add("RENDER_FAIL " + ex);
                System.IO.File.WriteAllLines(System.IO.Path.Combine(dir, "render-result.txt"), lines);
                try { System.Application.Services.ProxyService.Current.Stop(); } catch { }
                Environment.Exit(1);
            }
        }

        private static bool RenderToFile(Avalonia.Controls.Control control, string path)
        {
            if (control == null) return false;
            const int width = 1000;
            const int height = 680;
            control.Measure(new Avalonia.Size(width, height));
            control.Arrange(new Avalonia.Rect(0, 0, width, height));

            using var bitmap = new Avalonia.Media.Imaging.RenderTargetBitmap(new Avalonia.PixelSize(width, height));
            bitmap.Render(control);
            bitmap.Save(path);
            return System.IO.File.Exists(path);
        }

        public static AppBuilder BuildAvaloniaApp()
            => AppBuilder.Configure<App>().UsePlatformDetect().LogToTrace();
    }
}
