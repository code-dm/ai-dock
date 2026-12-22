# CI 用（Windows）：像用户一样运行一行安装命令，检查安装、升级、出错、卸载。
# 会改动所在的电脑，只在 CI 的临时机器上运行。用法：install-ps1-e2e.ps1 <发布目录> <旧版本> <新版本>
param([string]$Dir, [string]$Old, [string]$New)
$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true') { throw '只能在 CI 中运行' }
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$url = 'https://get.aidock.test/install.ps1'
$home0 = Join-Path $env:USERPROFILE '.aidock'
$app = Join-Path $env:LOCALAPPDATA 'AIDock'
$watch = [Diagnostics.Stopwatch]::StartNew()
$script:out = ''

function Step($s) { Write-Host "`n[$([int]$watch.Elapsed.TotalSeconds)s] $s" }
function Fail($s) { Write-Host $script:out; throw $s }
# 每次都在新的 PowerShell 窗口里运行；最后一行能打印出来，说明脚本出错时没有关掉用户的窗口
function Run($shell, $command, [switch]$Show) {
    $c = "[Console]::OutputEncoding = New-Object Text.UTF8Encoding `$false; $command; Write-Output 'window-still-open'"
    $script:out = (& $shell -NoProfile -ExecutionPolicy Bypass -Command $c 2>&1 | Out-String)
    if ($Show) { Write-Host $script:out }
    if (-not $script:out.Contains('window-still-open')) { Fail '脚本关掉了用户的窗口' }
}
function Says($s) { if (-not $script:out.Contains($s)) { Fail "输出里没有：$s" } }
function RawPath { (Get-Item 'HKCU:\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
function Version { (Get-Item (Join-Path $app 'AIDock.exe')).VersionInfo.ProductVersion }
function Wait-App {
    for ($i = 0; $i -lt 20; $i++) {
        $p = Get-Process AIDock -ErrorAction SilentlyContinue | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1
        if ($p) { return $p.Id }
        Start-Sleep 1
    }
    Fail 'AIDock 没有打开'
}
# 新开的终端：PATH 从注册表重新读取
function In-NewTerminal($command) {
    $p = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    $keep = $env:Path; $env:Path = $p
    try { $script:out = (cmd /d /c $command 2>&1 | Out-String); if ($LASTEXITCODE) { Fail "$command 失败" } } finally { $env:Path = $keep }
    Write-Host $script:out.Trim()
}
function Assert-Clean {
    if (Get-ChildItem ([IO.Path]::GetTempPath()) -Filter 'aidock-install-*') { Fail '留下了临时文件' }
}

# 末尾多余的分号不影响使用，安装脚本会顺手去掉
$pathBefore = (RawPath).TrimEnd(';')
foreach ($shell in 'powershell', 'pwsh') {
    Step "${shell}：没有正式签名时拒绝安装"
    $env:AIDOCK_ALLOW_UNSIGNED = ''
    Run $shell "irm $url | iex"
    Says '安装失败：此脚本未经发布流程处理'
    if (Test-Path $app) { Fail '拒绝安装后留下了应用' }
    Assert-Clean
    $env:AIDOCK_ALLOW_UNSIGNED = '1'

    Step "${shell}：全新安装旧版本 $Old，装完自动打开"
    Run $shell "& ([scriptblock]::Create((irm $url))) -Version $Old" -Show
    Says "已安装到 $app"
    if ((Version) -ne $Old) { Fail "版本不对：$(Version)" }
    $first = Wait-App
    In-NewTerminal 'aidock --version'
    $want = (@($pathBefore, '%USERPROFILE%\.aidock\bin') | Where-Object { $_ }) -join ';'
    if ((RawPath) -ne $want) { Fail "PATH 不对：$(RawPath)" }
    Assert-Clean

    Step "${shell}：AIDock 开着的时候升级到最新版 $New"
    Run $shell "irm $url | iex" -Show
    Says '正在关闭正在运行的 AIDock'
    if ((Version) -ne $New) { Fail "没有升级到 ${New}：$(Version)" }
    if ((Wait-App) -eq $first) { Fail '旧版本还在运行' }
    if (([regex]::Matches((RawPath), 'aidock')).Count -ne 1) { Fail 'PATH 重复写入' }
    Assert-Clean

    Step "${shell}：安装包损坏、版本不存在、连不上服务器时，保留已装好的版本"
    $sum = Join-Path $Dir "release/v$Old/AIDock_${Old}_x64-setup.exe.sha256"
    Copy-Item $sum "$sum.bak"
    Set-Content $sum ('0' * 64 + '  x')
    Run $shell "& ([scriptblock]::Create((irm $url))) -Version $Old"
    Says '安装包校验失败'
    Move-Item -Force "$sum.bak" $sum
    Run $shell "& ([scriptblock]::Create((irm $url))) -Version 9.9.9"
    Says '下载失败'
    Run $shell "& ([scriptblock]::Create((irm $url))) -Mirror https://nope.aidock.test/aidock"
    Says '无法连接下载服务器'
    if ((Version) -ne $New) { Fail '出错后已装好的版本变了' }
    Assert-Clean

    Step "${shell}：卸载"
    New-Item -ItemType File -Force (Join-Path $home0 'bin\keep') | Out-Null
    Run $shell "& ([scriptblock]::Create((irm $url))) -Uninstall" -Show
    if (Test-Path (Join-Path $app 'AIDock.exe')) { Fail '应用还在' }
    if (Get-Process AIDock -ErrorAction SilentlyContinue) { Fail '卸载后还在运行' }
    if (Test-Path (Join-Path $home0 'bin\aidock.cmd')) { Fail '命令还在' }
    if (-not (Test-Path (Join-Path $home0 'bin\keep'))) { Fail '删掉了用户的命令行工具' }
    if ((RawPath) -ne $pathBefore) { Fail "PATH 没有恢复：$(RawPath)" }
    Run $shell "& ([scriptblock]::Create((irm $url))) -Uninstall -Purge"
    if (Test-Path $home0) { Fail '没有删干净' }
}

Step '用户名是中文的普通用户（不是管理员）'
$name = '测试用户'
$plain = 'Ci-' + [Guid]::NewGuid().ToString('N')
$pass = ConvertTo-SecureString $plain -AsPlainText -Force
New-LocalUser $name -Password $pass | Out-Null
Add-LocalGroupMember -SID S-1-5-32-545 -Member $name -ErrorAction SilentlyContinue
$share = Join-Path $env:PUBLIC 'aidock-test'
New-Item -ItemType Directory -Force $share | Out-Null
icacls $share /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
$inner = @"
`$env:AIDOCK_ALLOW_UNSIGNED = '1'
& { & ([scriptblock]::Create((irm $url))) -NoLaunch
  `$env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
  Set-Location `$env:USERPROFILE
  "USERPROFILE=`$env:USERPROFILE"
  "PATH=" + [Environment]::GetEnvironmentVariable('Path', 'User')
  cmd /d /c "aidock --version"
  cmd /d /c "aidock list"
  "code=`$LASTEXITCODE"
  & ([scriptblock]::Create((irm $url))) -Uninstall -Purge
  "left=`$(Test-Path (Join-Path `$env:LOCALAPPDATA 'AIDock\AIDock.exe'))"
} *>&1 | Out-File -Encoding utf8 '$share\log.txt'
"@
# 带 BOM：PowerShell 5.1 按系统代码页读取没有 BOM 的脚本
[IO.File]::WriteAllText("$share\run.ps1", $inner, [Text.UTF8Encoding]::new($true))
$cred = [pscredential]::new("$env:COMPUTERNAME\$name", $pass)
$ps = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
$p = Start-Process $ps -Credential $cred -LoadUserProfile -UseNewEnvironment -WorkingDirectory $share -PassThru `
    -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "$share\run.ps1"
if (-not $p.WaitForExit(180000)) { $p.Kill(); Fail '超时' }
$script:out = Get-Content -Raw -Encoding utf8 "$share\log.txt"
Write-Host $script:out
Says "\$name"
Says '已安装到'
Says 'aidock 0.'
Says 'code=0'
Says 'AIDock 已卸载'
Says 'left=False'
Step '全部通过'
