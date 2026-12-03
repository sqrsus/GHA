using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.Win32;

namespace GHA
{
    /// <summary>
    /// Windows 系统代理（Internet 选项 → 局域网设置）的读写与还原。
    ///
    /// 与 Titanium 自带 <c>SystemProxyManager</c> 的关键差异：这里写入单值格式
    /// <c>127.0.0.1:26501</c>，而不是 <c>http=127.0.0.1:26501;https=...;ftp=...</c>。
    /// 多协议串是 WinINET 支持的合法格式，但 Windows 10/11 的「手动设置代理」
    /// 界面只解析单值格式：遇到多协议串会把整串塞进地址栏、端口留空，
    /// 用户点击「保存」即丢失端口，导致代理失效。
    /// </summary>
    public sealed class SystemProxyService
    {
        private const string RegPath = @"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

        // WinINET 通知常量：设置变更 + 刷新，缺一不可，否则已运行的程序仍用旧代理。
        private const int InternetOptionRefresh = 37;
        private const int InternetOptionSettingsChanged = 39;

        [DllImport("wininet.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool InternetSetOption(IntPtr hInternet, int dwOption, IntPtr lpBuffer, int dwBufferLength);

        private readonly string _backupPath;

        public SystemProxyService(string backupDirectory)
        {
            _backupPath = Path.Combine(backupDirectory, "system-proxy-backup.json");

            // 进程正常退出（含 Ctrl+C、关闭窗口）时兜底还原，避免异常路径把用户代理留在 26501。
            if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
            {
                AppDomain.CurrentDomain.ProcessExit += (_, _) =>
                {
                    try
                    {
                        if (HasBackup) Restore();
                    }
                    catch
                    {
                        // 退出路径不再抛出，避免影响进程终止。
                    }
                };
            }
        }

        /// <summary>改动前的原始设置，用于还原。</summary>
        public sealed class Snapshot
        {
            public int? ProxyEnable { get; set; }
            public string? ProxyServer { get; set; }
            public string? ProxyOverride { get; set; }
            public string? AutoConfigUrl { get; set; }
            public long SavedAtUnix { get; set; }
        }

        /// <summary>当前系统代理是否已由本程序接管（存在备份文件即视为接管）。</summary>
        public bool HasBackup => File.Exists(_backupPath);

        /// <summary>把系统代理设置为 <paramref name="host"/>:<paramref name="port"/>，并保存原值。</summary>
        public bool Apply(string host, int port)
        {
            if (!RuntimeInformation.IsOSPlatform(OSPlatform.Windows)) return false;

            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(RegPath, writable: true);
                if (key == null)
                {
                    Logger.Warn("无法打开 Internet Settings 注册表项，系统代理未设置。");
                    return false;
                }

                // 已有备份说明上次未正常还原；此时保留更早的原始值，
                // 避免把本程序写入的值当成「原始值」而无法回退。
                if (!File.Exists(_backupPath)) SaveSnapshot(key);

                key.SetValue("ProxyEnable", 1, RegistryValueKind.DWord);
                key.SetValue("ProxyServer", $"{host}:{port}", RegistryValueKind.String);

                // 保留用户原有的绕过列表（如其他软件写入的例外域名），只补本地回环；
                // 同时剔除 "*"——它表示所有主机都绕过代理，会让本次设置静默失效，
                // 表现为"加速已开启但浏览器仍在直连"。
                var bypass = NormalizeBypass(key.GetValue("ProxyOverride") as string);
                key.SetValue("ProxyOverride", bypass, RegistryValueKind.String);

                // PAC 脚本优先级高于手动代理，不清掉会完全覆盖本次设置（原值已备份）。
                key.DeleteValue("AutoConfigURL", throwOnMissingValue: false);

                Refresh();
                Logger.Info($"系统代理已设置为 {host}:{port}（单值格式）。");
                return true;
            }
            catch (Exception ex)
            {
                Logger.Error("设置系统代理失败：" + ex.Message);
                return false;
            }
        }

        /// <summary>还原为首次接管前的设置。</summary>
        public void Restore()
        {
            if (!RuntimeInformation.IsOSPlatform(OSPlatform.Windows)) return;

            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(RegPath, writable: true);
                if (key == null) return;

                Snapshot? snapshot = null;
                if (File.Exists(_backupPath))
                {
                    try
                    {
                        snapshot = JsonSerializer.Deserialize<Snapshot>(File.ReadAllText(_backupPath));
                    }
                    catch (Exception ex)
                    {
                        Logger.Warn("读取系统代理备份失败，将直接关闭代理：" + ex.Message);
                    }
                }

                if (snapshot != null)
                {
                    if (snapshot.ProxyEnable.HasValue)
                        key.SetValue("ProxyEnable", snapshot.ProxyEnable.Value, RegistryValueKind.DWord);
                    else
                        key.DeleteValue("ProxyEnable", throwOnMissingValue: false);

                    if (snapshot.ProxyServer == null)
                        key.DeleteValue("ProxyServer", throwOnMissingValue: false);
                    else
                        key.SetValue("ProxyServer", snapshot.ProxyServer, RegistryValueKind.String);

                    if (snapshot.ProxyOverride == null)
                        key.DeleteValue("ProxyOverride", throwOnMissingValue: false);
                    else
                        key.SetValue("ProxyOverride", snapshot.ProxyOverride, RegistryValueKind.String);

                    if (!string.IsNullOrEmpty(snapshot.AutoConfigUrl))
                        key.SetValue("AutoConfigURL", snapshot.AutoConfigUrl, RegistryValueKind.String);
                }
                else
                {
                    key.SetValue("ProxyEnable", 0, RegistryValueKind.DWord);
                    key.SetValue("ProxyServer", string.Empty, RegistryValueKind.String);
                }

                Refresh();
                File.Delete(_backupPath);
                Logger.Info("系统代理已还原为启动前的设置。");
            }
            catch (Exception ex)
            {
                Logger.Error("还原系统代理失败：" + ex.Message);
            }
        }

        /// <summary>读取当前系统代理串，供界面显示与排查。</summary>
        public static string? ReadCurrentProxyServer()
        {
            if (!RuntimeInformation.IsOSPlatform(OSPlatform.Windows)) return null;
            using var key = Registry.CurrentUser.OpenSubKey(RegPath, writable: false);
            return key?.GetValue("ProxyServer") as string;
        }

        /// <summary>输出当前系统代理四项关键值，用于自检日志与故障排查。</summary>
        public static string DescribeCurrent()
        {
            if (!RuntimeInformation.IsOSPlatform(OSPlatform.Windows)) return "not-windows";
            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(RegPath, writable: false);
                if (key == null) return "no-key";

                string Read(string name) => key.GetValue(name)?.ToString() ?? "<null>";
                return $"enable={Read("ProxyEnable")};server={Read("ProxyServer")};override={Read("ProxyOverride")};pac={Read("AutoConfigURL")}";
            }
            catch (Exception ex)
            {
                return "read-error:" + ex.Message;
            }
        }

        /// <summary>
        /// 规范化绕过列表：剔除 "*"（代表全部绕过，会让代理设置静默失效）、去空项、去重，
        /// 并保证本地回环始终在列表内。
        /// </summary>
        private static string NormalizeBypass(string? current)
        {
            var items = new List<string> { "localhost", "127.*", "<local>" };

            if (!string.IsNullOrWhiteSpace(current))
            {
                foreach (var raw in current.Split(';', StringSplitOptions.RemoveEmptyEntries))
                {
                    var item = raw.Trim();
                    if (item.Length == 0) continue;
                    if (item == "*") continue;
                    if (items.Exists(x => string.Equals(x, item, StringComparison.OrdinalIgnoreCase))) continue;
                    items.Add(item);
                }
            }

            return string.Join(";", items);
        }

        private void SaveSnapshot(RegistryKey key)
        {
            try
            {
                var snapshot = new Snapshot
                {
                    ProxyEnable = key.GetValue("ProxyEnable") is int enable ? enable : null,
                    ProxyServer = key.GetValue("ProxyServer") as string,
                    ProxyOverride = key.GetValue("ProxyOverride") as string,
                    AutoConfigUrl = key.GetValue("AutoConfigURL") as string,
                    SavedAtUnix = DateTimeOffset.Now.ToUnixTimeSeconds(),
                };

                File.WriteAllText(_backupPath, JsonSerializer.Serialize(snapshot,
                    new JsonSerializerOptions { WriteIndented = true }));
            }
            catch (Exception ex)
            {
                Logger.Warn("保存系统代理原始设置失败：" + ex.Message);
            }
        }

        private static void Refresh()
        {
            InternetSetOption(IntPtr.Zero, InternetOptionSettingsChanged, IntPtr.Zero, 0);
            InternetSetOption(IntPtr.Zero, InternetOptionRefresh, IntPtr.Zero, 0);
        }
    }
}
