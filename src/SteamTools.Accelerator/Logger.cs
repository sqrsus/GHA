using System;

namespace SteamTools.Accelerator
{
    /// <summary>轻量控制台日志，替代原项目中的 Log / Toast 依赖。</summary>
    public static class Logger
    {
        private static readonly object Sync = new object();

        public static void Info(string message)
        {
            Write("INFO", message, ConsoleColor.Gray);
        }

        public static void Warn(string message)
        {
            Write("WARN", message, ConsoleColor.Yellow);
        }

        public static void Error(string message)
        {
            Write("ERROR", message, ConsoleColor.Red);
        }

        public static void Debug(string message)
        {
#if DEBUG
            Write("DEBUG", message, ConsoleColor.DarkGray);
#endif
        }

        private static void Write(string level, string message, ConsoleColor color)
        {
            lock (Sync)
            {
                var old = Console.ForegroundColor;
                Console.ForegroundColor = color;
                Console.WriteLine($"[{DateTime.Now:HH:mm:ss}] {level}: {message}");
                Console.ForegroundColor = old;
            }
        }
    }
}
