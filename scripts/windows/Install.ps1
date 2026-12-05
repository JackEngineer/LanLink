param([switch]$StartAtLogin, [switch]$DisableStartAtLogin)
$ErrorActionPreference = "Stop"
if ($StartAtLogin -and $DisableStartAtLogin) { throw "Choose either enable or disable login startup" }
$destination = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "Programs/LANLink"
$installer = Join-Path $PSScriptRoot "LANLink-Setup.exe"
$installed = [Diagnostics.Process]::Start($installer, "--install")
try {
  $installed.WaitForExit()
  if ($installed.ExitCode -ne 0) { throw "LANLink installation failed. Exit code $($installed.ExitCode)." }
} finally {
  $installed.Dispose()
}
$startupLink = Join-Path ([Environment]::GetFolderPath("Startup")) "LANLink.lnk"
if (-not $DisableStartAtLogin -and ($StartAtLogin -or (Test-Path $startupLink))) {
  $startup = (New-Object -ComObject WScript.Shell).CreateShortcut($startupLink)
  $startup.TargetPath = "$env:SystemRoot/System32/WindowsPowerShell/v1.0/powershell.exe"
  $startup.Arguments = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$destination/Launch.ps1`" -BackgroundOnly"
  $startup.WorkingDirectory = $destination
  $startup.IconLocation = "$destination/lanlink.ico,0"
  $startup.Save()
}
if ($DisableStartAtLogin) {
  if (Test-Path $startupLink) { Remove-Item $startupLink }
}
Write-Host "LANLink installed. Allow private-network access when Windows Firewall prompts. Do not allow public networks."
