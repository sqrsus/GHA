using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;

namespace SteamTools.Accelerator
{
    /// <summary>带标记的 hosts 管理：写入时替换标记块，退出时按标记恢复，不破坏用户原有条目。</summary>
    public sealed class HostsFileService
    {
        private const string BeginTag = "# SteamTools-Accelerator-BEGIN";
        private const string EndTag = "# SteamTools-Accelerator-END";

        private readonly string _hostsPath;

        public HostsFileService(string? hostsPath = null)
        {
            _hostsPath = string.IsNullOrWhiteSpace(hostsPath) ? DefaultHostsPath : hostsPath;
        }

        public static string DefaultHostsPath => RuntimeInformation.IsOSPlatform(OSPlatform.Windows)
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "drivers", "etc", "hosts")
            : "/etc/hosts";

        public string FilePath => _hostsPath;

        public bool ContainsManagedBlock()
        {
            if (!File.Exists(_hostsPath)) return false;
            var text = File.ReadAllText(_hostsPath);
            return text.Contains(BeginTag, StringComparison.Ordinal) && text.Contains(EndTag, StringComparison.Ordinal);
        }

        public bool UpdateHosts(IEnumerable<HostsEntry> entries)
        {
            try
            {
                var lines = File.ReadAllLines(_hostsPath).ToList();
                RemoveManagedBlock(lines);
                var block = new List<string> { BeginTag };
                block.AddRange(entries.Select(e => $"{e.Ip} {e.Host}"));
                block.Add(EndTag);
                lines.Add(string.Empty);
                lines.AddRange(block);
                File.WriteAllLines(_hostsPath, lines, Encoding.UTF8);
                return true;
            }
            catch (Exception ex)
            {
                Logger.Error($"写入 hosts 失败（{_hostsPath}）：{ex.Message}；可改用 system 模式或以管理员/root 运行。");
                return false;
            }
        }

        public bool RemoveHostsByTag()
        {
            if (!ContainsManagedBlock()) return true;
            try
            {
                var lines = File.ReadAllLines(_hostsPath).ToList();
                RemoveManagedBlock(lines);
                File.WriteAllLines(_hostsPath, lines, Encoding.UTF8);
                return true;
            }
            catch (Exception ex)
            {
                Logger.Error($"恢复 hosts 失败（{_hostsPath}）：{ex.Message}");
                return false;
            }
        }

        private static void RemoveManagedBlock(List<string> lines)
        {
            var begin = lines.FindIndex(x => x.Trim().Equals(BeginTag, StringComparison.Ordinal));
            if (begin < 0) return;
            var end = lines.FindIndex(begin, x => x.Trim().Equals(EndTag, StringComparison.Ordinal));
            if (end < 0) return;
            lines.RemoveRange(begin, end - begin + 1);
            while (begin < lines.Count && string.IsNullOrWhiteSpace(lines[begin])) lines.RemoveAt(begin);
        }
    }
}
