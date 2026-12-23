# Shows this computer's screen to an administrator at the server, by way of the site agent.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

function Get-RdtScreenToken {
    <# Opens the screen of one deployment and nothing else. The progress screen runs as the signed-in user, who must not get the key of the agent. #>
    param([Parameter(Mandatory)][string]$Key, [Parameter(Mandatory)][string]$Deployment)
    $utf8 = [Text.Encoding]::UTF8
    [Convert]::ToHexString([Security.Cryptography.HMACSHA256]::HashData($utf8.GetBytes($Key), $utf8.GetBytes("screen:$Deployment"))).ToLowerInvariant()
}

function Get-RdtScreenAccess {
    <# What the progress screen needs to send pictures, or $null on the main share. ScreenView=NO turns it off. #>
    param([Parameter(Mandatory)]$Variables)
    if ((Get-RdtVariable $Variables 'ScreenView') -ieq 'NO') { return $null }
    $id = Get-RdtVariable $Variables 'LTIGUID'
    $site = Get-RdtSiteAgent (Get-RdtVariable $Variables 'DEPLOYROOT')
    if (-not $site -or -not $id) { return $null }
    [ordered]@{ Uri = "$($site.Uri)/screen?deployment=$([uri]::EscapeDataString($id))"; Fingerprint = $site.Fingerprint; Token = Get-RdtScreenToken -Key $site.Key -Deployment $id }
}

function Initialize-RdtScreenView {
    if ('RdtScreenView' -as [type]) { return }
    # The parts of .NET these types live in differ between its versions: take those that this one has.
    $parts = @('System.Drawing.Common', 'System.Drawing.Primitives', 'System.Private.Windows.Core', 'System.Private.Windows.GdiPlus', 'System.Windows.Forms', 'System.Windows.Forms.Primitives',
        'System.Net.Http', 'System.Net.Primitives', 'System.Net.Security', 'System.Security.Cryptography', 'System.Private.Uri', 'System.Collections', 'System.Linq', 'System.Threading',
        'System.Threading.Thread', 'System.ComponentModel.Primitives', 'System.Runtime') | Where-Object { Test-Path -LiteralPath (Join-Path $PSHOME "$_.dll") }
    Add-Type -ReferencedAssemblies $parts -IgnoreWarnings -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Threading;

public static class RdtScreenView {
    // Read by the progress screen: the person at the PC sees that somebody looks.
    public static volatile bool Viewed;
    static Thread worker;

    public static void Start(string uri, string fingerprint, string token) {
        if (worker != null) return;
        worker = new Thread(() => Run(uri, fingerprint, token)) { IsBackground = true, Priority = ThreadPriority.BelowNormal };
        worker.Start();
    }

    static void Run(string uri, string fingerprint, string token) {
        var handler = new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false };
        handler.ServerCertificateCustomValidationCallback = (message, cert, chain, errors) =>
            cert != null && string.Equals(Convert.ToHexString(SHA256.HashData(cert.RawData)), fingerprint, StringComparison.OrdinalIgnoreCase);
        using (var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(60) }) {
            client.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", token);
            while (true) {
                try {
                    if (!Wanted(client, new HttpRequestMessage(HttpMethod.Get, uri))) continue;
                    Viewed = true;
                    Send(client, uri);
                }
                // The agent restarts, or the network is not there yet.
                catch (Exception) { Thread.Sleep(5000); }
                finally { Viewed = false; }
            }
        }
    }

    static bool Wanted(HttpClient client, HttpRequestMessage request) {
        using (request)
        using (var response = client.Send(request)) {
            response.EnsureSuccessStatusCode();
            using (var reader = new StreamReader(response.Content.ReadAsStream())) return reader.ReadToEnd().Contains("\"wanted\":true");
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
            Thread.Sleep(1000);
        }
    }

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
