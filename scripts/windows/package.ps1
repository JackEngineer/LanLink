param(
  [ValidateSet("x86_64-pc-windows-msvc")][string]$Target = "x86_64-pc-windows-msvc",
  [switch]$TestMessaging
)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "../..")
$Version = (Get-Content "package.json" -Raw | ConvertFrom-Json).version
npm run build
if ($LASTEXITCODE -ne 0) { throw "Frontend build failed" }
$resourceCompiler = Get-Command rc.exe -ErrorAction SilentlyContinue
if ($resourceCompiler) {
  $rc = $resourceCompiler.Source
} else {
  $sdk = Join-Path ${env:ProgramFiles(x86)} "Windows Kits/10/bin"
  $rc = Get-ChildItem "$sdk/*/x64/rc.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
    Select-Object -First 1 -ExpandProperty FullName
}
if (-not $rc) { throw "Windows SDK rc.exe is required to embed the application icon" }
$resourceDir = New-Item -ItemType Directory -Force "target/lanlink-resources"
$iconHash = (Get-FileHash "assets/branding/lanlink.ico" -Algorithm SHA256).Hash
$resourceHash = (Get-FileHash "scripts/windows/lanlink.rc" -Algorithm SHA256).Hash
$resource = Join-Path $resourceDir.FullName "lanlink-$iconHash-$resourceHash.res"
& $rc /nologo /I (Join-Path $PWD "assets/branding") /fo $resource "scripts/windows/lanlink.rc"
if ($LASTEXITCODE -ne 0) { throw "Icon resource compilation failed" }
cargo rustc --release --locked --target-dir target --target $Target -p lanlink-agent --bin lanlink-agent -- -C "link-arg=$resource"
if ($LASTEXITCODE -ne 0) { throw "Agent build failed" }
cargo rustc --release --locked --target-dir target/desktop-shell --target $Target --manifest-path crates/desktop-shell/Cargo.toml --bin lanlink-desktop-shell -- -C "link-arg=$resource"
if ($LASTEXITCODE -ne 0) { throw "Desktop window build failed" }
$out = "dist/windows-$Target"
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force "$out/web" | Out-Null
$csc = Join-Path $env:SystemRoot "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
if (-not (Test-Path $csc -PathType Leaf)) { throw "The .NET Framework 4.x C# compiler is required for Windows setup" }
$compilerArgs = @("/nologo", "/utf8output", "/codepage:65001", "/platform:x64", "/reference:System.Windows.Forms.dll", "/reference:System.Web.Extensions.dll", "/reference:Microsoft.CSharp.dll")
$setupSource = Join-Path $PSScriptRoot 'Setup.cs'
$testSource = Join-Path $PSScriptRoot 'Setup.Tests.cs'
& $csc @compilerArgs /target:winexe /win32icon:assets/branding/lanlink.ico "/out:$out/LANLink-Setup.exe" $setupSource
if ($LASTEXITCODE -ne 0) { throw "Windows setup build failed" }
$setupTests = Join-Path $resourceDir.FullName "Setup.Tests.exe"
& $csc @compilerArgs /target:exe /main:SetupTests "/out:$setupTests" $setupSource $testSource
if ($LASTEXITCODE -ne 0) { throw "Windows setup test build failed" }
Copy-Item "target/$Target/release/lanlink-agent.exe" "$out/lanlink-agent.exe"
Copy-Item "target/desktop-shell/$Target/release/lanlink-desktop-shell.exe" "$out/lanlink-desktop-shell.exe"
Copy-Item "assets/branding/lanlink.ico" "$out/lanlink.ico"
Copy-Item "apps/web/dist/*" "$out/web" -Recurse -Force
$webRoot = (Get-Item "apps/web/dist").FullName
$webFiles = [ordered]@{}
Get-ChildItem -LiteralPath $webRoot -Recurse -File | Sort-Object FullName | ForEach-Object {
  $relative = $_.FullName.Substring($webRoot.Length + 1).Replace('\', '/')
  $webFiles[$relative] = $_.Length
}
ConvertTo-Json -InputObject $webFiles -Compress | Set-Content "$out/web-files.json" -Encoding UTF8
Copy-Item "scripts/windows/Install.ps1", "scripts/windows/Launch.ps1", "scripts/windows/Uninstall.ps1" $out
Copy-Item LICENSE "$out/LICENSE"
$archive = Join-Path (Get-Item "dist").FullName "LANLink-$Version-$Target.zip"
$checkDir = Join-Path (Get-Item "dist").FullName (".package-check-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $checkDir | Out-Null
try {
  $candidate = Join-Path $checkDir "candidate.zip"
  $extracted = Join-Path $checkDir "extracted"
  $install = Join-Path $checkDir "test install"
  Compress-Archive -Path "$out/*" -DestinationPath $candidate
  Expand-Archive -LiteralPath $candidate -DestinationPath $extracted
  & $setupTests $extracted $install
  if ($LASTEXITCODE -ne 0) { throw "Windows setup tests failed for the extracted ZIP" }

  if ($TestMessaging) {
    python -X utf8 -B scripts/smoke.py --manual-connect --agent "$install/current/lanlink-agent.exe" --web-dir "$install/current/web"
    if ($LASTEXITCODE -ne 0) { throw "Installed Agent messaging test failed" }
  }
  Move-Item -LiteralPath $candidate -Destination $archive -Force
  Get-FileHash -LiteralPath $archive -Algorithm SHA256
} finally {
  Remove-Item -LiteralPath $checkDir -Recurse -Force
}
