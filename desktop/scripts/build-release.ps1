# Build de release do Concord para Windows: gera concord{versão}.exe em versions\desktop\
# (a loja app.cutwise.site acha a versão pelo nome do arquivo). A versão vem do Cargo.toml.
# Depois é só copiar o .exe para Appliance-Concord\desktop no SFTPGo.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw 'versão não encontrada no Cargo.toml' }
$version = $Matches[1]
Write-Host "==> Build release CONCORD desktop v$version" -ForegroundColor Yellow

# o libopus compila com CMake: usa o que vem com o Visual Studio
if (-not $env:CMAKE) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        # o mesmo Visual Studio que o Rust usa (o mais novo): o CMake de uma versão antiga
        # não conhece o gerador da nova
        $vs = & $vswhere -latest -products * -property installationPath
        $c = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
        if ($vs -and (Test-Path $c)) { $env:CMAKE = $c }
    }
    if (-not $env:CMAKE -and (Get-Command cmake -ErrorAction SilentlyContinue)) { $env:CMAKE = (Get-Command cmake).Source }
    if (-not $env:CMAKE) { throw 'CMake não encontrado: instale o componente "C++ CMake tools" do Visual Studio' }
}
Write-Host "    CMake: $env:CMAKE"

$cargo = Get-Command cargo -ErrorAction SilentlyContinue
$cargo = if ($cargo) { $cargo.Source } else { Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }

Push-Location $root
try {
    # 'Continue': o cargo escreve o progresso no stderr
    $ErrorActionPreference = 'Continue'
    & $cargo build --release
    $cargoExit = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($cargoExit -ne 0) { throw "cargo build --release falhou (exit $cargoExit)" }
} finally {
    Pop-Location
}

$exe = Join-Path $root 'target\release\concord.exe'
if (-not (Test-Path $exe)) { throw "EXE não encontrado: $exe" }

$out = Join-Path (Split-Path -Parent $root) 'versions\desktop'
New-Item -ItemType Directory $out -Force | Out-Null
$exeOut = Join-Path $out "concord$version.exe"
Copy-Item $exe $exeOut -Force


$hash = (Get-FileHash $exeOut -Algorithm SHA256).Hash.ToLower()
$size = [math]::Round((Get-Item $exeOut).Length / 1MB, 1)
Write-Host "==> OK: $exeOut ($size MB)" -ForegroundColor Green
Write-Host "    SHA-256: $hash"
Write-Host "    Publicar: copie o .exe para Appliance-Concord\desktop no SFTPGo (a loja app.cutwise.site entrega na hora)."
