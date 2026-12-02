using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;

namespace SteamTools.Accelerator
{
    public static class Program
    {
        private static readonly JsonSerializerOptions JsonOptions = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            ReadCommentHandling = JsonCommentHandling.Skip,
            AllowTrailingCommas = true
        };

        public static async Task<int> Main(string[] args)
        {
            if (args.Length > 0 && (args[0] == "--help" || args[0] == "-h" || args[0] == "help"))
            {
                PrintUsage();
                return 0;
            }

            var command = args.Length > 0 && !args[0].StartsWith("--", StringComparison.Ordinal) ? args[0] : "run";
            ParseOptions(args, out var configPath);
            var baseDir = Path.GetDirectoryName(Path.GetFullPath(configPath)) ?? AppContext.BaseDirectory;

            if (!File.Exists(configPath))
            {
                Logger.Error($"配置文件不存在：{configPath}");
                return 2;
            }

            AcceleratorOptions options;
            try
            {
                options = JsonSerializer.Deserialize<AcceleratorOptions>(File.ReadAllText(configPath), JsonOptions)
                          ?? throw new InvalidDataException("配置文件内容为空。");
                ApplyArguments(options, args);
            }
            catch (Exception ex)
            {
                Logger.Error($"读取配置失败：{ex.Message}");
                return 2;
            }

            var rulesPath = Resolve(baseDir, options.RulesFile);
            var scriptsPath = Resolve(baseDir, options.ScriptsDirectory);

            IReadOnlyCollection<AccelerationRule> rules;
            try
            {
                rules = JsonSerializer.Deserialize<List<AccelerationRule>>(File.ReadAllText(rulesPath), JsonOptions)
                        ?? new List<AccelerationRule>();
            }
            catch (Exception ex)
            {
                Logger.Error($"读取规则失败（{rulesPath}）：{ex.Message}");
                return 2;
            }

            var scripts = ScriptManager.Load(scriptsPath);
            var enabledRules = rules.Where(r => r.Enable).ToArray();

            if (command == "check")
            {
                Logger.Info($"配置校验通过：模式={options.Mode}，代理={options.ProxyIp}:{options.ProxyPort}，" +
                            $"规则={rules.Count}（启用 {enabledRules.Length}），脚本={scripts.Count}。");
                foreach (var rule in enabledRules)
                {
                    var target = !string.IsNullOrWhiteSpace(rule.ForwardDomainIP)
                        ? rule.ForwardDomainIP
                        : rule.ForwardDomainName;
                    Logger.Info($"  - {rule.Name}: {string.Join(", ", rule.DomainNames)} -> {target}");
                }
                foreach (var script in scripts)
                    Logger.Info($"  - 脚本 {script.Name} ({script.JsPathUrl}) 匹配 {script.MatchDomainNames.Count} 条");
                return 0;
            }

            if (command != "run")
            {
                Logger.Error($"未知命令：{command}");
                PrintUsage();
                return 2;
            }

            using var service = new AcceleratorService(options, rules, scripts);
            using var cts = new CancellationTokenSource();

            Console.CancelKeyPress += (_, e) =>
            {
                e.Cancel = true;
                cts.Cancel();
            };
            AppDomain.CurrentDomain.ProcessExit += (_, _) => service.Stop();

            if (!await service.StartAsync()) return 1;

            Logger.Info("按 Ctrl+C 退出；退出时将恢复 hosts 与系统代理。");
            try
            {
                await Task.Delay(Timeout.Infinite, cts.Token);
            }
            catch (TaskCanceledException)
            {
                // 正常退出
            }

            service.Stop();
            return 0;
        }

        private static void ParseOptions(string[] args, out string configPath)
        {
            configPath = Path.Combine(AppContext.BaseDirectory, "appsettings.json");
            for (var i = 0; i < args.Length; i++)
            {
                if (args[i] == "--config" && i + 1 < args.Length) configPath = args[++i];
            }
            configPath = Path.GetFullPath(configPath);
        }

        private static void ApplyArguments(AcceleratorOptions options, string[] args)
        {
            for (var i = 0; i < args.Length; i++)
            {
                switch (args[i])
                {
                    case "--mode":
                        if (i + 1 < args.Length) options.Mode = args[++i];
                        break;
                    case "--port":
                        if (i + 1 < args.Length && int.TryParse(args[++i], out var port)) options.ProxyPort = port;
                        break;
                    case "--rules":
                        if (i + 1 < args.Length) options.RulesFile = args[++i];
                        break;
                    case "--scripts":
                        if (i + 1 < args.Length) options.ScriptsDirectory = args[++i];
                        break;
                    case "--no-hosts":
                        options.ManageHosts = false;
                        break;
                }
            }
        }

        private static string Resolve(string baseDir, string path)
        {
            return Path.IsPathRooted(path) ? path : Path.Combine(baseDir, path);
        }

        private static void PrintUsage()
        {
            Console.WriteLine("SteamTools 网络加速器（独立版）");
            Console.WriteLine();
            Console.WriteLine("用法：");
            Console.WriteLine("  SteamTools.Accelerator [run|check] [--config <path>] [--mode system|hosts]");
            Console.WriteLine("                         [--port <n>] [--rules <path>] [--scripts <dir>] [--no-hosts]");
            Console.WriteLine();
            Console.WriteLine("  run   ：启动代理并驻留，Ctrl+C 退出（默认命令）");
            Console.WriteLine("  check ：仅校验配置、规则与脚本，不启动代理");
        }
    }
}
