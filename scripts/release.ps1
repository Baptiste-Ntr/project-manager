# Publie une nouvelle version : .\scripts\release.ps1 1.3.0
# 1. met la version dans package.json, tauri.conf.json, Cargo.toml (+ les lockfiles)
# 2. commit "v1.3.0" + tag v1.3.0
# 3. push -> GitHub Actions construit l'app et crée la Release
param(
    [Parameter(Mandatory)][string]$Version
)
$ErrorActionPreference = 'Stop'

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version attendue au format 1.2.3 (reçu : $Version)" }
$tag = "v$Version"

$root = Split-Path $PSScriptRoot   # racine du projet
Set-Location $root

if (git status --porcelain) { throw "Il reste des modifications non commitées : commite-les d'abord." }
if (git tag --list $tag) { throw "Le tag $tag existe déjà." }

# Remplace la première occurrence d'un motif dans un fichier (UTF-8 sans BOM).
function Set-FirstMatch($Path, $Pattern, $Replacement) {
    $Path = Join-Path $root $Path   # .NET ne suit pas Set-Location : chemin absolu
    $text = [IO.File]::ReadAllText($Path)
    $new = ([regex]$Pattern).Replace($text, $Replacement, 1)
    if ($new -eq $text -and $text -notmatch [regex]::Escape($Replacement)) { throw "Version introuvable dans $Path" }
    [IO.File]::WriteAllText($Path, $new)
}

# Lance une commande externe (git, npm, cargo) et s'arrête si elle échoue.
# (Leurs messages sur stderr ne sont pas des erreurs : on se fie au code de sortie.)
function Invoke-Checked([scriptblock]$Command) {
    $ErrorActionPreference = 'Continue'
    & $Command 2>&1 | ForEach-Object { "$_" } | Where-Object { $_ -notmatch 'LF will be replaced' }
    if ($LASTEXITCODE) { throw "Échec de : $Command" }
}

Invoke-Checked { npm version $Version --no-git-tag-version --allow-same-version } | Out-Null   # package.json + package-lock.json
Set-FirstMatch 'src-tauri/tauri.conf.json' '"version":\s*"[^"]+"' "`"version`": `"$Version`""
Set-FirstMatch 'src-tauri/Cargo.toml' '(?m)^version\s*=\s*"[^"]+"' "version = `"$Version`""
Invoke-Checked { cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --offline } | Out-Null   # met à jour Cargo.lock

Invoke-Checked { git add -A }
Invoke-Checked { git commit -m $tag }
Invoke-Checked { git tag $tag }
Invoke-Checked { git push origin HEAD $tag }

Write-Host "`n$tag poussé. Suivi du build : gh run watch   |   Release : gh release view $tag --web" -ForegroundColor Green
