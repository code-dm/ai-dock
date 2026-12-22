# install.ps1 中 PATH 与 aidock.cmd 相关逻辑的测试（不依赖 Pester，Linux / Windows 的 pwsh 均可运行）
#   pwsh -NoProfile -File scripts/tests/install-ps1.tests.ps1
#
# 从脚本 AST 中取出内部函数单独定义，并用假的注册表读写替换 Get-RawUserPath / Set-RawUserPath。

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$scriptPath = Join-Path $PSScriptRoot '..' 'install.ps1'
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$null, [ref]$null)
$wanted = 'Get-AIDockHome', 'Test-SameDir', 'Test-AIDockPathEntry', 'Add-UserPath', 'Remove-UserPath', 'Install-Cli'
$defs = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $wanted -contains $n.Name }, $true)
foreach ($d in $defs) { . ([scriptblock]::Create($d.Extent.Text)) }

# 与 install.ps1 中的常量一致
$PathEntry = '%USERPROFILE%\.aidock\bin'
$Quiet = $true
function Say([string]$m) { }

$script:fakePath = ''
$script:writes = 0
function Get-RawUserPath { $script:fakePath }
function Set-RawUserPath([string]$v) { $script:fakePath = $v; $script:writes++ }

# 按 Windows 语义拼路径（在 Linux 上运行测试时，原生 Join-Path 用的是 /）
function Join-Path { param([string]$Path, [string]$ChildPath) "$Path\$ChildPath" }
function Test-Path { param([string]$Path) [IO.File]::Exists($Path) -or [IO.File]::Exists($Path.Replace('\', '/')) -or [IO.Directory]::Exists($Path) }

$failures = 0
function Check([string]$name, $actual, $expected) {
    if ($actual -ceq $expected) { Write-Host "ok   $name" }
    else { Write-Host "FAIL $name`n     期望：$expected`n     实际：$actual"; $script:failures++ }
}

$root = [IO.Path]::Combine([IO.Path]::GetTempPath(), "aidock-ps-test-" + [Guid]::NewGuid().ToString('N'))
$env:USERPROFILE = "$root\李雷"
$env:LOCALAPPDATA = "$($env:USERPROFILE)\AppData\Local"

try {
    # PATH：加入、幂等、识别已展开的绝对路径、移除
    $script:fakePath = 'C:\a;C:\b;'
    Add-UserPath
    Check 'PATH 加入变量形式条目' $script:fakePath 'C:\a;C:\b;%USERPROFILE%\.aidock\bin'
    Add-UserPath
    Check 'PATH 重复加入无变化' $script:writes 1

    $script:fakePath = "C:\a;$($env:USERPROFILE)\.aidock\bin\"
    $script:writes = 0
    Add-UserPath
    Check 'PATH 已有绝对路径时不重复加入' $script:writes 0

    $script:fakePath = 'C:\a;%userprofile%\.aidock\bin;C:\b'
    Remove-UserPath
    Check 'PATH 移除（大小写不敏感）' $script:fakePath 'C:\a;C:\b'

    # aidock.cmd：在 LOCALAPPDATA 下时只写 ASCII 的变量形式
    New-Item -ItemType File -Force -Path "$($env:LOCALAPPDATA)\AIDock\aidock-cli.exe" | Out-Null
    $script:fakePath = ''
    Install-Cli "$($env:LOCALAPPDATA)\AIDock"
    $shimFile = "$($env:USERPROFILE)\.aidock\bin\aidock.cmd"
    $bytes = [IO.File]::ReadAllBytes($shimFile)
    $text = [Text.Encoding]::ASCII.GetString($bytes)
    Check 'aidock.cmd 内容' $text "@`"%LOCALAPPDATA%\AIDock\aidock-cli.exe`" %*`r`n"
    Check 'aidock.cmd 只含 ASCII' (@($bytes | Where-Object { $_ -gt 127 }).Count) 0
    Check 'Install-Cli 同时加入 PATH' $script:fakePath '%USERPROFILE%\.aidock\bin'
} finally {
    Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
    Get-ChildItem ([IO.Path]::GetTempPath()) -Filter 'aidock-ps-test-*' -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures) { Write-Host "$failures 项失败"; exit 1 }
Write-Host '全部通过'
