using System;

namespace Titanium.Web.Proxy.Helpers
{
    /// <summary>
    ///     Helpers for the TLS ClientHello record. Used to place a TCP segment boundary
    ///     inside the SNI host name, which is what a DPI that only inspects the first
    ///     packet looks for. Nothing here modifies the record.
    /// </summary>
    internal static class TlsClientHello
    {
        /// <summary>
        ///     Returns the offset in the middle of the SNI host name inside a ClientHello record,
        ///     or -1 when the buffer is not a parseable TLS ClientHello carrying a server_name.
        /// </summary>
        internal static int FindSniSplitPoint(byte[] buffer, int length)
        {
            // record header (5) + handshake type (1) + handshake length (3) = 9, then
            // client_version (2) + random (32); anything shorter cannot carry an SNI.
            if (length < 44 || buffer[0] != 0x16 || buffer[5] != 0x01) return -1;

            var p = 5 + 4 + 2 + 32;

            p += 1 + buffer[p];                                        // session_id
            if (p + 2 > length) return -1;

            p += 2 + ((buffer[p] << 8) | buffer[p + 1]);               // cipher_suites
            if (p + 1 > length) return -1;

            p += 1 + buffer[p];                                        // compression_methods
            if (p + 2 > length) return -1;

            var extensionsEnd = p + 2 + ((buffer[p] << 8) | buffer[p + 1]);
            p += 2;
            if (extensionsEnd > length) extensionsEnd = length;

            while (p + 4 <= extensionsEnd)
            {
                var type = (buffer[p] << 8) | buffer[p + 1];
                var size = (buffer[p + 2] << 8) | buffer[p + 3];
                var data = p + 4;

                if (type == 0x0000 && data + 5 <= extensionsEnd)
                {
                    var nameLength = (buffer[data + 3] << 8) | buffer[data + 4];
                    var nameStart = data + 5;
                    var nameEnd = nameStart + nameLength;

                    if (nameLength > 1 && nameEnd <= extensionsEnd && nameEnd <= length)
                    {
                        return nameStart + nameLength / 2;
                    }
                }

                p = data + size;
            }

            return -1;
        }
    }
}
