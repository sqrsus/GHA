using System;
using System.Linq;
using Avalonia;

namespace GHA.Gui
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

            if (args.Any(a => string.Equals(a, "--shot", StringComparison.OrdinalIgnoreCase)))
            {
                RunShotCheck();
                return;
            }

            // 便于核验与截图：--tab=0..3 指定「加速服务 / 加速日志 / 流量统计 / 网络检测」标签页。
            // 这里只记录参数，真正的赋值放到 App.OnFrameworkInitializationCompleted，
            // 因为视图模型构造函数里会启动 DispatcherTimer，必须等 Avalonia 平台初始化完成。
            StartupTab = GetIntArg(args, "--tab");
            Autostart = args.Any(a => string.Equals(a, "--autostart", StringComparison.OrdinalIgnoreCase));
            AutoProbe = args.Any(a => string.Equals(a, "--probe", StringComparison.OrdinalIgnoreCase));

            BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }

        /// <summary>启动时指定的标签页索引（0 加速服务、1 加速日志、2 流量统计、3 网络检测），null 表示默认。</summary>
        public static int? StartupTab { get; private set; }

        /// <summary>启动后自动开启加速（便于核验日志与流量数据）。</summary>
        public static bool Autostart { get; private set; }

        /// <summary>启动加速后自动触发一次「加速服务」连通性检测（便于核验运行态）。</summary>
        public static bool AutoProbe { get; private set; }

        private static int? GetIntArg(string[] args, string name)
        {
            var prefix = name + "=";
            foreach (var arg in args)
            {
                if (!arg.StartsWith(prefix, StringComparison.OrdinalIgnoreCase)) continue;
                if (int.TryParse(arg.Substring(prefix.Length), out var value)) return value;
            }

            return null;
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
                var window = new GHA.UI.Views.Windows.ProxySettingsWindow();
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

                var ok = AcceleratorHost.StartAsync().GetAwaiter().GetResult();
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
                    lines.Add("SYS_PROXY_AFTER_START=" + GHA.SystemProxyService.DescribeCurrent());
                    lines.Add("BACKUP_FILE_AFTER_START=" +
                              System.IO.File.Exists(System.IO.Path.Combine(AppContext.BaseDirectory, "system-proxy-backup.json")));
                }

                AcceleratorHost.Stop();
                lines.Add("STOPPED=true");
                lines.Add("RUNNING_AFTER_STOP=" + AcceleratorHost.IsRunning);
                lines.Add("SYS_PROXY_AFTER_STOP=" + GHA.SystemProxyService.DescribeCurrent());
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
        /// 界面截图自检（实机窗口）：真正显示窗口、等布局与样式完成后逐个页面/标签页截图。
        /// 与 --render 的离屏渲染相比，这里走完整的布局与渲染管线，字体度量与样式结果与用户所见一致。
        /// </summary>
        private static void RunShotCheck()
        {
            var dir = AppContext.BaseDirectory;
            var lines = new System.Collections.Generic.List<string>();
            var started = false;

            try
            {
                BuildAvaloniaApp().SetupWithoutStarting();

                var window = new MainWindow { Width = 1160, Height = 760 };
                window.Show();
                Pump(12);

                var root = window.Content as Avalonia.Controls.Control;
                var page = GHA.UI.ViewModels.CommunityProxyPageViewModel.Instance;

                page.ActiveTab = 0;
                Pump(8);
                lines.Add("tab-service=" +
                          ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-service.png")));

                page.ActiveTab = 1;
                Pump(8);
                lines.Add("tab-log=" +
                          ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-log.png")));

                page.ActiveTab = 2;
                Pump(8);
                lines.Add("tab-traffic=" +
                          ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-traffic.png")));

                page.ActiveTab = 3;
                Pump(8);
                lines.Add("tab-network=" +
                          ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-network.png")));

                started = GHA.UI.Services.ProxyService.Current.StartAsync().GetAwaiter().GetResult();
                lines.Add("START=" + started);
                if (started)
                {
                    Pump(12);
                    page.ActiveTab = 0;
                    Pump(8);
                    lines.Add("tab-service-running=" +
                              ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-service-running.png")));
                }

                System.IO.File.WriteAllLines(System.IO.Path.Combine(dir, "shot-result.txt"), lines);
            }
            catch (Exception ex)
            {
                lines.Add("SHOT_FAIL " + ex);
                System.IO.File.WriteAllLines(System.IO.Path.Combine(dir, "shot-result.txt"), lines);
            }
            finally
            {
                try { GHA.UI.Services.ProxyService.Current.Stop(); } catch { }
            }

            Environment.Exit(0);
        }

        private static bool ShotToFile(Avalonia.Controls.Control control, string path)
        {
            if (control == null) return false;

            var size = control.Bounds.Size;
            if (size.Width < 10 || size.Height < 10) size = new Avalonia.Size(1160, 700);

            using var bitmap = new Avalonia.Media.Imaging.RenderTargetBitmap(
                new Avalonia.PixelSize((int)size.Width, (int)size.Height));
            bitmap.Render(control);
            bitmap.Save(path);
            return System.IO.File.Exists(path);
        }

        private static void Pump(int times)
        {
            for (var i = 0; i < times; i++)
            {
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                System.Threading.Thread.Sleep(60);
            }
        }

        public static AppBuilder BuildAvaloniaApp()
            => AppBuilder.Configure<App>().UsePlatformDetect().LogToTrace();
    }
}
