using System;
using System.Collections.Generic;
using System.Text.RegularExpressions;

namespace GHA
{
    /// <summary>
    /// 规则匹配。原实现对所有 pattern 一律做 URL 子串匹配，会让 "github.com"
    /// 命中 "github.com.attacker.test" 这类构造域名，也无法让更具体的子域规则优先。
    /// 这里区分两种语义：
    ///   · pattern 含通配符或路径（如 *.example.com、www.google.com/recaptcha）→ 保持 URL 匹配；
    ///   · 纯主机名 → 精确相等或以 ".pattern" 结尾。
    /// </summary>
    public static class RuleMatcher
    {
        public static bool IsWildcard(string input, string pattern)
        {
            if (string.IsNullOrEmpty(pattern)) return false;
            var regex = "^" + Regex.Escape(pattern).Replace("\\*", ".*").Replace("\\?", ".") + "$";
            return Regex.IsMatch(input, regex, RegexOptions.Compiled | RegexOptions.IgnoreCase);
        }

        /// <summary>规则匹配入口。含通配符或路径时按完整 URL 匹配，否则按主机名匹配。</summary>
        public static bool MatchesUrl(string url, string pattern)
        {
            if (string.IsNullOrWhiteSpace(pattern)) return false;

            if (HasWildcardOrPath(pattern))
                return url.IndexOf(pattern, StringComparison.OrdinalIgnoreCase) >= 0;

            var host = ExtractHost(url);
            return host.Length > 0 && MatchesHost(host, pattern);
        }

        /// <summary>主机名精确相等，或以 "." + pattern 结尾（子域）。不做任意位置子串匹配。</summary>
        public static bool MatchesHost(string host, string pattern)
        {
            if (string.IsNullOrEmpty(host) || string.IsNullOrEmpty(pattern)) return false;
            if (pattern.IndexOf('*') >= 0 || pattern.IndexOf('?') >= 0) return IsWildcard(host, pattern);
            if (string.Equals(host, pattern, StringComparison.OrdinalIgnoreCase)) return true;
            return host.EndsWith("." + pattern, StringComparison.OrdinalIgnoreCase);
        }

        /// <summary>
        /// 从 URL 或 CONNECT 目标中取出主机名。可处理
        /// "https://host:443/path"、"host:443"、"[::1]:443" 三种形式。
        /// </summary>
        public static string ExtractHost(string url)
        {
            if (string.IsNullOrWhiteSpace(url)) return string.Empty;

            var text = url.Trim();

            var scheme = text.IndexOf("://", StringComparison.Ordinal);
            if (scheme >= 0) text = text.Substring(scheme + 3);

            var slash = text.IndexOf('/');
            if (slash >= 0) text = text.Substring(0, slash);

            var at = text.IndexOf('@');
            if (at >= 0) text = text.Substring(at + 1);

            if (text.StartsWith("[", StringComparison.Ordinal))
            {
                var close = text.IndexOf(']');
                if (close > 0) return text.Substring(1, close - 1);
            }

            var colon = text.IndexOf(':');
            if (colon > 0) text = text.Substring(0, colon);

            return text;
        }

        /// <summary>
        /// 在规则集里挑出最匹配的一条：主机名完全相等优先，其次是后缀匹配中 pattern 最长者。
        /// 这样可以保证 gist.github.com 命中专用规则，而不会被 github.com 先命中。
        /// </summary>
        public static AccelerationRule? FindBest(IEnumerable<AccelerationRule> rules, string url)
        {
            if (rules == null) return null;

            var host = ExtractHost(url);
            AccelerationRule? best = null;
            var bestScore = -1;

            foreach (var rule in rules)
            {
                if (rule?.DomainNames == null) continue;

                foreach (var pattern in rule.DomainNames)
                {
                    if (!MatchesUrl(url, pattern)) continue;

                    var score = Score(host, pattern);
                    if (score > bestScore)
                    {
                        bestScore = score;
                        best = rule;
                    }
                }
            }

            return best;
        }

        private static bool HasWildcardOrPath(string pattern)
            => pattern.IndexOf('*') >= 0 || pattern.IndexOf('?') >= 0 || pattern.IndexOf('/') >= 0;

        /// <summary>
        /// CONNECT（隧道）阶段的规则匹配。
        ///
        /// 必须单独一个入口，因为 CONNECT 行只有 "host:port"，拿不到路径与查询串。
        /// 带路径的 pattern（如 <c>www.google.com/recaptcha</c>）在 <see cref="FindBest"/>
        /// 里依赖 URL 子串命中，在隧道阶段必然匹配失败——而隧道阶段匹配不到就不会解密，
        /// 后续 <c>OnRequest</c> 的精确判断根本没有机会执行，规则等于完全失效。
        /// 这里退一步只比主机名，让这类规则的连接先进入解密流程。
        /// </summary>
        public static AccelerationRule? FindBestForTunnel(IEnumerable<AccelerationRule> rules, string urlOrHost)
        {
            if (rules == null) return null;

            var host = ExtractHost(urlOrHost);
            if (host.Length == 0) return null;

            AccelerationRule? best = null;
            var bestScore = -1;

            foreach (var rule in rules)
            {
                if (rule?.DomainNames == null) continue;

                foreach (var pattern in rule.DomainNames)
                {
                    var patternHost = ExtractHost(pattern);
                    if (patternHost.Length == 0) continue;
                    if (!MatchesHost(host, patternHost)) continue;

                    var score = Score(host, patternHost);
                    if (score > bestScore)
                    {
                        bestScore = score;
                        best = rule;
                    }
                }
            }

            return best;
        }

        private static int Score(string host, string pattern)
        {
            if (HasWildcardOrPath(pattern)) return pattern.Length;

            return string.Equals(host, pattern, StringComparison.OrdinalIgnoreCase)
                ? 100000 + pattern.Length
                : pattern.Length;
        }
    }
}
