# CI 用：结束安装在当前用户 Programs 目录下的全部应用，直到没有剩余进程。
$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true') { throw '只能在 CI 中运行' }
$dir = Join-Path $env:LOCALAPPDATA 'Programs\'
$clean = 0
for ($i = 0; $i -lt 30 -and $clean -lt 3; $i++) {
    $p = @(Get-Process | Where-Object { $_.Path -and $_.Path.StartsWith($dir, 'OrdinalIgnoreCase') })
    if ($p.Count) {
        $clean = 0
        Write-Output ("[$i] " + (($p | ForEach-Object { "$($_.Name)($($_.Id))" }) -join ' '))
        $p | Stop-Process -Force -ErrorAction SilentlyContinue
    } else { $clean++ }
    Start-Sleep 1
}
if ($clean -lt 3) { throw '应用没有完全退出' }
