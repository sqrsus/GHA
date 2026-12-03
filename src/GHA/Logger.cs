using System;
using System.Collections.Generic;
using System.IO;
using System.Text;

namespace GHA
{
    /// <summary>单条运行日志，可被界面或诊断工具直接绑定展示。</summary>
    public sealed class LogEntry
    {
        public LogEntry(DateTime time, string level, string message)
        {
            Time = time;
            Level = level;
            Message = message;
        }

        public DateTime Time { get; }

        public string Level { get; }

        public string Message { get; }

        public string TimeText => Time.ToString("HH:mm:ss");

        public bool IsError => string.Equals(Level, "ERROR", StringComparison.Ordinal);

        public bool IsWarn => string.Equals(Level, "WARN", StringComparison.Ordinal);
    }

    /// <summary>
    /// 轻量控制台日志，替代原项目中的 Log / Toast 依赖。
    /// 除写控制台外，同时保留最近若干条到内存环形缓冲，并对外抛出 <see cref="Written"/>，
    /// 订阅者（诊断工具或后续界面）可实时取用，无需再去读日志文件。
    /// </summary>
    public static class Logger
    {
        /// <summary>内存中保留的日志条数上限。</summary>
        public const int Capacity = 1000;

        private static readonly object Sync = new object();
        private static readonly Queue<LogEntry> Buffer = new Queue<LogEntry>(Capacity);

        /// <summary>
        /// 可选的文件输出路径。GUI 是 WinExe，没有控制台，<c>Console.WriteLine</c> 的内容会全部丢失，
        /// 线上排查时无从取证。设置环境变量 <c>GHA_LOG_FILE</c> 即把同样的日志追加写入该文件；
        /// 不设置时行为不变，不产生任何磁盘写入。
        /// </summary>
        private static readonly string? LogFile = Environment.GetEnvironmentVariable("GHA_LOG_FILE");

        private static readonly object FileSync = new object();

        /// <summary>新日志写入时触发，可能来自代理工作线程。</summary>
        public static event Action<LogEntry>? Written;

        /// <summary>取当前缓冲的快照（按时间正序），用于界面初次加载。</summary>
        public static IReadOnlyList<LogEntry> Snapshot()
        {
            lock (Sync)
            {
                return Buffer.ToArray();
            }
        }

        /// <summary>清空内存缓冲，不影响控制台/文件输出。</summary>
        public static void Clear()
        {
            lock (Sync)
            {
                Buffer.Clear();
            }
        }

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
            var entry = new LogEntry(DateTime.Now, level, message);

            lock (Sync)
            {
                Buffer.Enqueue(entry);
                while (Buffer.Count > Capacity) Buffer.Dequeue();
            }

            try
            {
                var old = Console.ForegroundColor;
                Console.ForegroundColor = color;
                Console.WriteLine($"[{entry.TimeText}] {level}: {message}");
                Console.ForegroundColor = old;
            }
            catch
            {
                // 无控制台（WinExe）或输出被重定向时忽略着色失败
            }

            // 事件在锁外抛出，避免订阅方回调 Logger 造成死锁
            Written?.Invoke(entry);

            WriteToFile(entry);
        }

        private static void WriteToFile(LogEntry entry)
        {
            if (string.IsNullOrWhiteSpace(LogFile)) return;

            try
            {
                lock (FileSync)
                {
                    File.AppendAllText(LogFile,
                        $"[{entry.Time:yyyy-MM-dd HH:mm:ss}] {entry.Level}: {entry.Message}{Environment.NewLine}",
                        new UTF8Encoding(false));
                }
            }
            catch
            {
                // 日志文件不可写不能影响代理运行
            }
        }
    }
}
