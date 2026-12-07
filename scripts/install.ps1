# Builds a release copy and installs it to %LOCALAPPDATA%\Programs\AccountSwitcher, then starts it.
# A running installed copy is asked to quit first, as its Quit button does (matched by its exact
# path, never by name); it is stopped only if it hasn't gone within five seconds.
# Saved accounts live in Windows Credential Manager, so reinstalling keeps them.
# Run from the project root: powershell -File scripts\install.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
. .\scripts\env.ps1
Invoke-ReleaseBuild
if ($LASTEXITCODE -ne 0) { throw 'release build failed' }
$dest = Join-Path $env:LOCALAPPDATA 'Programs\AccountSwitcher'
$exe = Join-Path $dest 'accountswitcher.exe'
New-Item -ItemType Directory -Force $dest | Out-Null
Add-Type -Namespace AccountSwitcherInstall -Name Shell -MemberDefinition @'
[DllImport("shell32.dll", CharSet = CharSet.Unicode)] public static extern void SHChangeNotify(int e, uint f, string a, System.IntPtr b);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern System.IntPtr FindWindowW(string c, string t);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[DllImport("user32.dll")] public static extern bool PostMessageW(System.IntPtr h, uint m, System.IntPtr w, System.IntPtr l);
'@
$main = [AccountSwitcherInstall.Shell]::FindWindowW('AccountSwitcherTray', 'Local\AccountSwitcherTray')
$mainPid = [uint32]0
if ($main -ne [IntPtr]::Zero) { [AccountSwitcherInstall.Shell]::GetWindowThreadProcessId($main, [ref]$mainPid) | Out-Null }
$running = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -ieq $exe }
foreach ($p in $running) {
    if ($p.Id -eq $mainPid) {
        Write-Host "Asking the installed AccountSwitcher (PID $($p.Id)) to quit"
        [AccountSwitcherInstall.Shell]::PostMessageW($main, 0x8007, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null  # WM_APP + 7
    }
    if (-not $p.WaitForExit(5000)) {
        Write-Host "Stopping installed AccountSwitcher (PID $($p.Id))"
        Stop-Process -Id $p.Id
        $p.WaitForExit(5000) | Out-Null
    }
}
Copy-Item target\release\accountswitcher.exe $exe -Force
# Windows caches file icons by path; tell the shell this file changed.
[AccountSwitcherInstall.Shell]::SHChangeNotify(0x00002000, 0x1005, $exe, [IntPtr]::Zero)  # SHCNE_UPDATEITEM, SHCNF_PATHW | SHCNF_FLUSH
# That alone leaves the old icon in Task Manager and Start: rebuild the shell's icon cache too.
[AccountSwitcherInstall.Shell]::SHChangeNotify(0x08000000, 0x1000, $null, [IntPtr]::Zero)  # SHCNE_ASSOCCHANGED, SHCNF_FLUSH
$ie4uinit = Join-Path $env:SystemRoot 'System32\ie4uinit.exe'
# -show refreshes the shell's icons; -ClearIconCache drops the cached copies Task Manager and Start
# keep showing after an icon change. Neither restarts Explorer or opens a window.
if (Test-Path $ie4uinit) { & $ie4uinit -show; & $ie4uinit -ClearIconCache }
# Started by Explorer, as Windows starts it, so it isn't tied to this shell or whatever runs it
# (a terminal or tool that ends its child processes when it closes would take the app with it).
& (Join-Path $env:SystemRoot 'explorer.exe') $exe
$started = $null
for ($i = 0; $i -lt 20 -and -not $started; $i++) {
    Start-Sleep -Milliseconds 250
    $started = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -ieq $exe } | Select-Object -First 1
}
if (-not $started) { throw "Installed $exe, but it didn't start. Start it from the Start menu or the folder." }
Write-Host "Installed $exe ($([math]::Round((Get-Item $exe).Length / 1KB)) KB), running as PID $($started.Id)"
Write-Host "Quit it from its panel (Quit), or: Stop-Process -Id $($started.Id)"
