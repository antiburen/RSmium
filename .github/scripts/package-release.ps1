# Empaqueta RSmium para Releases: zip con rsmium.exe, LICENSE, THIRD-PARTY-NOTICES.txt y un LEEME
# corto, mas su SHA-256.
# Lo llama .github/workflows/release.yml y se puede ejecutar a mano sobre cualquier build release:
#   pwsh .github/scripts/package-release.ps1 -Exe <ruta\rsmium.exe> -Tag v0.1.0 -OutDir <carpeta>
# No toca nada fuera de -OutDir (y de su carpeta temporal, que borra).
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$OutDir
)
$ErrorActionPreference = 'Stop'

$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$license = Join-Path $repo 'LICENSE'
# Avisos que las licencias de los datos y bibliotecas de terceros exigen junto al binario.
$notices = Join-Path $repo 'THIRD-PARTY-NOTICES.txt'
if (-not (Test-Path -LiteralPath $Exe)) { throw "No existe el ejecutable: $Exe" }
if (-not (Test-Path -LiteralPath $license)) { throw "No existe LICENSE en $repo" }
if (-not (Test-Path -LiteralPath $notices -PathType Leaf)) { throw "No existe THIRD-PARTY-NOTICES.txt en $repo" }
if ($Tag -notmatch '^[A-Za-z0-9._-]+$') { throw "Etiqueta no valida para un nombre de archivo: $Tag" }

# Privacidad: el exe no debe llevar rutas de usuario de la maquina que compila (ni el usuario ni el
# directorio de trabajo). Rutas del tipo /rustc/<hash>/ de la biblioteca estandar no cuentan.
$bytes = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Exe))
$ascii = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
$prohibidos = @($env:USERNAME, $env:USERPROFILE, $repo.Path) | Where-Object { $_ -and $_.Length -ge 4 }
$fallos = @()
foreach ($p in $prohibidos) {
    foreach ($forma in @($p, $p.Replace('\', '/'))) {
        if ($ascii.IndexOf($forma, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $fallos += $forma }
    }
    $u16 = [System.Text.Encoding]::Unicode.GetString($bytes)
    if ($u16.IndexOf($p, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $fallos += "$p (UTF-16)" }
}
if ($fallos.Count -gt 0) {
    throw "El ejecutable contiene rutas o nombres de la maquina de compilacion: $($fallos -join ', '). Compila con --remap-path-prefix."
}

$name = "rsmium-$Tag-windows-x64"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("rsmium-pack-" + [guid]::NewGuid().ToString('N'))
$stage = Join-Path $tmp $name
New-Item -ItemType Directory -Force -Path $stage | Out-Null
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path
try {
    Copy-Item -LiteralPath $Exe -Destination (Join-Path $stage 'rsmium.exe')
    Copy-Item -LiteralPath $license -Destination (Join-Path $stage 'LICENSE')
    Copy-Item -LiteralPath $notices -Destination (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')

    $readme = @"
RSmium $Tag (Windows x64)
=========================

RSmium is a web browser written from scratch in Rust, with no third-party crates.
Project: https://github.com/antiburen/RSmium

!! Early development software. Not ready for daily use, no security audit yet. !!
!! This executable is NOT digitally signed, so Windows SmartScreen will warn you  !!
!! ("Windows protected your PC"). Click "More info" and then "Run anyway" if you   !!
!! trust it. You can verify the download against the .sha256 file in the release.  !!

How to run
----------
1. Extract this zip anywhere (a normal user folder is fine; no installation needed).
2. Double-click rsmium.exe.

Requirements: Windows 11, 64-bit. Nothing else to install: rsmium.exe is self-contained
(it starts its own helper processes from the same file).

Your data
---------
RSmium has no telemetry. To try it without touching your normal profile, run from a terminal:

    rsmium.exe --perfil=C:\path\to\a\temporary\folder

To remove RSmium, delete the extracted folder (and the profile folder, if you used one).

License: GPL-3.0-only (see LICENSE). No warranty.
Third-party data and runtime libraries keep their own licenses (see THIRD-PARTY-NOTICES.txt).
"@
    # CRLF y sin BOM: se abre bien en el Bloc de notas.
    [System.IO.File]::WriteAllText((Join-Path $stage 'README.txt'), ($readme -replace "`r?`n", "`r`n"), (New-Object System.Text.UTF8Encoding($false)))

    $zip = Join-Path $OutDir "$name.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal

    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    # Formato de sha256sum: "<hash>  <archivo>".
    [System.IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n", (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "OK: $zip"
    Write-Host "SHA-256: $hash"
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
