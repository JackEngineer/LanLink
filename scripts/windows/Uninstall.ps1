$ErrorActionPreference = "Stop"
$install = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "Programs/LANLink"
$cache = Join-Path $install ".desktop"
$windows = Get-Process -Name lanlink-desktop-shell -ErrorAction SilentlyContinue | Where-Object {
  if ($_.Path) {
    $directory = [IO.Path]::GetDirectoryName($_.Path)
    [IO.Path]::GetFileName($directory) -match '^[0-9a-f]{64}$' -and [IO.Path]::GetDirectoryName($directory) -eq $cache
  }
}
foreach ($window in $windows) {
  if (-not $window.HasExited -and (-not $window.CloseMainWindow() -or -not $window.WaitForExit(5000)) -and -not $window.HasExited) {
    throw "Close the LANLink window before uninstalling."
  }
}
$running = Get-Process -Name lanlink-agent -ErrorAction SilentlyContinue | Where-Object {
  $_.Path -in @((Join-Path $install "lanlink-agent.exe"), (Join-Path $install "current/lanlink-agent.exe"))
}
if ($running) {
  $running | Stop-Process
  $running | Wait-Process -Timeout 10
}
foreach ($folder in @("Programs", "Startup")) {
  $link = Join-Path ([Environment]::GetFolderPath($folder)) "LANLink.lnk"
  if (Test-Path $link) { Remove-Item $link }
}
if (Test-Path $install) { Remove-Item $install -Recurse }
Write-Host "LANLink removed. Identity, history and received files have been retained."
