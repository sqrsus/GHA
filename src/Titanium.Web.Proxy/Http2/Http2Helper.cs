#if NETSTANDARD2_1 || NET5_0 || NET6_0 || __ANDROID__
using System;
using System.Collections.Concurrent;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Titanium.Web.Proxy.Compression;
using Titanium.Web.Proxy.EventArguments;
using Titanium.Web.Proxy.Exceptions;
using Titanium.Web.Proxy.Extensions;
using Titanium.Web.Proxy.Http;
using Titanium.Web.Proxy.Http2.Hpack;
using Titanium.Web.Proxy.Models;
using Decoder = Titanium.Web.Proxy.Http2.Hpack.Decoder;
using Encoder = Titanium.Web.Proxy.Http2.Hpack.Encoder;

namespace Titanium.Web.Proxy.Http2
{
    internal class Http2Helper
    {
        public static readonly byte[] ConnectionPreface = Encoding.ASCII.GetBytes("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");

        /// <summary>
        ///     relays the input clientStream to the server at the specified host name and port with the given httpCmd and headers
        ///     as prefix
        ///     Useful for websocket requests
        ///     Task-based Asynchronous Pattern
        /// </summary>
        /// <returns></returns>
        internal static async Task SendHttp2(Stream clientStream, Stream serverStream,
            Func<SessionEventArgs> sessionFactory,
            Func<SessionEventArgs, Task> onBeforeRequest, Func<SessionEventArgs, Task> onBeforeResponse,
            CancellationTokenSource cancellationTokenSource, Guid connectionId,
            ExceptionHandler exceptionFunc)
        {
            var clientSettings = new Http2Settings();
            var serverSettings = new Http2Settings();

            var sessions = new ConcurrentDictionary<int, SessionEventArgs>();

            // Now async relay all server=>client & client=>server data
            var sendRelay =
                copyHttp2FrameAsync(clientStream, serverStream, clientSettings, serverSettings,
                    sessionFactory, sessions, onBeforeRequest,
                    connectionId, true, cancellationTokenSource.Token, exceptionFunc);
            var receiveRelay =
                copyHttp2FrameAsync(serverStream, clientStream, serverSettings, clientSettings,
                    sessionFactory, sessions, onBeforeResponse,
                    connectionId, false, cancellationTokenSource.Token, exceptionFunc);

            await Task.WhenAny(sendRelay, receiveRelay);
            cancellationTokenSource.Cancel();

            await Task.WhenAll(sendRelay, receiveRelay);
        }

        private static async Task copyHttp2FrameAsync(Stream input, Stream output,
            Http2Settings localSettings, Http2Settings remoteSettings,
            Func<SessionEventArgs> sessionFactory, ConcurrentDictionary<int, SessionEventArgs> sessions,
            Func<SessionEventArgs, Task> onBeforeRequestResponse,
            Guid connectionId, bool isClient, CancellationToken cancellationToken,
            ExceptionHandler exceptionFunc)
        {
            Decoder? decoder = null;

            // 头块跨帧累积：HEADERS 未带 END_HEADERS 时先缓存载荷，等 CONTINUATION 到齐再一次性解码。
            MemoryStream? pendingHeaderBlock = null;
            int pendingStreamId = -1;
            SessionEventArgs? pendingArgs = null;
            RequestResponseBase? pendingRr = null;
            bool pendingEndStream = false;

            // HPACK 一旦解错就无法自行恢复（动态表与对端编码器彻底错位）。
            // 标记后本方向不再尝试解码，避免同一条连接上每个请求都刷一条错误。
            bool headerBlockPoisoned = false;

            var frameHeader = new Http2FrameHeader();
            var frameHeaderBuffer = new byte[9];
            byte[]? buffer = null;
            while (true)
            {
                int read = await forceRead(input, frameHeaderBuffer, 0, 9, cancellationToken);
                if (read != 9)
                {
                    return;
                }

                int length = (frameHeaderBuffer[0] << 16) + (frameHeaderBuffer[1] << 8) + frameHeaderBuffer[2];
                var type = (Http2FrameType)frameHeaderBuffer[3];
                var flags = (Http2FrameFlag)frameHeaderBuffer[4];
                int streamId = ((frameHeaderBuffer[5] & 0x7f) << 24) + (frameHeaderBuffer[6] << 16) +
                               (frameHeaderBuffer[7] << 8) + frameHeaderBuffer[8];

                frameHeader.Length = length;
                frameHeader.Type = type;
                frameHeader.Flags = flags;
                frameHeader.StreamId = streamId;

                if (buffer == null || buffer.Length < localSettings.MaxFrameSize)
                {
                    buffer = new byte[localSettings.MaxFrameSize];
                }

                read = await forceRead(input, buffer, 0, length, cancellationToken);
                if (read != length)
                {
                    return;
                }

                bool sendPacket = true;
                bool endStream = false;

                SessionEventArgs? args = null;
                RequestResponseBase? rr = null;
                if (type == Http2FrameType.Data || type == Http2FrameType.Headers/* || type == Http2FrameType.PushPromise*/)
                {
                    if (!sessions.TryGetValue(streamId, out args))
                    {
                        //if (type == Http2FrameType.Data)
                        //{
                        //    throw new ProxyHttpException("HTTP Body data received before any header frame.", null, args);
                        //}

                        //if (type == Http2FrameType.Headers && !isClient)
                        //{
                        //    throw new ProxyHttpException("HTTP Response received before any Request header frame.", null, args);
                        //}

                        if (type == Http2FrameType.PushPromise && isClient)
                        {
                            throw new ProxyHttpException("HTTP Push promise received from the client.", null, args);
                        }
                    }
                }

                //System.Diagnostics.Debug.WriteLine("CONN: " + connectionId + ", CLIENT: " + isClient + ", STREAM: " + streamId + ", TYPE: " + type);
                if (type == Http2FrameType.Data && args != null)
                {
                    if (isClient)
                        args.OnDataSent(buffer, 0, read);
                    else
                        args.OnDataReceived(buffer, 0, read);

                    rr = isClient ? (RequestResponseBase)args.HttpClient.Request : args.HttpClient.Response;

                    bool padded = (flags & Http2FrameFlag.Padded) != 0;
                    bool endStreamFlag = (flags & Http2FrameFlag.EndStream) != 0;
                    if (endStreamFlag)
                    {
                        endStream = true;
                    }

                    if (rr.Http2IgnoreBodyFrames)
                    {
                        sendPacket = false;
                    }

                    if (rr.ReadHttp2BodyTaskCompletionSource != null)
                    {
                        // Get body method was called in the "before" event handler

                        var data = rr.Http2BodyData;
                        int offset = 0;
                        if (padded)
                        {
                            offset++;
                            length--;
                            length -= buffer[0];
                        }

                        data!.Write(buffer, offset, length);
                    }
                }
                else if (type == Http2FrameType.Headers/* || type == Http2FrameType.PushPromise*/)
                {
                    bool endHeaders = (flags & Http2FrameFlag.EndHeaders) != 0;
                    bool padded = (flags & Http2FrameFlag.Padded) != 0;
                    bool priority = (flags & Http2FrameFlag.Priority) != 0;
                    bool endStreamFlag = (flags & Http2FrameFlag.EndStream) != 0;
                    if (endStreamFlag)
                    {
                        endStream = true;
                    }

                    int offset = 0;
                    if (padded)
                    {
                        offset = 1;
                        breakpoint();
                    }

                    if (type == Http2FrameType.PushPromise)
                    {
                        int promisedStreamId = (buffer[offset++] << 24) + (buffer[offset++] << 16) + (buffer[offset++] << 8) + buffer[offset++];
                        if (!sessions.TryGetValue(streamId, out args))
                        {
                            args = sessionFactory();
                            args.IsPromise = true;
                            if (!sessions.TryAdd(streamId, args))
                                ;
                            if (!sessions.TryAdd(promisedStreamId, args))
                                ;
                        }

                        System.Diagnostics.Debug.WriteLine("PROMISE STREAM: " + streamId + ", " + promisedStreamId +
                                                           ", CONN: " + connectionId);
                        rr = args.HttpClient.Request;

                        if (isClient)
                        {
                            // push_promise from client???
                            breakpoint();
                        }
                    }
                    else
                    {
                        if (!sessions.TryGetValue(streamId, out args))
                        {
                            args = sessionFactory();
                            if (!sessions.TryAdd(streamId, args))
                                ;
                        }

                        rr = isClient ? (RequestResponseBase)args.HttpClient.Request : args.HttpClient.Response;
                        if (priority)
                        {
                            var priorityData = ((long)buffer[offset++] << 32) + ((long)buffer[offset++] << 24) +
                                               (buffer[offset++] << 16) + (buffer[offset++] << 8) + buffer[offset++];
                            rr.Priority = priorityData;
                        }
                    }


                    int dataLength = length - offset;
                    if (padded)
                    {
                        dataLength -= buffer[0];
                    }

                    // 头块跨帧（HEADERS 未带 END_HEADERS）时不能就地解码。
                    // HPACK 的动态表是按块累积的：解半截块会让解码器与对端编码器永久错位，
                    // 之后这条连接上每个头块都抛 illegal index。原实现既解半截块、
                    // 又把该帧置为不转发，等于请求被静默吞掉。这里改为先缓存，等 CONTINUATION 到齐。
                    if (!endHeaders)
                    {
                        if (pendingHeaderBlock == null)
                        {
                            pendingHeaderBlock = new MemoryStream();
                            pendingStreamId = streamId;
                            pendingArgs = args;
                            pendingRr = rr;
                            pendingEndStream = endStreamFlag;
                        }

                        pendingHeaderBlock.Write(buffer, offset, dataLength);
                        if (pendingHeaderBlock.Length > MaxHeaderBlockBytes)
                        {
                            exceptionFunc(new ProxyHttpException(
                                $"HTTP/2 header block exceeds {MaxHeaderBlockBytes} bytes", null, args));
                            headerBlockPoisoned = true;
                            pendingHeaderBlock.Dispose();
                            pendingHeaderBlock = null;
                            pendingStreamId = -1;
                            await SendRstStreamAsync(streamId, RstStreamInternalError, output);
                        }

                        // 尚未转发：等整块解码完再重编码发出，避免把半截头块透传给对端。
                        sendPacket = false;
                        continue;
                    }

                    sendPacket = false;
                    await ProcessHeaderBlockAsync(buffer, offset, dataLength, args!, rr!, endStreamFlag,
                        frameHeader, streamId);
                }
                else if (type == Http2FrameType.Continuation)
                {
                    if (pendingHeaderBlock != null && streamId == pendingStreamId)
                    {
                        pendingHeaderBlock.Write(buffer, 0, length);

                        if ((flags & Http2FrameFlag.EndHeaders) != 0)
                        {
                            var block = pendingHeaderBlock.ToArray();
                            var blockArgs = pendingArgs!;
                            var blockRr = pendingRr!;
                            var blockEndStream = pendingEndStream;
                            var blockStreamId = pendingStreamId;

                            pendingHeaderBlock.Dispose();
                            pendingHeaderBlock = null;
                            pendingStreamId = -1;
                            pendingArgs = null;
                            pendingRr = null;
                            pendingEndStream = false;

                            await ProcessHeaderBlockAsync(block, 0, block.Length, blockArgs, blockRr,
                                blockEndStream, frameHeader, blockStreamId);
                        }
                    }
                    else
                    {
                        exceptionFunc(new ProxyHttpException(
                            $"HTTP/2 CONTINUATION without preceding HEADERS (stream {streamId})", null, args));
                    }

                    // CONTINUATION 一律不单独转发：要么随整块重编码发出，要么整块作废。
                    sendPacket = false;
                }
                else if (type == Http2FrameType.Settings)
                {
                    if (length % 6 != 0)
                    {
                        // https://httpwg.org/specs/rfc7540.html#SETTINGS
                        // 6.5. SETTINGS
                        // A SETTINGS frame with a length other than a multiple of 6 octets MUST be treated as a connection error (Section 5.4.1) of type FRAME_SIZE_ERROR
                        throw new ProxyHttpException("Invalid settings length", null, null);
                    }

                    int pos = 0;
                    while (pos < length)
                    {
                        int identifier = (buffer[pos++] << 8) + buffer[pos++];
                        int value = (buffer[pos++] << 24) + (buffer[pos++] << 16) + (buffer[pos++] << 8) + buffer[pos++];
                        if (identifier == 1 /*SETTINGS_HEADER_TABLE_SIZE*/)
                        {
                            // 我们对端能使用的 HPACK 动态表上限，必须和解码器容量一致。
                            // 这里把这个值钳到 HpackTableSize 并把帧内字节一并改写：
                            // 否则对端按更大的表维护条目、我们按小表解码，条目会被提前淘汰，
                            // 对端随后引用已淘汰的索引就得到 illegal index value ——
                            // 这正是「解密模式下 h2 站点请求成片失败」的直接原因。
                            if (value > HpackTableSize)
                            {
                                value = HpackTableSize;
                                buffer[pos - 4] = (byte)((value >> 24) & 0xff);
                                buffer[pos - 3] = (byte)((value >> 16) & 0xff);
                                buffer[pos - 2] = (byte)((value >> 8) & 0xff);
                                buffer[pos - 1] = (byte)(value & 0xff);
                            }

                            remoteSettings.HeaderTableSize = value;
                        }
                        else if (identifier == 5 /*SETTINGS_MAX_FRAME_SIZE*/)
                        {
                            remoteSettings.MaxFrameSize = value;
                        }
                    }
                }

                if (type == Http2FrameType.RstStream)
                {
                    int errorCode = (buffer[0] << 24) + (buffer[1] << 16) + (buffer[2] << 8) + buffer[3];
                    if (streamId == 0)
                    {
                        // connection error
                        exceptionFunc(new ProxyHttpException("HTTP/2 connection error. Error code: " + errorCode, null, args));
                        return;
                    }
                    else
                    {
                        // stream error
                        sessions.TryRemove(streamId, out _);

                        if (errorCode != 8 /*cancel*/)
                        {
                            exceptionFunc(new ProxyHttpException("HTTP/2 stream error. Error code: " + errorCode, null, args));
                        }
                    }
                }

                if (endStream && rr!.ReadHttp2BodyTaskCompletionSource != null)
                {
                    if (!rr.BodyAvailable)
                    {
                        var data = rr.Http2BodyData;
                        var body = data!.ToArray();

                        if (rr.ContentEncoding != null)
                        {
                            using (var ms = new MemoryStream())
                            {
                                using (var zip =
                                    DecompressionFactory.Create(CompressionUtil.CompressionNameToEnum(rr.ContentEncoding), new MemoryStream(body)))
                                {
                                    zip.CopyTo(ms);
                                }

                                body = ms.ToArray();
                            }
                        }

                        if (!rr.BodyAvailable)
                        {
                            rr.Body = body;
                        }
                    }

                    rr.IsBodyRead = true;

                    var tcs = rr.ReadHttp2BodyTaskCompletionSource;
                    rr.ReadHttp2BodyTaskCompletionSource = null;

                    if (!tcs.Task.IsCompleted)
                    {
                        tcs.SetResult(true);
                    }

                    rr.Http2BodyData = null;

                    if (rr.Http2BeforeHandlerTask != null)
                    {
                        await rr.Http2BeforeHandlerTask;
                    }

                    if (args!.IsPromise)
                    {
                        breakpoint();
                    }

                    await sendBody(remoteSettings, rr, frameHeader, frameHeaderBuffer, buffer, output);
                }

                if (!isClient && endStream)
                {
                    sessions.TryRemove(streamId, out _);
                    System.Diagnostics.Debug.WriteLine("REMOVED CONN: " + connectionId + ", CLIENT: " + isClient + ", STREAM: " + streamId + ", TYPE: " + type);
                }

                if (sendPacket)
                {
                    // do not cancel the write operation
                    frameHeader.CopyToBuffer(frameHeaderBuffer);
                    await output.WriteAsync(frameHeaderBuffer, 0, frameHeaderBuffer.Length/*, cancellationToken*/);
                    await output.WriteAsync(buffer, 0, length /*, cancellationToken*/);
                }

                if (cancellationToken.IsCancellationRequested)
                {
                    return;
                }

                /*using (var fs = new System.IO.FileStream($@"c:\temp\{connectionId}.{streamId}.dat", FileMode.Append))
                {
                    fs.Write(headerBuffer, 0, headerBuffer.Length);
                    fs.Write(buffer, 0, length);
                }*/
            }

            // 解完一个完整头块后：填充会话字段 → 跑前置处理器 → 重编码发出。
            // 分成局部函数是因为「单帧头块」和「HEADERS + CONTINUATION 拼接块」两条路径
            // 必须走完全相同的处理，否则两条路径的语义会悄悄分叉。
            async Task ProcessHeaderBlockAsync(byte[] block, int blockOffset, int blockLength,
                SessionEventArgs conArgs, RequestResponseBase conRr, bool blockEndStream,
                Http2FrameHeader fh, int fhStreamId)
            {
                if (headerBlockPoisoned)
                {
                    await SendRstStreamAsync(fhStreamId, RstStreamInternalError, output);
                    return;
                }

                var headerListener = new MyHeaderListener(
                    (name, value) =>
                    {
                        var headers = isClient ? conArgs.HttpClient.Request.Headers : conArgs.HttpClient.Response.Headers;
                        headers.AddHeader(new HttpHeader(name, value));
                    });

                try
                {
                    // 解码器只在首次使用时创建，容量固定为 HpackTableSize。
                    // 原实现在对端 SETTINGS 变大时重建解码器，等于把已累积的动态表条目全部丢弃，
                    // 对端随后引用这些条目就得到 illegal index value —— 且此后每个头块都会失败。
                    if (decoder == null) decoder = new Decoder(8192, HpackTableSize);

                    decoder.Decode(new BinaryReader(new MemoryStream(block, blockOffset, blockLength)),
                        headerListener);
                    decoder.EndHeaderBlock();

                    if (conRr is Request request)
                    {
                        var method = headerListener.Method;
                        var path = headerListener.Path;
                        if (method.Length == 0 || path.Length == 0)
                        {
                            throw new Exception("HTTP/2 Missing method or path");
                        }

                        request.HttpVersion = HttpVersion.Version20;
                        request.Method = method.GetString();
                        request.IsHttps = headerListener.Scheme == ProxyServer.UriSchemeHttps;
                        request.Authority = headerListener.Authority;
                        request.RequestUriString8 = path;
                    }
                    else
                    {
                        var response = (Response)conRr;
                        response.HttpVersion = HttpVersion.Version20;

                        // todo: avoid string conversion
                        string statusHack = HttpHeader.Encoding.GetString(headerListener.Status.Span);
                        int.TryParse(statusHack, out int statusCode);
                        response.StatusCode = statusCode;
                        response.StatusDescription = string.Empty;
                    }
                }
                catch (Exception ex)
                {
                    headerBlockPoisoned = true;
                    exceptionFunc(new ProxyHttpException("Failed to decode HTTP/2 headers", ex, conArgs));
                    await SendRstStreamAsync(fhStreamId, RstStreamInternalError, output);
                    return;
                }

                var tcs = new TaskCompletionSource<bool>();
                conRr.ReadHttp2BeforeHandlerTaskCompletionSource = tcs;

                var handler = onBeforeRequestResponse(conArgs);
                conRr.Http2BeforeHandlerTask = handler;

                if (handler == await Task.WhenAny(tcs.Task, handler))
                {
                    conRr.ReadHttp2BeforeHandlerTaskCompletionSource = null;
                    tcs.SetResult(true);
                    await sendHeader(remoteSettings, fh, frameHeaderBuffer, conRr, blockEndStream, output,
                        conArgs.IsPromise);
                }
                else
                {
                    conRr.Http2IgnoreBodyFrames = true;
                }

                conRr.Locked = true;
            }
        }

        /// <summary>HPACK 动态表容量上限。解码器全程按此值创建，不再随对端 SETTINGS 变化而重建。</summary>
        private const int HpackTableSize = 4096;

        /// <summary>单个头块（含 CONTINUATION 累计）的字节上限，超过即判定异常并中断该流。</summary>
        private const int MaxHeaderBlockBytes = 1024 * 1024;

        /// <summary>RFC 7540 错误码 INTERNAL_ERROR。</summary>
        private const int RstStreamInternalError = 0x2;

        /// <summary>
        /// 主动中断一个 HTTP/2 流。
        ///
        /// HPACK 一旦解错就无法自愈：解码器的动态表与对端编码器彻底错位，继续用错位的表
        /// 解码只会把错误扩散到这条连接上的每个请求。按规范关掉该流，浏览器会在新连接上
        /// 重试，届时动态表从空开始，一切恢复正常。
        /// </summary>
        private static async Task SendRstStreamAsync(int streamId, int errorCode, Stream output)
        {
            if (streamId <= 0) return;

            var rst = new byte[13];
            rst[2] = 4; // payload 长度固定为 4（错误码）
            rst[3] = (byte)Http2FrameType.RstStream;
            rst[5] = (byte)((streamId >> 24) & 0xff);
            rst[6] = (byte)((streamId >> 16) & 0xff);
            rst[7] = (byte)((streamId >> 8) & 0xff);
            rst[8] = (byte)(streamId & 0xff);
            rst[9] = (byte)((errorCode >> 24) & 0xff);
            rst[10] = (byte)((errorCode >> 16) & 0xff);
            rst[11] = (byte)((errorCode >> 8) & 0xff);
            rst[12] = (byte)(errorCode & 0xff);

            await output.WriteAsync(rst, 0, rst.Length);
        }

        [Conditional("DEBUG")]
        private static void breakpoint()
        {
            // when this method is called something received which is not yet implemented
            ;
        }

        private static async Task sendHeader(Http2Settings settings, Http2FrameHeader frameHeader, byte[] frameHeaderBuffer, RequestResponseBase rr, bool endStream, Stream output, bool pushPromise)
        {
            var encoder = new Encoder(settings.HeaderTableSize);
            var ms = new MemoryStream();
            var writer = new BinaryWriter(ms);
            if (rr.Priority.HasValue)
            {
                long p = rr.Priority.Value;
                writer.Write((byte)((p >> 32) & 0xff));
                writer.Write((byte)((p >> 24) & 0xff));
                writer.Write((byte)((p >> 16) & 0xff));
                writer.Write((byte)((p >> 8) & 0xff));
                writer.Write((byte)(p & 0xff));
            }

            if (rr is Request request)
            {
                var uri = request.RequestUri;
                encoder.EncodeHeader(writer, StaticTable.KnownHeaderMethod, request.Method.GetByteString());
                encoder.EncodeHeader(writer, StaticTable.KnownHeaderAuhtority, uri.Authority.GetByteString());
                encoder.EncodeHeader(writer, StaticTable.KnownHeaderScheme, uri.Scheme.GetByteString());
                encoder.EncodeHeader(writer, StaticTable.KnownHeaderPath, request.RequestUriString8, false,
                    HpackUtil.IndexType.None, false);
            }
            else
            {
                var response = (Response)rr;
                encoder.EncodeHeader(writer, StaticTable.KnownHeaderStatus, response.StatusCode.ToString().GetByteString());
            }

            foreach (var header in rr.Headers)
            {
                encoder.EncodeHeader(writer, header.NameData, header.ValueData);
            }

            var data = ms.ToArray();

            // 重编码后的头块可能超过单帧上限（对端默认 16384，含大量 Cookie 时轻易超过）。
            // 原实现一律塞进一个 HEADERS 帧，超限即被对端判为 FRAME_SIZE_ERROR 直接断连，
            // 表现为「带大 Cookie 的请求在代理下直接 EOF」。这里按上限切成 HEADERS + CONTINUATION。
            int maxFrameSize = settings.MaxFrameSize;
            if (maxFrameSize <= 0 || maxFrameSize > 16384) maxFrameSize = 16384;

            int pos = 0;
            bool first = true;
            do
            {
                int chunk = Math.Min(maxFrameSize, data.Length - pos);

                frameHeader.Length = chunk;

                var flags = (Http2FrameFlag)0;
                if (pos + chunk >= data.Length)
                {
                    flags |= Http2FrameFlag.EndHeaders;
                }

                if (first)
                {
                    frameHeader.Type = pushPromise ? Http2FrameType.PushPromise : Http2FrameType.Headers;

                    // END_STREAM 与 PRIORITY 只属于首帧，续帧带上会被判为协议错误。
                    if (endStream)
                    {
                        flags |= Http2FrameFlag.EndStream;
                    }

                    if (rr.Priority.HasValue)
                    {
                        flags |= Http2FrameFlag.Priority;
                    }
                }
                else
                {
                    frameHeader.Type = Http2FrameType.Continuation;
                }

                frameHeader.Flags = flags;

                // CopyToBuffer 只写长度/类型/标志，流 ID 沿用缓冲区里原有的字节（同一流，无需改写）。
                frameHeader.CopyToBuffer(frameHeaderBuffer);
                await output.WriteAsync(frameHeaderBuffer, 0, frameHeaderBuffer.Length/*, cancellationToken*/);
                await output.WriteAsync(data, pos, chunk /*, cancellationToken*/);

                pos += chunk;
                first = false;
            } while (pos < data.Length);
        }

        private static async Task sendBody(Http2Settings settings, RequestResponseBase rr, Http2FrameHeader frameHeader, byte[] frameHeaderBuffer, byte[] buffer, Stream output)
        {
            var body = rr.CompressBodyAndUpdateContentLength();
            await sendHeader(settings, frameHeader, frameHeaderBuffer, rr, !(rr.HasBody && rr.IsBodyRead), output, false);

            if (rr.HasBody && rr.IsBodyRead)
            {
                int pos = 0;
                while (pos < body!.Length)
                {
                    int bodyFrameLength = Math.Min(buffer.Length, body.Length - pos);
                    Buffer.BlockCopy(body, pos, buffer, 0, bodyFrameLength);
                    pos += bodyFrameLength;

                    frameHeader.Length = bodyFrameLength;
                    frameHeader.Type = Http2FrameType.Data;
                    frameHeader.Flags = pos < body.Length ? (Http2FrameFlag)0 : Http2FrameFlag.EndStream;

                    frameHeader.CopyToBuffer(frameHeaderBuffer);
                    await output.WriteAsync(frameHeaderBuffer, 0, frameHeaderBuffer.Length/*, cancellationToken*/);
                    await output.WriteAsync(buffer, 0, bodyFrameLength /*, cancellationToken*/);
                }
            }
            else
            {
                ;
            }
        }

        private static async Task<int> forceRead(Stream input, byte[] buffer, int offset, int bytesToRead,
            CancellationToken cancellationToken)
        {
            int totalRead = 0;
            while (bytesToRead > 0)
            {
                int read = await input.ReadAsync(buffer, offset, bytesToRead, cancellationToken);
                if (read == 0)
                {
                    break;
                }

                totalRead += read;
                bytesToRead -= read;
                offset += read;
            }

            return totalRead;
        }


        class Http2Settings
        {
            public int HeaderTableSize { get; set; } = 4096;

            public int MaxFrameSize { get; set; } = 16384;
        }

        class MyHeaderListener : IHeaderListener
        {
            private readonly Action<ByteString, ByteString> addHeaderFunc;

            public ByteString Method { get; private set; }

            public ByteString Status { get; private set; }

            public ByteString Authority { get; private set; }

            private ByteString scheme;

            public ByteString Path { get; private set; }

            public string Scheme
            {
                get
                {
                    if (scheme.Equals(ProxyServer.UriSchemeHttp8))
                    {
                        return ProxyServer.UriSchemeHttp;
                    }

                    if (scheme.Equals(ProxyServer.UriSchemeHttps8))
                    {
                        return ProxyServer.UriSchemeHttps;
                    }

                    return string.Empty;
                }
            }

            public MyHeaderListener(Action<ByteString, ByteString> addHeaderFunc)
            {
                this.addHeaderFunc = addHeaderFunc;
            }

            public void AddHeader(ByteString name, ByteString value, bool sensitive)
            {
                if (name.Span[0] == ':')
                {
                    string nameStr = Encoding.ASCII.GetString(name.Span);
                    switch (nameStr)
                    {
                        case ":method":
                            Method = value;
                            return;
                        case ":authority":
                            Authority = value;
                            return;
                        case ":scheme":
                            scheme = value;
                            return;
                        case ":path":
                            Path = value;
                            return;
                        case ":status":
                            Status = value;
                            return;
                    }
                }

                addHeaderFunc(name, value);
            }

            public Uri GetUri()
            {
                if (Authority.Length == 0)
                {
                    // todo
                    Authority = HttpHeader.Encoding.GetBytes("abc.abc");
                }

                var bytes = new byte[scheme.Length + 3 + Authority.Length + Path.Length];
                scheme.Span.CopyTo(bytes);
                int idx = scheme.Length;
                bytes[idx++] = (byte)':';
                bytes[idx++] = (byte)'/';
                bytes[idx++] = (byte)'/';
                Authority.Span.CopyTo(bytes.AsSpan(idx, Authority.Length));
                idx += Authority.Length;
                Path.Span.CopyTo(bytes.AsSpan(idx, Path.Length));

                return new Uri(HttpHeader.Encoding.GetString(bytes));
            }
        }
    }
}
#endif
