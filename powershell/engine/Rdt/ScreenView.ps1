# Shows this computer's screen to an administrator at the server and takes their mouse and keyboard, during the deployment only.
# It lives in the progress screen: nothing is installed, and it ends with it, at the latest when the deployment finishes.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

function Get-RdtScreenToken {
    <# Opens the screen of one deployment and nothing else. The progress screen runs as the signed-in user, who must not get the key of the agent. #>
    param([Parameter(Mandatory)][string]$Key, [Parameter(Mandatory)][string]$Deployment)
    $utf8 = [Text.Encoding]::UTF8
    [Convert]::ToHexString([Security.Cryptography.HMACSHA256]::HashData($utf8.GetBytes($Key), $utf8.GetBytes("screen:$Deployment"))).ToLowerInvariant()
}

function Get-RdtScreenAccess {
    <# What the progress screen needs to send pictures: to the site agent, or on the main share to EventService. $null without either.
       ScreenView=NO turns it off, ScreenView=VIEW allows looking only. #>
    param([Parameter(Mandatory)]$Variables)
    $mode = Get-RdtVariable $Variables 'ScreenView'
    if ($mode -ieq 'NO') { return $null }
    $id = Get-RdtVariable $Variables 'LTIGUID'
    if (-not $id) { return $null }
    $query = "deployment=$([uri]::EscapeDataString($id))&control=$(if ($mode -ieq 'VIEW') { 0 } else { 1 })"
    $site = Get-RdtSiteAgent (Get-RdtVariable $Variables 'DEPLOYROOT')
    if ($site) { return [ordered]@{ Uri = "$($site.Uri)/screen?$query"; Fingerprint = $site.Fingerprint; Token = Get-RdtScreenToken -Key $site.Key -Deployment $id } }
    $key = Get-RdtReportToken $Variables
    if (-not $key) { return $null }
    $service = Get-RdtEventService -Variables $Variables
    if (-not $service) { return $null }
    [ordered]@{ Uri = "$service/events/screen?$query"; Fingerprint = ''; Token = Get-RdtScreenToken -Key $key -Deployment $id }
}

function Initialize-RdtScreenView {
    if ('RdtScreenView' -as [type]) { return }
    # The parts of .NET these types live in differ between its versions: take those that this one has.
    $parts = @('System.Drawing.Common', 'System.Drawing.Primitives', 'System.Private.Windows.Core', 'System.Private.Windows.GdiPlus', 'System.Windows.Forms', 'System.Windows.Forms.Primitives',
        'System.Net.Http', 'System.Net.Primitives', 'System.Net.Security', 'System.Security.Cryptography', 'System.Private.Uri', 'System.Collections', 'System.Linq', 'System.Threading',
        'System.Threading.Thread', 'System.Text.Json', 'System.Memory', 'System.Runtime.InteropServices', 'System.ComponentModel.Primitives', 'System.Runtime') | Where-Object { Test-Path -LiteralPath (Join-Path $PSHOME "$_.dll") }
    Add-Type -ReferencedAssemblies $parts -IgnoreWarnings -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using System.Threading;

public static class RdtScreenView {
    // Read by the progress screen: the person at the PC sees that somebody looks.
    public static volatile bool Viewed;
    public static volatile bool Controlled;
    // The administrator put the progress screen aside to reach what is behind it.
    public static volatile bool Aside;
    // The deployment is over: this never starts again.
    static volatile bool finished;
    static Thread worker;
    // Changes when the PC gets a token of its own.
    static volatile string bearer;

    public static void Start(string uri, string fingerprint, string token) {
        bearer = token;
        if (worker != null) return;
        worker = new Thread(() => Run(uri, fingerprint)) { IsBackground = true, Priority = ThreadPriority.BelowNormal };
        worker.Start();
    }

    static void Run(string uri, string fingerprint) {
        var handler = new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false };
        handler.ServerCertificateCustomValidationCallback = (message, cert, chain, errors) =>
            fingerprint.Length == 0 ? errors == System.Net.Security.SslPolicyErrors.None : cert != null && string.Equals(Convert.ToHexString(SHA256.HashData(cert.RawData)), fingerprint, StringComparison.OrdinalIgnoreCase);
        using (var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(60) }) {
            while (!finished) {
                try {
                    if (!Wanted(client, new HttpRequestMessage(HttpMethod.Get, uri))) { Thread.Sleep(200); continue; }
                    Viewed = true;
                    Send(client, uri);
                }
                // The agent restarts, or the network is not there yet.
                catch (Exception) { Thread.Sleep(5000); }
                finally { Release(); Viewed = false; Controlled = false; Aside = false; }
            }
        }
    }

    static bool Wanted(HttpClient client, HttpRequestMessage request) {
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearer);
        using (request)
        using (var response = client.Send(request)) {
            response.EnsureSuccessStatusCode();
            using (var answer = JsonDocument.Parse(response.Content.ReadAsStream())) {
                JsonElement value;
                if (answer.RootElement.TryGetProperty("finished", out value) && value.GetBoolean()) { finished = true; return false; }
                if (answer.RootElement.TryGetProperty("inputs", out value)) {
                    foreach (var input in value.EnumerateArray()) { Controlled = true; lastInput = Environment.TickCount64; Apply(input); }
                }
                return answer.RootElement.GetProperty("wanted").GetBoolean();
            }
        }
    }

    static void Send(HttpClient client, string uri) {
        string last = "";
        while (true) {
            byte[] picture = new byte[0];
            string note = "";
            try {
                picture = Capture(1280, 55);
                string hash = Convert.ToHexString(SHA256.HashData(picture));
                if (hash == last) picture = new byte[0];
                last = hash;
            }
            // The sign-in and the lock screen are not for programs to see.
            catch (Exception) { note = "locked"; last = ""; }
            var request = new HttpRequestMessage(HttpMethod.Post, uri + "&note=" + note) { Content = new ByteArrayContent(picture) };
            if (!Wanted(client, request)) return;
            // Quick while somebody works with it, slow while they only look.
            bool active = Environment.TickCount64 - lastInput < 10000;
            if (!active) Controlled = false;
            Thread.Sleep(active ? 150 : 1000);
        }
    }

    static long lastInput = -60000;
    static uint pressed;
    static readonly uint[] downs = { 0x0002, 0x0020, 0x0008 };
    static readonly uint[] ups = { 0x0004, 0x0040, 0x0010 };

    static void Apply(JsonElement input) {
        switch (input.GetProperty("t").GetString()) {
            case "move": Mouse(input, 0, 0); break;
            case "down": { int b = input.GetProperty("b").GetInt32(); pressed |= 1u << b; Mouse(input, downs[b], 0); break; }
            case "up": { int b = input.GetProperty("b").GetInt32(); pressed &= ~(1u << b); Mouse(input, ups[b], 0); break; }
            case "wheel": Inject(new INPUT { type = 0, u = new UNION { mi = new MOUSE { flags = 0x0800, data = unchecked((uint)input.GetProperty("d").GetInt32()) } } }); break;
            case "text":
                foreach (char c in input.GetProperty("s").GetString()) { Key(0, c, 0x0004); Key(0, c, 0x0004 | 0x0002); }
                break;
            case "key": {
                var held = input.GetProperty("m").EnumerateArray().Select(m => m.GetString()).Select(m => m == "ctrl" ? 0x11 : m == "alt" ? 0x12 : m == "shift" ? 0x10 : 0x5B).ToArray();
                foreach (int k in held) Press(k, true);
                Press(input.GetProperty("k").GetInt32(), true);
                Press(input.GetProperty("k").GetInt32(), false);
                foreach (int k in held.Reverse()) Press(k, false);
                break;
            }
            case "desktop": Aside = input.GetProperty("on").GetBoolean(); break;
        }
    }

    // No button may stay down when the administrator is gone.
    static void Release() {
        for (int b = 0; b < 3; b++) if ((pressed & (1u << b)) != 0) Inject(new INPUT { type = 0, u = new UNION { mi = new MOUSE { flags = ups[b] } } });
        pressed = 0;
    }

    static void Mouse(JsonElement input, uint flags, uint data) {
        // Places are parts of the main screen, which Windows counts from 0 to 65535.
        int x = (int)Math.Round(input.GetProperty("x").GetDouble() * 65535), y = (int)Math.Round(input.GetProperty("y").GetDouble() * 65535);
        Inject(new INPUT { type = 0, u = new UNION { mi = new MOUSE { x = x, y = y, data = data, flags = 0x8000 | 0x0001 | flags } } });
    }

    static void Press(int key, bool down) {
        bool extended = (key >= 0x21 && key <= 0x28) || key == 0x2D || key == 0x2E || key == 0x5B || key == 0x5D;
        Key((ushort)key, (ushort)MapVirtualKey((uint)key, 0), (extended ? 0x0001u : 0u) | (down ? 0u : 0x0002u));
    }

    static void Key(ushort key, ushort scan, uint flags) { Inject(new INPUT { type = 1, u = new UNION { ki = new KEYBOARD { key = key, scan = scan, flags = flags } } }); }

    static void Inject(INPUT input) { SendInput(1, new[] { input }, Marshal.SizeOf<INPUT>()); }

    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public UNION u; }
    [StructLayout(LayoutKind.Explicit)] struct UNION { [FieldOffset(0)] public MOUSE mi; [FieldOffset(0)] public KEYBOARD ki; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSE { public int x, y; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBOARD { public ushort key, scan; public uint flags, time; public IntPtr extra; }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
    public static int InputSize { get { return Marshal.SizeOf<INPUT>(); } }

    public static byte[] Capture(int width, long quality) {
        var area = System.Windows.Forms.Screen.PrimaryScreen.Bounds;
        using (var full = new Bitmap(area.Width, area.Height, PixelFormat.Format24bppRgb)) {
            using (var g = Graphics.FromImage(full)) g.CopyFromScreen(area.Location, Point.Empty, area.Size);
            double scale = Math.Min(1.0, (double)width / area.Width);
            using (var small = new Bitmap(Math.Max(1, (int)(area.Width * scale)), Math.Max(1, (int)(area.Height * scale)), PixelFormat.Format24bppRgb)) {
                using (var g = Graphics.FromImage(small)) {
                    g.InterpolationMode = InterpolationMode.HighQualityBilinear;
                    g.DrawImage(full, 0, 0, small.Width, small.Height);
                }
                var codec = ImageCodecInfo.GetImageEncoders().First(c => c.FormatID == ImageFormat.Jpeg.Guid);
                using (var options = new EncoderParameters(1))
                using (var stream = new MemoryStream()) {
                    options.Param[0] = new EncoderParameter(System.Drawing.Imaging.Encoder.Quality, quality);
                    small.Save(stream, codec, options);
                    return stream.ToArray();
                }
            }
        }
    }
}
'@
}

function Start-RdtScreenView {
    <# Wait in the background for somebody to look. Nothing leaves the PC before that. #>
    param($Access)
    if (-not $Access) { return }
    Initialize-RdtScreenView
    [RdtScreenView]::Start([string]$Access.Uri, [string]$Access.Fingerprint, [string]$Access.Token)
}
