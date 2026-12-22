# CI 用：界面测试连不上窗口时，收集进程、窗口和整个屏幕的截图。
param([Parameter(Mandatory)][string]$Shot)
$ErrorActionPreference = 'Continue'

'--- AIDock 进程'
Get-Process AIDock -ErrorAction SilentlyContinue |
    Format-List Id, Responding, MainWindowTitle, MainWindowHandle | Out-String
'--- WebView2 进程'
Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" |
    ForEach-Object { $_.CommandLine.Substring(0, [Math]::Min(600, $_.CommandLine.Length)) }
'--- 监听的端口'
Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
    Where-Object LocalPort -EQ 9333 | Format-Table LocalAddress, LocalPort, OwningProcess | Out-String
'--- 最近的程序错误'
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Level = 2; StartTime = (Get-Date).AddMinutes(-5) } -ErrorAction SilentlyContinue |
    Select-Object -First 5 | ForEach-Object { $_.Message }

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = [System.Drawing.Bitmap]::new($b.Width, $b.Height)
[System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save([IO.Path]::GetFullPath($Shot, $PWD.Path))
