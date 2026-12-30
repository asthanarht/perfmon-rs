# Packs the release builds for x64 and ARM64 into one bundle for the Microsoft Store.
# The Store signs it. The names must match "Product identity" in Partner Center.
param(
    [Parameter(Mandatory)] [string] $Name,
    [Parameter(Mandatory)] [string] $Publisher,
    [Parameter(Mandatory)] [string] $PublisherDisplayName,
    # Four parts: the first can't be 0, and the last must be.
    [Parameter(Mandatory)] [ValidatePattern('^[1-9]\d*\.\d+\.\d+\.0$')] [string] $Version,
    # The folder with makeappx.exe and makepri.exe, from the Windows SDK.
    [Parameter(Mandatory)] [string] $SdkBin
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\..\.."
$out = "$root\target\msix"
$packages = "$out\packages"
if (Test-Path $out) { Remove-Item $out -Recurse }
New-Item -ItemType Directory $packages | Out-Null

function Invoke-Tool([string] $Tool, [string[]] $Arguments) {
    $output = & "$SdkBin\$Tool" @Arguments
    if ($LASTEXITCODE) { throw "$Tool failed:`n$($output -join "`n")" }
}

$targets = @{ x64 = 'x86_64-pc-windows-gnullvm'; arm64 = 'aarch64-pc-windows-gnullvm' }
foreach ($architecture in $targets.Keys) {
    $layout = "$out\$architecture"
    New-Item -ItemType Directory $layout | Out-Null
    Copy-Item "$root\target\$($targets[$architecture])\release\perfmon-rs.exe" $layout
    Copy-Item "$root\LICENSE-*" $layout
    Copy-Item "$PSScriptRoot\Assets" $layout -Recurse

    $manifest = Get-Content "$PSScriptRoot\AppxManifest.xml" -Raw
    $values = @{
        '@NAME@' = $Name; '@PUBLISHER@' = $Publisher; '@VERSION@' = $Version
        '@PUBLISHER_DISPLAY_NAME@' = $PublisherDisplayName; '@ARCHITECTURE@' = $architecture
    }
    foreach ($key in $values.Keys) {
        $manifest = $manifest.Replace($key, [Security.SecurityElement]::Escape($values[$key]))
    }
    [IO.File]::WriteAllText("$layout\AppxManifest.xml", $manifest)

    # The index lets Windows find the icons for each size and theme.
    $config = "$out\priconfig-$architecture.xml"
    Invoke-Tool makepri.exe createconfig, /cf, $config, /dq, en-US, /o
    # Keep every size in this package rather than in resource packs.
    [xml] $xml = Get-Content $config
    $packaging = $xml.SelectSingleNode('//packaging')
    if ($packaging) { [void] $packaging.ParentNode.RemoveChild($packaging) }
    $xml.Save($config)
    Invoke-Tool makepri.exe new, /pr, $layout, /cf, $config, /mn, "$layout\AppxManifest.xml", /of, "$layout\resources.pri", /o
    Invoke-Tool makeappx.exe pack, /d, $layout, /p, "$packages\perfmon-rs-$architecture.msix", /o
}
$bundle = "$out\perfmon-rs-$Version.msixbundle"
Invoke-Tool makeappx.exe bundle, /d, $packages, /p, $bundle, /bv, $Version, /o
$bundle
