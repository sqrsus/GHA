using System;
using System.Text.RegularExpressions;

namespace GHA
{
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
