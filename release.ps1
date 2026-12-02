<#
  Makes a WUPI release in one command:

      .\release.ps1 0.2.0
      .\release.ps1 0.2.0 -Notes "Faster stories and a new sky."

  It sets the version everywhere, builds the 64 bit Windows installer, signs it for the updater,
  writes latest.json and publishes both to GitHub Releases on ChloeNeko/WUPI. Every WUPI already
  installed finds it the next time it starts.

  Only the installer and latest.json go to GitHub: the source code is never pushed.

  Needs: the GitHub CLI signed in (gh auth login), and the signing key at
  %USERPROFILE%\.tauri\wupi.key. Back that key up somewhere safe: without it, WUPIs already
  installed can never take another update.
#>
param(
  [Parameter(Mandatory = $true, Position = 0)][string]$Version,
  [string]$Notes = "",
  [string]$NotesFile = ""
)

# Native tools (gh, bun, git) write progress to stderr, which Windows PowerShell would treat as a
# failure under "Stop". Their exit codes are checked instead.
$ErrorActionPreference = "Continue"
$Repo = "ChloeNeko/WUPI"
$Root = $PSScriptRoot
$Key = Join-Path $env:USERPROFILE ".tauri\wupi.key"

function Fail($why) {
  Write-Host ""
  Write-Host "  $why" -ForegroundColor Red
  Write-Host ""
  exit 1
}

function Step($what) {
  Write-Host ""
  Write-Host "==> $what" -ForegroundColor Magenta
}

# Files written as UTF 8 without a BOM, the way the tools expect them.
function Write-Plain($path, $text) {
  [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding $false))
}

# 1. Checks, before anything changes.

$Version = $Version.TrimStart("v")
if ($Version -notmatch '^\d+\.\d+\.\d+$') { Fail "The version should look like 0.2.0" }

$gh = Get-Command gh -ErrorAction SilentlyContinue
if (-not $gh) {
  Write-Host "The GitHub CLI isn't installed. Install it now with winget? (y/n) " -NoNewline
  if ((Read-Host) -ne "y") { Fail "Install it with: winget install GitHub.cli" }
  winget install --id GitHub.cli -e --accept-source-agreements --accept-package-agreements
  $env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [Environment]::GetEnvironmentVariable("Path", "User")
  if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { Fail "The GitHub CLI was installed. Open a new terminal and run this again." }
}
gh auth status *> $null
if ($LASTEXITCODE -ne 0) { Fail "Sign in to GitHub first: gh auth login" }

if (-not (Test-Path $Key)) { Fail "The signing key isn't at $Key" }

gh release view "v$Version" --repo $Repo *> $null
if ($LASTEXITCODE -eq 0) { Fail "v$Version is already released. Pick a newer version." }

if ($NotesFile) { $Notes = Get-Content $NotesFile -Raw }
if (-not $Notes) { $Notes = "WUPI $Version" }

# 2. The version, everywhere it's written.

Step "Setting the version to $Version"
$conf = Join-Path $Root "src-tauri\tauri.conf.json"
$cargo = Join-Path $Root "src-tauri\Cargo.toml"
$pkg = Join-Path $Root "package.json"
Write-Plain $conf ([regex]::new('"version":\s*"[^"]*"').Replace((Get-Content $conf -Raw), "`"version`": `"$Version`"", 1))
Write-Plain $pkg ([regex]::new('"version":\s*"[^"]*"').Replace((Get-Content $pkg -Raw), "`"version`": `"$Version`"", 1))
Write-Plain $cargo ([regex]::new('(?m)^version\s*=\s*"[^"]*"').Replace((Get-Content $cargo -Raw), "version = `"$Version`"", 1))

# 3. The installer, signed for the updater.

Step "Building the installer (a few minutes)"
$bundle = Join-Path $Root "src-tauri\target\release\bundle\nsis"
$name = "WUPI_${Version}_x64-setup.exe"
$setup = Join-Path $bundle $name
$sig = "$setup.sig"
# A leftover from an earlier try at this version must never be mistaken for this build.
Remove-Item $setup, $sig -ErrorAction SilentlyContinue

$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content $Key -Raw
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""
Push-Location $Root
try {
  bun tauri build
  $built = $LASTEXITCODE
} finally {
  Pop-Location
  Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY -ErrorAction SilentlyContinue
  Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
}
if ($built -ne 0 -and -not (Test-Path $setup)) { Fail "The build failed. Nothing was released." }
if (-not (Test-Path $setup)) { Fail "The installer isn't at $setup" }
if (-not (Test-Path $sig)) { Fail "The installer wasn't signed (no $name.sig)" }

# 4. latest.json: what every installed WUPI reads to find this version.

Step "Writing latest.json"
$latest = [ordered]@{
  version   = $Version
  notes     = $Notes
  pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
  platforms = [ordered]@{
    "windows-x86_64" = [ordered]@{
      signature = (Get-Content $sig -Raw).Trim()
      url       = "https://github.com/$Repo/releases/download/v$Version/$name"
    }
  }
}
$latestPath = Join-Path $bundle "latest.json"
Write-Plain $latestPath ($latest | ConvertTo-Json -Depth 5)

# 5. Published.

Step "Publishing v$Version to GitHub"
gh release create "v$Version" $setup $latestPath --repo $Repo --title "WUPI $Version" --notes $Notes
if ($LASTEXITCODE -ne 0) { Fail "GitHub didn't take the release. The installer is in $bundle" }

# The version change is kept in the local history only.
Push-Location $Root
git add src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock package.json *> $null
git commit -m "WUPI $Version" *> $null
git tag "v$Version" *> $null
Pop-Location

Write-Host ""
Write-Host "  WUPI $Version is out: https://github.com/$Repo/releases/tag/v$Version" -ForegroundColor Green
Write-Host "  The installer for new users is $name on that page." -ForegroundColor Green
Write-Host ""
