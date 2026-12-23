<#
    Makes crates/rdt-ui/assets/fonts/label-*.bin, the letters the server draws on labels, from the TTF files of
    IBM Plex Sans Condensed (https://github.com/IBM/plex, SIL Open Font License). Windows only; nothing is installed.
    Format: "RDTF", height, baseline, count (2 bytes); per letter its code, advance and width (2 bytes each) and the
    place of its picture (4 bytes); then the pictures, one bit per dot, each row filled up to whole bytes.
    Numbers begin with the low byte. Pictures begin 4 dots left of the letter.
#>
param([Parameter(Mandatory)][string]$Ttf, [Parameter(Mandatory)][string]$Out, [int]$Size = 72)
Add-Type -AssemblyName System.Drawing
$fonts = [Drawing.Text.PrivateFontCollection]::new()
$fonts.AddFontFile((Resolve-Path $Ttf).Path)
$family = $fonts.Families[0]
$style = [Enum]::GetValues([Drawing.FontStyle]) | Where-Object { $family.IsStyleAvailable($_) } | Select-Object -First 1
$font = [Drawing.Font]::new($family, $Size, $style, [Drawing.GraphicsUnit]::Pixel)
$em = $family.GetEmHeight($style)
$baseline = [int][Math]::Ceiling($Size * $family.GetCellAscent($style) / $em)
$height = $baseline + [int][Math]::Ceiling($Size * $family.GetCellDescent($style) / $em)
$format = [Drawing.StringFormat]::new([Drawing.StringFormat]::GenericTypographic)
$format.FormatFlags = $format.FormatFlags -bor [Drawing.StringFormatFlags]::MeasureTrailingSpaces
$codes = @(32..126) + @(160..383) + 0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x201E, 0x2022, 0x2026, 0x20AC, 0x2122
$head = [IO.MemoryStream]::new(); $pictures = [IO.MemoryStream]::new()
$w = [IO.BinaryWriter]::new($head)
$w.Write([Text.Encoding]::ASCII.GetBytes('RDTF')); $w.Write([byte]$height); $w.Write([byte]$baseline); $w.Write([uint16]$codes.Count)
$probe = [Drawing.Graphics]::FromImage([Drawing.Bitmap]::new(1, 1))
foreach ($code in $codes) {
    $text = [string][char]$code
    $advance = [int][Math]::Round($probe.MeasureString($text, $font, [Drawing.PointF]::Empty, $format).Width)
    $width = $advance + 8
    $bitmap = [Drawing.Bitmap]::new($width, $height)
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.Clear('White'); $g.TextRenderingHint = 'AntiAlias'
    $g.DrawString($text, $font, [Drawing.Brushes]::Black, 4, 0, $format)
    $w.Write([uint16]$code); $w.Write([uint16]$advance); $w.Write([uint16]$width); $w.Write([uint32]$pictures.Length)
    for ($y = 0; $y -lt $height; $y++) {
        $row = [byte[]]::new([int][Math]::Ceiling($width / 8))
        for ($x = 0; $x -lt $width; $x++) { if ($bitmap.GetPixel($x, $y).R -lt 128) { $row[$x -shr 3] = $row[$x -shr 3] -bor (128 -shr ($x -band 7)) } }
        $pictures.Write($row, 0, $row.Length)
    }
    $g.Dispose(); $bitmap.Dispose()
}
[IO.File]::WriteAllBytes($Out, [byte[]]($head.ToArray() + $pictures.ToArray()))
"$Out`: $($codes.Count) letters, $height dots high, baseline $baseline, $((Get-Item $Out).Length) bytes"
