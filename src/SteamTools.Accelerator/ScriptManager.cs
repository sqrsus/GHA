using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;

namespace SteamTools.Accelerator
{
    /// <summary>本地 Userscript 加载器，替代原项目依赖云服务的脚本管理链路。</summary>
    public static class ScriptManager
    {
        private const string DescRegex = @"(?<={0})[\s\S]*?(?=\n)";

        public static IReadOnlyCollection<ScriptRule> Load(string? directory)
        {
            if (string.IsNullOrWhiteSpace(directory) || !Directory.Exists(directory))
            {
                Logger.Warn($"脚本目录不存在：{directory}，已跳过脚本注入。");
                return Array.Empty<ScriptRule>();
            }

            var result = new List<ScriptRule>();
            foreach (var file in Directory.GetFiles(directory, "*.js", SearchOption.AllDirectories))
            {
                if (TryParse(file, out var script)) result.Add(script!);
            }
            return result;
        }

        public static bool TryParse(string path, out ScriptRule? script)
        {
            script = null;
            var content = File.ReadAllText(path);
            var start = content.IndexOf("==UserScript==", StringComparison.Ordinal);
            var end = content.IndexOf("==/UserScript==", StringComparison.Ordinal);
            if (start < 0 || end <= start)
            {
                Logger.Warn($"脚本缺少 Userscript 头：{path}");
                return false;
            }

            var header = content.Substring(start + "==UserScript==".Length, end - start - "==UserScript==".Length);
            var body = content.Substring(end + "==/UserScript==".Length);

            script = new ScriptRule
            {
                Name = Value(header, "@name"),
                Version = Value(header, "@version"),
                Description = Value(header, "@description"),
                MatchDomainNames = Values(header, "@match").Count > 0 ? Values(header, "@match") : Values(header, "@include"),
                ExcludeDomainNames = Values(header, "@exclude"),
                Require = Values(header, "@require"),
                JsPathUrl = "/" + Uri.EscapeDataString(Path.GetFileNameWithoutExtension(path)) + ".js",
                Content = body.Replace("</script>", "<\\/script>").Trim()
            };
            return true;
        }

        private static string Value(string header, string key)
        {
            var match = Regex.Match(header, string.Format(DescRegex, Regex.Escape(key)), RegexOptions.IgnoreCase);
            return match.Success ? match.Value.Trim() : "";
        }

        private static List<string> Values(string header, string key)
        {
            return Regex.Matches(header, string.Format(DescRegex, Regex.Escape(key)), RegexOptions.IgnoreCase)
                .Cast<Match>()
                .Where(x => x.Success)
                .Select(x => x.Value.Trim())
                .Where(x => x.Length > 0)
                .ToList();
        }
    }

    /// <summary>与原项目 StringExtensions.IsWildcard 等价的完整匹配。</summary>
    public static class RuleMatcher
    {
        public static bool IsWildcard(string input, string pattern)
        {
            if (string.IsNullOrEmpty(pattern)) return false;
            var regex = "^" + Regex.Escape(pattern).Replace("\\*", ".*").Replace("\\?", ".") + "$";
            return Regex.IsMatch(input, regex, RegexOptions.Compiled | RegexOptions.IgnoreCase);
        }

        /// <summary>兼容原项目 Contains 语义：无通配符时按子串匹配。</summary>
        public static bool MatchesUrl(string url, string pattern)
        {
            if (pattern.Contains('*') || pattern.Contains('?')) return IsWildcard(url, pattern);
            return url.IndexOf(pattern, StringComparison.OrdinalIgnoreCase) >= 0;
        }
    }
}
