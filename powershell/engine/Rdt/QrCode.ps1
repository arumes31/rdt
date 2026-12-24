# The QR code on the failure screen: it opens the record of this PC in the console. Drawn here, without a package.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

function Get-RdtRecordUrl {
    <# The page of this deployment on the server, from EventService. It holds an address and the ID only: whoever opens it signs in there. #>
    param([Parameter(Mandatory)]$Variables)
    $id = ([string](Get-RdtVariable $Variables 'LTIGUID')).Trim('{', '}')
    $service = $null
    if (-not $id -or -not [uri]::TryCreate([string](Get-RdtVariable $Variables 'EventService'), [UriKind]::Absolute, [ref]$service) -or
        $service.Scheme -notin 'http', 'https') { return '' }
    # Only host and path: an address can carry a user, a password or a query.
    "$($service.Scheme)://$($service.Authority)$($service.AbsolutePath.TrimEnd('/'))/#/run/$([uri]::EscapeDataString($id))"
}

function Initialize-RdtQrCode {
    if ('RdtQrCode' -as [type]) { return }
    # ISO/IEC 18004: bytes, error correction M, versions 1 to 10, which is up to 213 characters.
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;

public static class RdtQrCode {
    static readonly int[] Codewords = { 26, 44, 70, 100, 134, 172, 196, 242, 292, 346 };
    static readonly int[] Correction = { 10, 16, 26, 18, 24, 16, 18, 22, 22, 26 };
    static readonly int[] Blocks = { 1, 1, 1, 2, 2, 4, 4, 4, 5, 5 };

    // True is a dark module. Rows first.
    public static bool[,] Encode(string text) {
        byte[] data = Encoding.UTF8.GetBytes(text);
        int version = 1;
        while (data.Length > DataLength(version) - (version > 9 ? 3 : 2))
            if (++version > Codewords.Length) throw new ArgumentException("The text is too long for a QR code.");
        byte[] all = Interleave(Pack(data, version), version);
        bool[,] best = null;
        int lowest = int.MaxValue;
        for (int mask = 0; mask < 8; mask++) {
            bool[,] grid = Draw(all, version, mask);
            int penalty = Penalty(grid);
            if (penalty < lowest) { lowest = penalty; best = grid; }
        }
        return best;
    }

    static int DataLength(int version) { return Codewords[version - 1] - Correction[version - 1] * Blocks[version - 1]; }

    static byte[] Pack(byte[] data, int version) {
        var bits = new List<bool>();
        Action<int, int> add = (value, count) => { for (int i = count - 1; i >= 0; i--) bits.Add((value >> i & 1) != 0); };
        add(4, 4);
        add(data.Length, version > 9 ? 16 : 8);
        foreach (byte b in data) add(b, 8);
        int room = DataLength(version) * 8;
        add(0, Math.Min(4, room - bits.Count));
        while (bits.Count % 8 != 0) bits.Add(false);
        for (int pad = 0xEC; bits.Count < room; pad ^= 0xEC ^ 0x11) add(pad, 8);
        var result = new byte[room / 8];
        for (int i = 0; i < bits.Count; i++) if (bits[i]) result[i / 8] |= (byte)(0x80 >> i % 8);
        return result;
    }

    static int Multiply(int x, int y) {
        int z = 0;
        for (int i = 7; i >= 0; i--) { z = z << 1 ^ (z >> 7) * 0x11D; z ^= (y >> i & 1) * x; }
        return z;
    }

    static byte[] Remainder(byte[] data, int degree) {
        var divisor = new int[degree];
        divisor[degree - 1] = 1;
        int root = 1;
        for (int i = 0; i < degree; i++) {
            for (int j = 0; j < degree; j++) divisor[j] = Multiply(divisor[j], root) ^ (j + 1 < degree ? divisor[j + 1] : 0);
            root = Multiply(root, 2);
        }
        var result = new int[degree];
        foreach (byte b in data) {
            int factor = b ^ result[0];
            Array.Copy(result, 1, result, 0, degree - 1);
            result[degree - 1] = 0;
            for (int i = 0; i < degree; i++) result[i] ^= Multiply(divisor[i], factor);
        }
        return result.Select(x => (byte)x).ToArray();
    }

    static byte[] Interleave(byte[] data, int version) {
        int blocks = Blocks[version - 1], correction = Correction[version - 1], total = Codewords[version - 1];
        int longBlocks = total % blocks, size = total / blocks - correction;
        var parts = new List<byte[]>();
        var checks = new List<byte[]>();
        for (int i = 0, at = 0; i < blocks; i++) {
            byte[] part = data.Skip(at).Take(size + (i < blocks - longBlocks ? 0 : 1)).ToArray();
            at += part.Length;
            parts.Add(part);
            checks.Add(Remainder(part, correction));
        }
        var result = new List<byte>();
        for (int i = 0; i <= size; i++) foreach (byte[] part in parts) if (i < part.Length) result.Add(part[i]);
        for (int i = 0; i < correction; i++) foreach (byte[] check in checks) result.Add(check[i]);
        return result.ToArray();
    }

    static bool[,] Draw(byte[] all, int version, int mask) {
        int size = version * 4 + 17;
        var grid = new bool[size, size];
        var taken = new bool[size, size];
        Action<int, int, bool> set = (y, x, dark) => { grid[y, x] = dark; taken[y, x] = true; };
        for (int i = 0; i < size; i++) { set(6, i, i % 2 == 0); set(i, 6, i % 2 == 0); }
        foreach (int[] corner in new[] { new[] { 3, 3 }, new[] { 3, size - 4 }, new[] { size - 4, 3 } })
            for (int dy = -4; dy <= 4; dy++) for (int dx = -4; dx <= 4; dx++) {
                int ring = Math.Max(Math.Abs(dx), Math.Abs(dy)), y = corner[0] + dy, x = corner[1] + dx;
                if (y >= 0 && y < size && x >= 0 && x < size) set(y, x, ring != 2 && ring != 4);
            }
        int[] places = Alignments(version, size);
        foreach (int y in places) foreach (int x in places) {
            if ((y == 6 && (x == 6 || x == size - 7)) || (y == size - 7 && x == 6)) continue;
            for (int dy = -2; dy <= 2; dy++) for (int dx = -2; dx <= 2; dx++) set(y + dy, x + dx, Math.Max(Math.Abs(dx), Math.Abs(dy)) != 1);
        }
        // Error correction M is 00, then the mask.
        int rest = mask;
        for (int i = 0; i < 10; i++) rest = rest << 1 ^ (rest >> 9) * 0x537;
        int format = (mask << 10 | rest) ^ 0x5412;
        for (int i = 0; i < 15; i++) {
            bool dark = (format >> i & 1) != 0;
            if (i < 6) set(i, 8, dark); else if (i < 8) set(i + 1, 8, dark); else if (i == 8) set(8, 7, dark); else set(8, 14 - i, dark);
            if (i < 8) set(8, size - 1 - i, dark); else set(size - 15 + i, 8, dark);
        }
        set(size - 8, 8, true);
        if (version >= 7) {
            rest = version;
            for (int i = 0; i < 12; i++) rest = rest << 1 ^ (rest >> 11) * 0x1F25;
            int info = version << 12 | rest;
            for (int i = 0; i < 18; i++) {
                bool dark = (info >> i & 1) != 0;
                set(size - 11 + i % 3, i / 3, dark);
                set(i / 3, size - 11 + i % 3, dark);
            }
        }
        int bit = 0;
        for (int right = size - 1; right >= 1; right -= 2) {
            if (right == 6) right = 5;
            bool up = (right + 1 & 2) == 0;
            for (int row = 0; row < size; row++) for (int j = 0; j < 2; j++) {
                int x = right - j, y = up ? size - 1 - row : row;
                if (taken[y, x]) continue;
                bool dark = bit < all.Length * 8 && (all[bit / 8] >> 7 - bit % 8 & 1) != 0;
                bit++;
                grid[y, x] = dark ^ Masked(mask, y, x);
            }
        }
        return grid;
    }

    static int[] Alignments(int version, int size) {
        if (version == 1) return new int[0];
        int count = version / 7 + 2, step = (version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
        return new[] { 6 }.Concat(Enumerable.Range(0, count - 1).Select(i => size - 7 - i * step)).ToArray();
    }

    static bool Masked(int mask, int y, int x) {
        switch (mask) {
            case 0: return (x + y) % 2 == 0;
            case 1: return y % 2 == 0;
            case 2: return x % 3 == 0;
            case 3: return (x + y) % 3 == 0;
            case 4: return (x / 3 + y / 2) % 2 == 0;
            case 5: return x * y % 2 + x * y % 3 == 0;
            case 6: return (x * y % 2 + x * y % 3) % 2 == 0;
            default: return ((x + y) % 2 + x * y % 3) % 2 == 0;
        }
    }

    // Long runs, blocks, patterns like a corner and an uneven share of dark modules are hard to read.
    static int Penalty(bool[,] grid) {
        int size = grid.GetLength(0), result = 0, dark = 0;
        for (int turn = 0; turn < 2; turn++) for (int a = 0; a < size; a++) {
            int run = 0, history = 0;
            for (int b = 0; b < size; b++) {
                bool now = turn == 0 ? grid[a, b] : grid[b, a];
                bool before = b > 0 && (turn == 0 ? grid[a, b - 1] : grid[b - 1, a]);
                run = b > 0 && now == before ? run + 1 : 1;
                if (run == 5) result += 3; else if (run > 5) result++;
                history = (history << 1 | (now ? 1 : 0)) & 0x7FF;
                if (b >= 10 && (history == 0x5D0 || history == 0x05D)) result += 40;
            }
        }
        for (int y = 0; y < size; y++) for (int x = 0; x < size; x++) {
            if (grid[y, x]) dark++;
            if (y > 0 && x > 0 && grid[y, x] == grid[y - 1, x] && grid[y, x] == grid[y, x - 1] && grid[y, x] == grid[y - 1, x - 1]) result += 3;
        }
        return result + Math.Abs(dark * 20 - size * size * 10) / (size * size) * 10;
    }
}
'@
}

function New-RdtQrImage {
    <# The code as a picture with its quiet zone, at most $Size pixels wide. Whole pixels per module: a blurred code does not scan. #>
    param([Parameter(Mandatory)][string]$Text, [int]$Size = 190)
    Initialize-RdtQrCode
    $grid = [RdtQrCode]::Encode($Text)
    $modules = $grid.GetLength(0)
    $scale = [Math]::Max(2, [int][Math]::Floor($Size / ($modules + 8)))
    $image = [System.Drawing.Bitmap]::new(($modules + 8) * $scale, ($modules + 8) * $scale)
    $g = [System.Drawing.Graphics]::FromImage($image)
    try {
        $g.Clear([System.Drawing.Color]::White)
        for ($y = 0; $y -lt $modules; $y++) {
            for ($x = 0; $x -lt $modules; $x++) {
                if ($grid[$y, $x]) { $g.FillRectangle([System.Drawing.Brushes]::Black, ($x + 4) * $scale, ($y + 4) * $scale, $scale, $scale) }
            }
        }
    } finally { $g.Dispose() }
    $image
}

function New-RdtRecordBox {
    <# The place for the code on the failure panel. Empty and hidden until Show-RdtRecordBox fills it. #>
    [System.Windows.Forms.PictureBox]@{ Dock = 'Right'; Width = 208; SizeMode = 'CenterImage'; Visible = $false; AccessibleName = 'QR code: open this PC in the console' }
}

function Show-RdtRecordBox {
    <# Best effort: a code that cannot be drawn never disturbs the failure screen. #>
    param([Parameter(Mandatory)]$Box, $Data)
    $url = [string]$Data.PSObject.Properties['RecordUrl']?.Value
    if ($Box.Tag -eq $url) { return }
    $Box.Tag = $url
    try {
        $old = $Box.Image
        $Box.Image = if ($url) { New-RdtQrImage -Text $url } else { $null }
        if ($old) { $old.Dispose() }
        $Box.Visible = $null -ne $Box.Image
    } catch {
        $Box.Visible = $false
        Write-Verbose "QR code: $($_.Exception.Message)"
    }
}
