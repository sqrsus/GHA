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

            if (args.Any(a => string.Equals(a, "--shot", StringComparison.OrdinalIgnoreCase)))
            {
                RunShotCheck();
                return;
            }

            // 便于核验与截图：--page=0|1 指定启动页面，--tab=0..3 指定「加速」页的标签页。
            // 这里只记录参数，真正的赋值放到 App.OnFrameworkInitializationCompleted，
            // 因为视图模型构造函数里会启动 DispatcherTimer，必须等 Avalonia 平台初始化完成。
            StartupPage = GetIntArg(args, "--page");
            StartupTab = GetIntArg(args, "--tab");
            Autostart = args.Any(a => string.Equals(a, "--autostart", StringComparison.OrdinalIgnoreCase));

            BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }

        /// <summary>启动时指定的页面索引（0 网络加速、1 加速），null 表示默认。</summary>
        public static int? StartupPage { get; private set; }

        /// <summary>启动时指定的「加速」页标签索引，null 表示默认。</summary>
        public static int? StartupTab { get; private set; }

        /// <summary>启动后自动开启加速（便于核验日志与流量数据）。</summary>
        public static bool Autostart { get; private set; }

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
                var shell = System.Application.UI.ViewModels.MainWindowViewModel.Current;
                var accelerate = System.Application.UI.ViewModels.AcceleratePageViewModel.Instance;

                shell.PageIndex = 0;
                Pump(8);
                lines.Add("page-network=" + ShotToFile(root, System.IO.Path.Combine(dir, "shot-page-network.png")));

                shell.PageIndex = 1;
                Pump(8);
                var names = new[] { "log", "traffic", "network", "service" };
                for (var i = 0; i < names.Length; i++)
                {
                    accelerate.ActiveTab = i;
                    Pump(8);
                    lines.Add($"tab-{names[i]}=" +
                              ShotToFile(root, System.IO.Path.Combine(dir, $"shot-tab-{i}-{names[i]}.png")));
                }

                started = System.Application.Services.ProxyService.Current.StartAsync().GetAwaiter().GetResult();
                lines.Add("START=" + started);
                if (started)
                {
                    TryGenerateTraffic();
                    Pump(12);

                    accelerate.ActiveTab = 0;
                    Pump(8);
                    lines.Add("tab-log-running=" +
                              ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-0-log-running.png")));

                    accelerate.ActiveTab = 1;
                    Pump(8);
                    lines.Add("tab-traffic-running=" +
                              ShotToFile(root, System.IO.Path.Combine(dir, "shot-tab-1-traffic-running.png")));

                    shell.PageIndex = 0;
                    Pump(8);
                    lines.Add("page-network-running=" +
                              ShotToFile(root, System.IO.Path.Combine(dir, "shot-page-network-running.png")));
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
                try { System.Application.Services.ProxyService.Current.Stop(); } catch { }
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
        private static void RunRenderCheck()
        {
            var dir = AppContext.BaseDirectory;
            var lines = new System.Collections.Generic.List<string>();
            try
            {
                BuildAvaloniaApp().SetupWithoutStarting();
                var window = new MainWindow();
                var root = window.Content as Avalonia.Controls.Control;
                var shell = System.Application.UI.ViewModels.MainWindowViewModel.Current;
                var accelerate = System.Application.UI.ViewModels.AcceleratePageViewModel.Instance;

                // 1) 网络加速页（未启动）
                shell.PageIndex = 0;
                Pump();
                lines.Add("PAGE_NETWORK=" + RenderToFile(root, System.IO.Path.Combine(dir, "render-page-network.png")));

                // 2) 加速页四个标签页（未启动）
                shell.PageIndex = 1;
                Pump();

                // 先把布局跑一遍，再读取页面实际尺寸，便于定位「页面渲染为空白」这类问题
                root.InvalidateMeasure();
                root.InvalidateArrange();
                root.Measure(new Avalonia.Size(1160, 760));
                root.Arrange(new Avalonia.Rect(0, 0, 1160, 760));
                var accPage = Avalonia.VisualTree.VisualExtensions.GetVisualDescendants(root)
                    .OfType<System.Application.UI.Views.Pages.AcceleratePage>()
                    .FirstOrDefault();
                var accGrid = accPage?.Content as Avalonia.Controls.Control;
                lines.Add("ACC_PAGE=" +
                          (accPage == null
                              ? "null"
                              : $"{accPage.Bounds.Width}x{accPage.Bounds.Height} visible={accPage.IsVisible} " +
                                $"desired={accPage.DesiredSize.Width}x{accPage.DesiredSize.Height} " +
                                $"content={(accGrid == null ? "null" : accGrid.GetType().Name + " " + accGrid.Bounds.Width + "x" + accGrid.Bounds.Height + " desired=" + accGrid.DesiredSize.Width + "x" + accGrid.DesiredSize.Height)}"));
                var accGrid2 = accGrid as Avalonia.Controls.Grid;
                if (accGrid2 != null)
                {
                    var parentControl = accPage.Parent as Avalonia.Controls.Control;
                    lines.Add($"SHELL isAcc={shell.IsAcceleratePage} isNet={shell.IsNetworkPage} index={shell.PageIndex}");
                    lines.Add($"ROOT bounds={root.Bounds} panelVisible={parentControl?.IsVisible} panelBounds={parentControl?.Bounds} " +
                              $"panelDesired={parentControl?.DesiredSize}");
                    lines.Add($"ACC_GRID children={accGrid2.Children.Count} rows={accGrid2.RowDefinitions.Count}");
                    foreach (var child in accGrid2.Children)
                    {
                        var c = child as Avalonia.Controls.Control;
                        if (c != null) lines.Add($"  child={c.GetType().Name} visible={c.IsVisible} bounds={c.Bounds} desired={c.DesiredSize}");
                    }
                }

                var tabNames = new[] { "log", "traffic", "network", "service" };
                for (var i = 0; i < tabNames.Length; i++)
                {
                    accelerate.ActiveTab = i;
                    Pump();
                    lines.Add($"TAB_{tabNames[i]}=" +
                              RenderToFile(root, System.IO.Path.Combine(dir, $"render-tab-{i}-{tabNames[i]}.png")));
                }

                // 3) 启动加速，制造一次明文请求，再渲染日志与流量页
                var ok = System.Application.Services.ProxyService.Current.StartAsync().GetAwaiter().GetResult();
                lines.Add("START=" + ok);
                if (ok)
                {
                    TryGenerateTraffic();
                    Pump();

                    accelerate.ActiveTab = 0;
                    Pump();
                    lines.Add("TAB_RUNNING_log=" +
                              RenderToFile(root, System.IO.Path.Combine(dir, "render-tab-0-log-running.png")));

                    accelerate.ActiveTab = 1;
                    Pump();
                    lines.Add("TAB_RUNNING_traffic=" +
                              RenderToFile(root, System.IO.Path.Combine(dir, "render-tab-1-traffic-running.png")));

                    accelerate.ActiveTab = 3;
                    Pump();
                    lines.Add("TAB_RUNNING_service=" +
                              RenderToFile(root, System.IO.Path.Combine(dir, "render-tab-3-service-running.png")));

                    shell.PageIndex = 0;
                    Pump();
                    lines.Add("PAGE_NETWORK_RUNNING=" +
                              RenderToFile(root, System.IO.Path.Combine(dir, "render-page-network-running.png")));
                }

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

        /// <summary>借助系统代理发一次明文 HTTP 请求，让流量与日志页有真实数据可渲染。</summary>
        private static void TryGenerateTraffic()
        {
            try
            {
                var port = SteamTools.Accelerator.Gui.AcceleratorHost.Options.ProxyPort;
                var handler = new System.Net.Http.HttpClientHandler
                {
                    Proxy = new System.Net.WebProxy($"http://127.0.0.1:{port}"),
                    UseProxy = true
                };
                using var client = new System.Net.Http.HttpClient(handler) { Timeout = TimeSpan.FromSeconds(8) };
                var response = client.GetAsync("http://example.com/").GetAwaiter().GetResult();
                Console.WriteLine("TRAFFIC_PROBE=" + (int)response.StatusCode);
            }
            catch (Exception ex)
            {
                Console.WriteLine("TRAFFIC_PROBE_FAIL=" + ex.Message);
            }
        }

        /// <summary>让绑定与布局把挂起的变更处理完，保证截图反映最新状态。</summary>
        private static void Pump()
        {
            for (var i = 0; i < 3; i++)
            {
                Avalonia.Threading.Dispatcher.UIThread.RunJobs();
                System.Threading.Thread.Sleep(60);
            }
        }

        private static bool RenderToFile(Avalonia.Controls.Control control, string path)
        {
            if (control == null) return false;
            const int width = 1160;
            const int height = 760;

            // 离屏渲染没有布局管理器驱动，IsVisible 变化后需要显式让整棵树的布局失效，
            // 否则刚切换显示的页面会沿用「不可见时」的 0 尺寸缓存。
            foreach (var control2 in Avalonia.VisualTree.VisualExtensions.GetSelfAndVisualDescendants(control)
                         .OfType<Avalonia.Controls.Control>())
            {
                control2.InvalidateMeasure();
                control2.InvalidateArrange();
            }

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
