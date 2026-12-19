# Publier une version, en deux temps (main est protégé : tout passe par une PR).
#
#   .\scripts\release.ps1 1.4.0         1. prépare : branche release/v1.4.0, version mise à jour, PR ouverte
#      ... attendre que la CI passe, puis fusionner la PR (squash) sur GitHub ...
#   .\scripts\release.ps1 1.4.0 -Tag    2. publie : tag v1.4.0 sur main -> GitHub Actions construit, signe,
#                                          contrôle et publie la Release (workflow « Release »).
#
# La version vit dans src-tauri/Cargo.toml (source de vérité, tauri.conf.json n'en a pas) et package.json.
param(
    [Parameter(Mandatory, Position = 0)][string]$Version,
    [switch]$Tag
)
$ErrorActionPreference = 'Stop'

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version attendue au format 1.2.3 (reçu : $Version)" }
$tagName = "v$Version"
$root = Split-Path $PSScriptRoot
Set-Location $root

# Lance une commande externe (git, npm, cargo, gh) et s'arrête si elle échoue.
# (Leurs messages sur stderr ne sont pas des erreurs : on se fie au code de sortie.)
function Invoke-Checked([scriptblock]$Command) {
    $ErrorActionPreference = 'Continue'
    & $Command 2>&1 | ForEach-Object { "$_" } | Where-Object { $_ -notmatch 'LF will be replaced' }
    if ($LASTEXITCODE) { throw "Échec de : $Command" }
}

function Get-Out([scriptblock]$Command) { $r = & $Command 2>$null; if ($LASTEXITCODE) { throw "Échec de : $Command" }; return $r }

# Remplace la première occurrence d'un motif dans un fichier (UTF-8 sans BOM).
function Set-FirstMatch($Path, $Pattern, $Replacement) {
    $Path = Join-Path $root $Path   # .NET ne suit pas Set-Location : chemin absolu
    $text = [IO.File]::ReadAllText($Path)
    $new = ([regex]$Pattern).Replace($text, $Replacement, 1)
    if ($new -eq $text -and $text -notmatch [regex]::Escape($Replacement)) { throw "Version introuvable dans $Path" }
    [IO.File]::WriteAllText($Path, $new)
}

function Get-CargoVersion {
    $m = [regex]::Match([IO.File]::ReadAllText((Join-Path $root 'src-tauri/Cargo.toml')), '(?m)^version\s*=\s*"([^"]+)"')
    return $m.Groups[1].Value
}

if (git status --porcelain) { throw 'Il reste des modifications non commitées : commite-les (ou range-les) d''abord.' }
Invoke-Checked { git fetch origin --tags --prune }
if (git tag --list $tagName) { throw "Le tag $tagName existe déjà." }

if (-not $Tag) {
    # ---- Temps 1 : PR de version ----
    if ((Get-Out { git rev-parse --abbrev-ref HEAD }) -ne 'main') { throw 'Place-toi sur main (à jour) pour préparer une release.' }
    if ((Get-Out { git rev-parse HEAD }) -ne (Get-Out { git rev-parse origin/main })) { throw 'main local différent de origin/main : git pull --ff-only d''abord.' }

    $branch = "release/$tagName"
    Invoke-Checked { git switch -c $branch }
    Invoke-Checked { npm version $Version --no-git-tag-version --allow-same-version } | Out-Null   # package.json + package-lock.json
    Set-FirstMatch 'src-tauri/Cargo.toml' '(?m)^version\s*=\s*"[^"]+"' "version = `"$Version`""
    Invoke-Checked { cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --offline } | Out-Null   # met à jour Cargo.lock

    Invoke-Checked { git add -A }
    Invoke-Checked { git commit -m "chore(release): $tagName" }
    Invoke-Checked { git push -u origin $branch }
    Invoke-Checked { gh pr create --base main --head $branch --title "chore(release): $tagName" --body "Passage en version $Version. Une fois la CI verte et la PR fusionnée : ``.\scripts\release.ps1 $Version -Tag``." }
    Write-Host "`nPR ouverte. Après fusion : .\scripts\release.ps1 $Version -Tag" -ForegroundColor Green
}
else {
    # ---- Temps 2 : tag sur main ----
    if ((Get-Out { git rev-parse --abbrev-ref HEAD }) -ne 'main') { throw 'Place-toi sur main pour taguer.' }
    Invoke-Checked { git pull --ff-only }
    if ((Get-CargoVersion) -ne $Version) { throw "Cargo.toml est en version $(Get-CargoVersion), pas $Version : la PR de version est-elle fusionnée ?" }

    $sha = Get-Out { git rev-parse HEAD }
    $ci = Get-Out { gh run list --workflow CI --commit $sha --json conclusion --jq '.[0].conclusion' }
    if ($ci -ne 'success') { throw "La CI de $sha n'est pas verte (état : '$ci')." }

    Invoke-Checked { git tag -a $tagName -m $tagName }
    Invoke-Checked { git push origin $tagName }
    Write-Host "`n$tagName poussé. Suivi du build : gh run watch   |   Release : gh release view $tagName --web" -ForegroundColor Green
}
