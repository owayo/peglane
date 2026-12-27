# Adapted from owayo/hayatty (MIT, Copyright (c) 2026 owayo).
# Invoked by package-windows.ps1 so the same x64 and payload checks apply to every format.
param([string] $Version, [string] $Bin, [string] $Dist, [switch] $TestOnly)
$ErrorActionPreference = 'Stop'

function Save-StoreLogo([Drawing.Image] $Source, [string] $Path, [int] $Size) {
    $bitmap = New-Object Drawing.Bitmap $Size, $Size
    try {
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            # Center samples to keep the bottom-right corner transparent at 16 and 20 px.
            $graphics.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::Half
            $graphics.DrawImage($Source, 0, 0, $Size, $Size)
        } finally {
            $graphics.Dispose()
        }
        $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $bitmap.Dispose()
    }
}

function Assert-StoreLogo([string] $Path, [int] $Size) {
    $bitmap = [Drawing.Image]::FromFile($Path)
    try {
        if ($bitmap.Width -ne $Size -or $bitmap.Height -ne $Size) {
            throw "Expected a ${Size}x${Size} logo: $Path"
        }
        $last = $Size - 1
        foreach ($x in 0, $last) {
            foreach ($y in 0, $last) {
                if ($bitmap.GetPixel($x, $y).A -ne 0) {
                    throw "Expected a transparent corner at ($x, $y): $Path"
                }
            }
        }
    } finally {
        $bitmap.Dispose()
    }
}

$xml = New-Object System.Xml.XmlDocument
$xml.XmlResolver = $null
$xml.Load("$PSScriptRoot\AppxManifest.xml")
$identity = $xml.Package.Identity
$identity.Version = "$version.0"
if (!$TestOnly) {
    if ($env:STORE_IDENTITY_NAME -cnotmatch '^[A-Za-z0-9.-]{3,50}$' -or
        $env:STORE_IDENTITY_NAME -eq $identity.Name -or
        $env:STORE_PUBLISHER -cnotmatch '^CN=.+' -or
        $env:STORE_PUBLISHER -eq $identity.Publisher -or
        [string]::IsNullOrWhiteSpace($env:STORE_PUBLISHER_DISPLAY_NAME)) {
        throw 'Set STORE_IDENTITY_NAME, STORE_PUBLISHER and STORE_PUBLISHER_DISPLAY_NAME from Partner Center product identity.'
    }
    $identity.Name = $env:STORE_IDENTITY_NAME
    $identity.Publisher = $env:STORE_PUBLISHER
    $xml.Package.Properties.PublisherDisplayName = $env:STORE_PUBLISHER_DISPLAY_NAME
}

$sdk = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
$makeappx = Get-ChildItem -Path "$sdk\bin\10.*\x64\makeappx.exe" |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.DirectoryName 'makepri.exe') -PathType Leaf } |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$makeappx) { throw 'Install the Windows SDK with MakeAppx.exe and MakePri.exe.' }
$makepri = Join-Path $makeappx.DirectoryName 'makepri.exe'
$root = [IO.Path]::GetFullPath("$PSScriptRoot\..\..")
$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
$work = Join-Path $temp ('peglane-store-' + [guid]::NewGuid().ToString('N'))
$stage = Join-Path $work 'app'
[void][IO.Directory]::CreateDirectory("$stage\Assets")
try {
    $xml.Save("$stage\AppxManifest.xml")
    Add-Type -AssemblyName System.Drawing
    $baseLogos = @{ 'Square44x44Logo.png' = 44; 'StoreLogo.png' = 50; 'Square150x150Logo.png' = 150 }
    # Include the 24px taskbar icon at 100%, 125%, 150% and 200% scaling.
    $targetSizes = 16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256
    $unplatedForms = 'unplated', 'lightunplated'
    $icon = [Drawing.Image]::FromFile("$root\crates\desktop\assets\peglane-transparent.png")
    try {
        foreach ($name in $baseLogos.Keys) {
            Save-StoreLogo $icon "$stage\Assets\$name" $baseLogos[$name]
        }
        foreach ($size in $targetSizes) {
            $target = "$stage\Assets\Square44x44Logo.targetsize-$size"
            Save-StoreLogo $icon "$target.png" $size
            foreach ($form in $unplatedForms) {
                Copy-Item -LiteralPath "$target.png" -Destination "${target}_altform-$form.png"
            }
        }
    } finally {
        $icon.Dispose()
    }

    # Index the shell assets before staging binaries. Keep the SDK configuration outside the package.
    $config = "$work\priconfig.xml"
    & $makepri createconfig /cf $config /dq en-US /pv 10.0.0 /o
    if ($LASTEXITCODE) { throw 'MakePri createconfig failed.' }
    & $makepri new /pr $stage /cf $config /mn "$stage\AppxManifest.xml" /of "$stage\resources.pri" /o
    if ($LASTEXITCODE) { throw 'MakePri new failed.' }

    Copy-Item -LiteralPath "$Bin\peglane.exe","$Bin\peglane-desktop.exe","$root\LICENSE" -Destination $stage

    # Keep MakeAppx semantic validation enabled. Check the actual package before exporting it.
    $msix = "$work\Peglane.msix"
    & $makeappx.FullName pack /d $stage /p $msix /o
    if ($LASTEXITCODE) { throw 'MakeAppx pack failed.' }
    & $makeappx.FullName unpack /p $msix /d "$work\unpacked" /o
    if ($LASTEXITCODE) { throw 'MakeAppx unpack failed.' }
    $manifest = New-Object System.Xml.XmlDocument
    $manifest.XmlResolver = $null
    $manifest.Load("$work\unpacked\AppxManifest.xml")
    $languages = @($manifest.Package.Resources.Resource | ForEach-Object { $_.Language })
    if ($languages.Count -ne 2 -or $languages -notcontains 'en-us' -or $languages -notcontains 'ja-jp') {
        throw "Unexpected display languages in MSIX: $($languages -join ', ')"
    }
    $actual = $manifest.Package.Identity
    if ($actual.Name -cne $identity.Name -or $actual.Publisher -cne $identity.Publisher -or
        $actual.Version -cne "$Version.0" -or $actual.ProcessorArchitecture -cne 'x64' -or
        $manifest.Package.Properties.PublisherDisplayName -cne $xml.Package.Properties.PublisherDisplayName) {
        throw 'Wrong package identity in the MSIX.'
    }
    $app = $manifest.Package.Applications.Application
    $alias = $app.Extensions.Extension | Where-Object Category -eq 'windows.appExecutionAlias'
    $startup = $app.Extensions.Extension | Where-Object Category -eq 'windows.startupTask'
    if ($app.Executable -cne 'peglane-desktop.exe' -or $alias.Executable -cne 'peglane.exe' -or
        $alias.AppExecutionAlias.ExecutionAlias.Alias -cne 'peglane.exe' -or
        $alias.AppExecutionAlias.Subsystem -cne 'console' -or $startup.Executable -cne $app.Executable -or
        $startup.Parameters -cne '--login' -or $startup.StartupTask.Enabled -cne 'true') {
        throw 'Expected the Peglane desktop, console alias and login task in the MSIX.'
    }
    Test-Payload "$work\unpacked"
    $cliVersion = (& "$work\unpacked\peglane.exe" --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $cliVersion -cne "peglane $Version") {
        throw "Expected peglane $Version in the MSIX, found $cliVersion"
    }
    $visuals = $manifest.Package.Applications.Application.VisualElements
    if ($visuals.BackgroundColor -ne 'transparent' -or $visuals.Square44x44Logo -ne 'Assets\Square44x44Logo.png') {
        throw 'Expected a transparent Square44x44Logo in the packaged manifest.'
    }
    foreach ($name in $baseLogos.Keys) {
        Assert-StoreLogo "$work\unpacked\Assets\$name" $baseLogos[$name]
    }

    & $makepri dump /if "$work\unpacked\resources.pri" /of "$work\dump.xml" /dt detailed /o
    if ($LASTEXITCODE) { throw 'MakePri dump failed.' }
    $index = New-Object System.Xml.XmlDocument
    $index.XmlResolver = $null
    $index.Load("$work\dump.xml")
    $uri = "ms-resource://$($manifest.Package.Identity.Name)/Files/Assets/Square44x44Logo.png"
    $logo = $index.SelectSingleNode("//NamedResource[@uri='$uri']")
    if (!$logo -or !$logo.SelectSingleNode("Candidate[Value='Assets\Square44x44Logo.png' and not(QualifierSet/Qualifier)]")) {
        throw "Missing default logo in resources.pri: $uri"
    }
    foreach ($size in $targetSizes) {
        foreach ($form in @('') + $unplatedForms) {
            $suffix = if ($form) { "_altform-$form" } else { '' }
            $path = "Assets\Square44x44Logo.targetsize-$size$suffix.png"
            $candidate = $logo.SelectSingleNode("Candidate[@type='Path' and Value='$path']")
            if (!$candidate -or
                $candidate.SelectSingleNode("QualifierSet/Qualifier[@name='TargetSize']").value -ne "$size" -or
                [string]$candidate.SelectSingleNode("QualifierSet/Qualifier[@name='AlternateForm']").value -ne $form) {
                throw "Missing or incorrectly qualified logo in resources.pri: $path"
            }
            Assert-StoreLogo "$work\unpacked\$path" $size
        }
    }

    if (!$TestOnly) {
        $folder = [IO.Directory]::CreateDirectory("$Dist\store").FullName
        $output = "$folder\peglane-$Version-windows-x64.msix"
        Copy-Item -LiteralPath $msix -Destination $output -Force
        Write-Output "Partner Center package: $output"
    }
} finally {
    $resolved = (Resolve-Path -LiteralPath $work).ProviderPath
    if ((Split-Path -Parent $resolved) -eq $temp -and
        (Split-Path -Leaf $resolved) -cmatch '^peglane-store-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
