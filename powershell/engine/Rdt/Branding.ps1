# Name, colour and logo that the share gives itself (Control\Branding.json, set in the console), for the wizard and the
# progress screen. Part of the Rdt module, and dot-sourced by Show-RdtProgress.ps1.

# What the progress file tells the progress screen: it runs as another user and may not reach the share.
$script:RdtLook = $null
$script:RdtUiBrand = [pscustomobject]@{ Name = ''; Accent = ''; Logo = '' }

function Get-RdtBranding {
    <# The checked settings of a share; empty values when it has none. The files can be written by hand. #>
    param([string]$DeployRoot)
    $look = [pscustomobject]@{ Name = ''; Accent = ''; Logo = '' }
    if (-not $DeployRoot) { return $look }
    $control = Join-Path $DeployRoot 'Control'
    $path = Join-Path $control 'Branding.json'
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $look }
    try { $data = Get-Content -LiteralPath $path -Raw -Encoding utf8 -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop }
    catch { Write-Verbose "branding unavailable: $($_.Exception.Message)"; return $look }
    $name = ([string]$data.PSObject.Properties['name']?.Value -replace '\p{Cc}', '').Trim()
    $look.Name = $name.Substring(0, [Math]::Min(40, $name.Length))
    $accent = [string]$data.PSObject.Properties['accent']?.Value
    if ($accent -match '^#[0-9a-fA-F]{6}$') { $look.Accent = $accent }
    $logo = [string]$data.PSObject.Properties['logo']?.Value
    if ($logo -in 'BrandingLogo.png', 'BrandingLogo.jpg') {
        $file = Get-Item -LiteralPath (Join-Path $control $logo) -ErrorAction SilentlyContinue
        if ($file -and $file.Length -le 512KB) { $look.Logo = $file.FullName }
    }
    return $look
}

function Get-RdtColorMix {
    <# $Share (0 to 1) of $To in $From, all as #rrggbb. #>
    param([string]$From, [string]$To, [double]$Share)
    $parts = foreach ($at in 1, 3, 5) {
        $a = [Convert]::ToInt32($From.Substring($at, 2), 16); $b = [Convert]::ToInt32($To.Substring($at, 2), 16)
        [int][Math]::Round($a + ($b - $a) * $Share)
    }
    '#{0:X2}{1:X2}{2:X2}' -f $parts
}

function Get-RdtColorContrast {
    <# WCAG contrast of two colors, 1 to 21. #>
    param([string]$A, [string]$B)
    $light = foreach ($color in $A, $B) {
        $linear = foreach ($at in 1, 3, 5) {
            $part = [Convert]::ToInt32($color.Substring($at, 2), 16) / 255.0
            if ($part -le 0.04045) { $part / 12.92 } else { [Math]::Pow(($part + 0.055) / 1.055, 2.4) }
        }
        0.2126 * $linear[0] + 0.7152 * $linear[1] + 0.0722 * $linear[2]
    }
    ([Math]::Max($light[0], $light[1]) + 0.05) / ([Math]::Min($light[0], $light[1]) + 0.05)
}

function Get-RdtAccentColors {
    <# The accent shades of the dark screens. The console checks a color for its light pages: here it is lightened until it can be read. #>
    param([string]$Accent, [string]$Paper = '#26272C')
    if ($Accent -notmatch '^#[0-9a-fA-F]{6}$') {
        return [pscustomobject]@{ Accent = '#4CB8FF'; Hover = '#6CC6FF'; Down = '#3AA0E0'; Selected = '#375369' }
    }
    $shade = $Accent.ToUpperInvariant()
    for ($step = 1; $step -le 50 -and (Get-RdtColorContrast $shade $Paper) -lt 4.5; $step++) { $shade = Get-RdtColorMix $Accent '#FFFFFF' ($step / 50) }
    [pscustomobject]@{
        Accent   = $shade
        Hover    = Get-RdtColorMix $shade '#FFFFFF' 0.18
        Down     = Get-RdtColorMix $shade '#000000' 0.15
        Selected = Get-RdtColorMix $Paper $shade 0.32
    }
}

function Set-RdtLook {
    <#
        Language and branding for this deployment: for the wizard at once, for the progress screen with the next
        progress it reads. Looks never stop a deployment.
    #>
    param([Parameter(Mandatory)]$Variables, [string]$DeployRoot, [string]$LogPath)
    try {
        Set-RdtLanguage (Get-RdtScreenLanguage $Variables)
        $brand = Get-RdtBranding $DeployRoot
        $colors = Get-RdtAccentColors $brand.Accent
        $script:RdtUiColors.Accent = $colors.Accent; $script:RdtUiColors.AccentHover = $colors.Hover
        $script:RdtUiColors.AccentDown = $colors.Down; $script:RdtUiColors.Selected = $colors.Selected
        $script:RdtUiBrand = $brand
        $logo = ''
        if ($brand.Logo -and $env:RDT_PROGRESS) {
            # Beside the progress file, where the progress screen can read it and the cleanup removes it.
            $logo = Join-Path (Split-Path -Parent $env:RDT_PROGRESS) "RDTLogo$([IO.Path]::GetExtension($brand.Logo))"
            Copy-Item -LiteralPath $brand.Logo -Destination $logo -Force -ErrorAction Stop
        }
        $script:RdtLook = [ordered]@{ Language = $script:RdtLanguage; Name = $brand.Name; Accent = $brand.Accent; Logo = $logo }
    } catch {
        Write-RdtLog -Message "look of the screens: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}
