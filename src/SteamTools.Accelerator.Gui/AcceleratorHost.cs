using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading.Tasks;
using SteamTools.Accelerator;
using System.Application.Settings;

namespace SteamTools.Accelerator.Gui
{
    /// <summary>
    /// 界面与核心加速服务之间的桥接层。
    /// 职责：读取本地 appsettings.json / rules.json / scripts，把界面设置映射为
    /// AcceleratorOptions，负责 AcceleratorService 的创建、启停与证书、hosts 操作。
    /// </summary>
    public static class AcceleratorHost
    {
        private static readonly object Sync = new object();
        private static readonly JsonSerializerOptions JsonOptions = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            ReadCommentHandling = JsonCommentHandling.Skip,
            AllowTrailingCommas = true,
            WriteIndented = true
        };

        private static AcceleratorService _service;

        public static string BaseDirectory => AppContext.BaseDirectory;

        public static string SettingsPath => Path.Combine(BaseDirectory, "appsettings.json");

        public static string RulesPath => Path.Combine(BaseDirectory, "rules.json");

        public static string GroupsPath => Path.Combine(BaseDirectory, "groups.json");

        public static string ScriptsDirectory => Path.Combine(BaseDirectory, "scripts");

        public static AcceleratorOptions Options { get; private set; } = new AcceleratorOptions();

        public static List<AccelerationRule> Rules { get; private set; } = new List<AccelerationRule>();

        /// <summary>分组元数据（名称、徽标、排序），替代原项目云端下发的 AccelerateProjectGroupDTO。</summary>
        public static List<AcceleratorGroup> Groups { get; private set; } = new List<AcceleratorGroup>();

        public static bool IsRunning => _service != null && _service.ProxyRunning;

        /// <summary>读取当前代理实例的流量快照；未启动时返回 false。</summary>
        public static bool TryGetTraffic(out TrafficSnapshot snapshot)
        {
            var service = _service;
            if (service == null)
            {
                snapshot = default;
                return false;
            }

            snapshot = service.Traffic.Snapshot();
            return true;
        }

        /// <summary>从磁盘加载配置与规则；失败时回退到内置默认值。</summary>
        public static void Load()
        {
            try
            {
                if (File.Exists(SettingsPath))
                {
                    var json = File.ReadAllText(SettingsPath);
                    var loaded = JsonSerializer.Deserialize<AcceleratorOptions>(json, JsonOptions);
                    if (loaded != null) Options = loaded;
                }
            }
            catch (Exception ex)
            {
                Logger.Warn("读取 appsettings.json 失败，使用默认配置：" + ex.Message);
            }

            try
            {
                if (File.Exists(RulesPath))
                {
                    var json = File.ReadAllText(RulesPath);
                    var loaded = JsonSerializer.Deserialize<List<AccelerationRule>>(json, JsonOptions);
                    if (loaded != null) Rules = loaded;
                }
            }
            catch (Exception ex)
            {
                Logger.Warn("读取 rules.json 失败：" + ex.Message);
            }

            try
            {
                if (File.Exists(GroupsPath))
                {
                    var json = File.ReadAllText(GroupsPath);
                    var loaded = JsonSerializer.Deserialize<List<AcceleratorGroup>>(json, JsonOptions);
                    if (loaded != null) Groups = loaded;
                }
            }
            catch (Exception ex)
            {
                Logger.Warn("读取 groups.json 失败：" + ex.Message);
            }

            ApplyOptionsToUi();
        }

        /// <summary>把已加载的配置回填到界面设置项。</summary>
        public static void ApplyOptionsToUi()
        {
            ProxySettings.EnableWindowsProxy.Value = !Options.IsHostsMode;
            ProxySettings.SystemProxyIp.Value = Options.ProxyIp;
            ProxySettings.ProxyMasterDns.Value = Options.DnsServer ?? "";
            ProxySettings.Socks5ProxyEnable.Value = Options.EnableSocks5;
            ProxySettings.Socks5ProxyPortId.Value = Options.Socks5Port;
            ProxySettings.TwoLevelAgentEnable.Value = Options.EnableUpstream;
            ProxySettings.TwoLevelAgentIp.Value = Options.UpstreamHost;
            ProxySettings.TwoLevelAgentPortId.Value = Options.UpstreamPort;
            ProxySettings.TwoLevelAgentUserName.Value = Options.UpstreamUser;
            ProxySettings.TwoLevelAgentPassword.Value = Options.UpstreamPassword;
            ProxySettings.OnlyEnableProxyScript.Value = Options.EnableScript;
            ProxySettings.DecryptHttps.Value = Options.DecryptHttps;
            ProxySettings.TwoLevelAgentProxyType.Value = ParseUpstreamTypeIndex(Options.UpstreamType);
        }

        /// <summary>把界面设置写回配置对象。</summary>
        public static void ApplyUiToOptions(bool enableScript)
        {
            Options.Mode = ProxySettings.EnableWindowsProxy.Value ? "system" : "hosts";
            if (!string.IsNullOrWhiteSpace(ProxySettings.SystemProxyIp.Value))
                Options.ProxyIp = ProxySettings.SystemProxyIp.Value.Trim();

            var dns = ProxySettings.ProxyMasterDns.Value;
            Options.DnsServer = string.IsNullOrWhiteSpace(dns) ? null : dns.Trim();

            Options.EnableSocks5 = ProxySettings.Socks5ProxyEnable.Value;
            Options.Socks5Port = (int)ProxySettings.Socks5ProxyPortId.Value;
            Options.EnableUpstream = ProxySettings.TwoLevelAgentEnable.Value;
            Options.UpstreamType = UpstreamTypes[Math.Max(0, Math.Min(UpstreamTypes.Length - 1,
                ProxySettings.TwoLevelAgentProxyType.Value))];
            Options.UpstreamHost = ProxySettings.TwoLevelAgentIp.Value ?? "";
            Options.UpstreamPort = (int)ProxySettings.TwoLevelAgentPortId.Value;
            Options.UpstreamUser = ProxySettings.TwoLevelAgentUserName.Value ?? "";
            Options.UpstreamPassword = ProxySettings.TwoLevelAgentPassword.Value ?? "";
            Options.EnableScript = enableScript;
            Options.DecryptHttps = ProxySettings.DecryptHttps.Value;
        }

        public static readonly string[] UpstreamTypes = { "Socks5", "Http", "Https" };

        private static int ParseUpstreamTypeIndex(string type)
        {
            var index = Array.FindIndex(UpstreamTypes, t => string.Equals(t, type, StringComparison.OrdinalIgnoreCase));
            return index < 0 ? 0 : index;
        }

        public static void SaveSettings()
        {
            try
            {
                File.WriteAllText(SettingsPath, JsonSerializer.Serialize(Options, JsonOptions));
            }
            catch (Exception ex)
            {
                Logger.Warn("保存 appsettings.json 失败：" + ex.Message);
            }
        }

        /// <summary>按当前界面设置启动加速，返回是否成功。</summary>
        public static async Task<bool> StartAsync(bool enableScript)
        {
            lock (Sync)
            {
                if (IsRunning) return true;
            }

            ApplyUiToOptions(enableScript);
            SaveSettings();

            IReadOnlyCollection<ScriptRule> scripts = enableScript
                ? ScriptManager.Load(ScriptsDirectory)
                : Array.Empty<ScriptRule>();

            var service = new AcceleratorService(Options, Rules, scripts);
            if (!await service.StartAsync())
            {
                service.Dispose();
                return false;
            }

            lock (Sync) _service = service;
            return true;
        }

        public static void Stop()
        {
            AcceleratorService service;
            lock (Sync)
            {
                service = _service;
                _service = null;
            }

            if (service == null) return;
            service.Stop();
            service.Dispose();
        }

        // ---------- 证书 ----------

        public static string CertificateDirectory => Path.Combine(BaseDirectory, "certs");

        private static AcceleratorService CreateCertificateService() => new AcceleratorService(Options, Rules, Array.Empty<ScriptRule>());

        public static bool EnsureCertificate()
        {
            using var service = CreateCertificateService();
            return service.EnsureCertificate();
        }

        public static bool DeleteCertificate()
        {
            using var service = CreateCertificateService();
            return service.DeleteCertificate();
        }

        // ---------- hosts ----------

        private static HostsFileService HostsService => new HostsFileService(Options.HostsFile);

        public static string HostsFilePath => HostsService.FilePath;

        public static bool ResetHosts() => HostsService.RemoveHostsByTag();

        public static void OpenPath(string path)
        {
            try
            {
                if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
                    Process.Start(new ProcessStartInfo("explorer.exe", path) { UseShellExecute = true });
                else if (RuntimeInformation.IsOSPlatform(OSPlatform.OSX))
                    Process.Start("open", path);
                else
                    Process.Start("xdg-open", path);
            }
            catch (Exception ex)
            {
                Logger.Warn("打开路径失败：" + ex.Message);
            }
        }

        public static void OpenFile(string path)
        {
            try
            {
                if (!File.Exists(path))
                {
                    Logger.Warn("文件不存在：" + path);
                    return;
                }

                if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
                    Process.Start(new ProcessStartInfo("notepad.exe", "\"" + path + "\"") { UseShellExecute = true });
                else if (RuntimeInformation.IsOSPlatform(OSPlatform.OSX))
                    Process.Start("open", "-t \"" + path + "\"");
                else
                    Process.Start("xdg-open", path);
            }
            catch (Exception ex)
            {
                Logger.Warn("打开文件失败：" + ex.Message);
            }
        }

        public static string EnsureDirectory(string path)
        {
            Directory.CreateDirectory(path);
            return path;
        }
    }
}
