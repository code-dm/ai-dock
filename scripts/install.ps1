# AIDock Windows 安装脚本（兼容 Windows PowerShell 5.1 与 PowerShell 7）
#
#   irm https://get.__AIDOCK_DOMAIN__/install.ps1 | iex
#   cmd 中：powershell -ExecutionPolicy Bypass -c "irm https://get.__AIDOCK_DOMAIN__/install.ps1 | iex"
#
# 带参数运行：
#   & ([scriptblock]::Create((irm https://get.__AIDOCK_DOMAIN__/install.ps1))) -Version 0.2.0
#   & ([scriptblock]::Create((irm https://get.__AIDOCK_DOMAIN__/install.ps1))) -Uninstall [-Purge]
#
# 也可以用环境变量：AIDOCK_VERSION、AIDOCK_MIRROR。
#
# 约定与 crates/aidock-core/src/paths.rs 保持一致：
#   %USERPROFILE%\.aidock\bin\aidock.cmd，用户 PATH 中写入 %USERPROFILE%\.aidock\bin（REG_EXPAND_SZ）。
#
# 注意：
# * 通过 irm | iex 运行时，脚本里不能调用 exit（会关闭用户的 PowerShell 窗口），出错时只输出信息并返回。
#   CI 中可设 AIDOCK_EXIT_ON_ERROR=1 让脚本以非零状态退出。
# * 服务器必须以 "Content-Type: text/plain; charset=utf-8" 提供本文件，否则 PowerShell 5.1 会把中文解码成乱码。

param(
    [string]$Version = $env:AIDOCK_VERSION,
    [string]$Mirror = $env:AIDOCK_MIRROR,
    [switch]$NoLaunch,
    [switch]$Uninstall,
    [switch]$Purge,
    [switch]$Quiet
)

function Invoke-AIDockInstaller {
    param(
        [string]$Version,
        [string]$Mirror,
        [bool]$NoLaunch,
        [bool]$Uninstall,
        [bool]$Purge,
        [bool]$Quiet
    )

    Set-StrictMode -Version 3.0
    $ErrorActionPreference = 'Stop'
    # PowerShell 5.1 的进度条会让 Invoke-WebRequest 慢很多
    $ProgressPreference = 'SilentlyContinue'

    # 发布时由 CI 替换为我方代码签名证书的 Subject；没有证书时替换为 none，只核对 SHA-256。
    # 未替换时拒绝安装（开发测试可设 AIDOCK_ALLOW_UNSIGNED=1）。
    $ExpectedSubject = '__AIDOCK_AUTHENTICODE_SUBJECT__'
    # 域名在发布时由 CI 填入（cargo xtask scripts）；没有填入时必须用 -Mirror 指定下载地址
    $DefaultMirror = 'https://dl.__AIDOCK_DOMAIN__/aidock'
    $SupportUrl = 'https://__AIDOCK_DOMAIN__/help'
    $MinBuild = 17763          # Windows 10 1809
    $MinBuildArm64 = 22000     # Windows 11：ARM 电脑运行 x64 程序需要 Windows 11
    $AppExe = 'AIDock.exe'
    $PathEntry = '%USERPROFILE%\.aidock\bin'

    function Say([string]$Message) {
        if (-not $Quiet) { Write-Host $Message }
    }

    function Fail([string]$Message) {
        # 用异常跳出，由最外层统一输出
        throw [System.InvalidOperationException]::new($Message)
    }

    function Get-AIDockHome { Join-Path $env:USERPROFILE '.aidock' }

    function Save-Url([string]$Url, [string]$OutFile) {
        $attempt = 0
        while ($true) {
            $attempt++
            try {
                Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing -TimeoutSec 600
                return
            } catch {
                if ($attempt -ge 3) { throw }
                Start-Sleep -Seconds (2 * $attempt)
            }
        }
    }

    function Test-System {
        if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
            Fail '这个脚本只用于 Windows。macOS 请在终端中运行：curl -fsSL https://get.__AIDOCK_DOMAIN__/install.sh | sh'
        }
        if ($PSVersionTable.PSVersion.Major -lt 5) {
            Fail "需要 PowerShell 5.1 或更高版本，当前为 $($PSVersionTable.PSVersion)"
        }
        $build = [Environment]::OSVersion.Version.Build
        if ($build -lt $MinBuild) {
            Fail "AIDock 需要 Windows 10 1809 或更高版本（当前系统版本号 $build）"
        }
        $arch = $env:PROCESSOR_ARCHITEW6432
        if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
        switch ($arch) {
            'AMD64' { }
            'ARM64' {
                if ($build -lt $MinBuildArm64) {
                    Fail 'ARM 版 Windows 需要 Windows 11 才能运行 AIDock'
                }
            }
            default { Fail "不支持的处理器架构：$arch" }
        }
    }

    function Find-InstallDir {
        $default = Join-Path $env:LOCALAPPDATA 'AIDock'
        if (Test-Path (Join-Path $default $AppExe)) { return $default }
        $roots = @(
            'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
            'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
            'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
        )
        foreach ($root in $roots) {
            if (-not (Test-Path $root)) { continue }
            foreach ($key in Get-ChildItem $root -ErrorAction SilentlyContinue) {
                $props = Get-ItemProperty $key.PSPath -ErrorAction SilentlyContinue
                if ($null -eq $props) { continue }
                $name = $props.PSObject.Properties['DisplayName']
                if ($null -eq $name -or $name.Value -ne 'AIDock') { continue }
                $loc = $props.PSObject.Properties['InstallLocation']
                if ($null -ne $loc -and $loc.Value -and (Test-Path (Join-Path $loc.Value.Trim('"') $AppExe))) {
                    return $loc.Value.Trim('"')
                }
            }
        }
        return $null
    }

    function Stop-RunningApp {
        $procs = @(Get-Process -Name 'AIDock' -ErrorAction SilentlyContinue)
        if ($procs.Count -eq 0) { return }
        Say '正在关闭正在运行的 AIDock…'
        foreach ($p in $procs) { [void]$p.CloseMainWindow() }
        for ($i = 0; $i -lt 10; $i++) {
            if (@(Get-Process -Name 'AIDock' -ErrorAction SilentlyContinue).Count -eq 0) { return }
            Start-Sleep -Seconds 1
        }
        # 窗口还开着，说明它在询问用户（例如正在安装工具，确定要退出吗），不能强行结束
        $left = @(Get-Process -Name 'AIDock' -ErrorAction SilentlyContinue)
        if (@($left | Where-Object { $_.MainWindowHandle -ne 0 }).Count) {
            Fail 'AIDock 仍在运行，可能正在安装工具。请等它完成并退出 AIDock 后再重试'
        }
        $left | Stop-Process -Force -ErrorAction SilentlyContinue
    }

    function Test-InstallerSignature([string]$File) {
        if ($ExpectedSubject.StartsWith('__AIDOCK_')) {
            if ($env:AIDOCK_ALLOW_UNSIGNED -eq '1') {
                Write-Warning '开发模式：跳过签名校验'
                return
            }
            Fail '此脚本未经发布流程处理（缺少签名信息），请从官网获取安装命令'
        }
        if ($ExpectedSubject -eq 'none') { return }
        $sig = Get-AuthenticodeSignature -FilePath $File
        if ($sig.Status -ne 'Valid') {
            Fail "安装包签名无效（$($sig.Status)），可能已损坏或被篡改"
        }
        if ($sig.SignerCertificate.Subject -notlike "*$ExpectedSubject*") {
            Fail "安装包的发布者不符（$($sig.SignerCertificate.Subject)），已停止安装"
        }
    }

    # ---- 用户 PATH（与 paths.rs 一致：读原始值，写 REG_EXPAND_SZ） ----

    function Get-RawUserPath {
        $key = Get-Item 'HKCU:\Environment'
        return [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    }

    function Set-RawUserPath([string]$Value) {
        Set-ItemProperty -Path 'HKCU:\Environment' -Name 'Path' -Value $Value -Type ExpandString
        # 借助 SetEnvironmentVariable 广播 WM_SETTINGCHANGE，新开的终端即可生效
        [Environment]::SetEnvironmentVariable('AIDOCK_PATH_REFRESH', '1', 'User')
        [Environment]::SetEnvironmentVariable('AIDOCK_PATH_REFRESH', $null, 'User')
    }

    function Test-SameDir([string]$A, [string]$B) {
        $norm = { param($s) $s.Trim().TrimEnd('\', '/').ToLowerInvariant() }
        return (& $norm $A) -eq (& $norm $B)
    }

    function Test-AIDockPathEntry([string]$Entry) {
        $expanded = Join-Path (Get-AIDockHome) 'bin'
        return (Test-SameDir $Entry $PathEntry) -or (Test-SameDir $Entry $expanded)
    }

    function Add-UserPath {
        $current = Get-RawUserPath
        $entries = @($current -split ';' | Where-Object { $_.Trim() -ne '' })
        foreach ($e in $entries) {
            if (Test-AIDockPathEntry $e) { return }
        }
        Set-RawUserPath ((@($entries) + $PathEntry) -join ';')
    }

    function Remove-UserPath {
        $current = Get-RawUserPath
        $entries = @($current -split ';' | Where-Object { $_.Trim() -ne '' })
        $kept = @($entries | Where-Object { -not (Test-AIDockPathEntry $_) })
        if ($kept.Count -ne $entries.Count) { Set-RawUserPath ($kept -join ';') }
    }

    function Install-Cli([string]$InstallDir) {
        $cli = Join-Path $InstallDir 'aidock-cli.exe'
        if (-not (Test-Path $cli)) {
            Write-Warning '安装包中没有找到 aidock 命令，跳过命令行工具安装'
            return
        }
        $bin = Join-Path (Get-AIDockHome) 'bin'
        New-Item -ItemType Directory -Force -Path $bin | Out-Null
        # 只写 ASCII：cmd 按系统代码页读取 .cmd 文件，中文用户名的绝对路径会乱码
        $local = $env:LOCALAPPDATA.TrimEnd('\')
        $target = $cli
        if ($cli.StartsWith($local + '\', [StringComparison]::OrdinalIgnoreCase)) {
            $target = '%LOCALAPPDATA%' + $cli.Substring($local.Length)
        }
        [IO.File]::WriteAllText((Join-Path $bin 'aidock.cmd'), "@`"$target`" %*`r`n", [Text.Encoding]::ASCII)
        Add-UserPath
    }

    function Install-AIDock {
        Test-System
        if (-not $Mirror) { $Mirror = $DefaultMirror }
        if ($Mirror.Contains('__AIDOCK_')) { Fail '这个脚本还没有正式发布，请用 -Mirror 指定下载地址' }
        $Mirror = $Mirror.TrimEnd('/')
        if (-not $Mirror.StartsWith('https://')) { Fail "下载地址必须使用 https：$Mirror" }

        # TLS 1.2：Windows PowerShell 5.1 默认可能只启用了 TLS 1.0
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

        $tmp = Join-Path ([IO.Path]::GetTempPath()) ("aidock-install-" + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $tmp | Out-Null
        try {
            if (-not $Version) {
                Say '正在查询最新版本…'
                try { Save-Url "$Mirror/LATEST" (Join-Path $tmp 'LATEST') }
                catch { Fail "无法连接下载服务器（$Mirror），请检查网络后重试" }
                $Version = (Get-Content -Raw (Join-Path $tmp 'LATEST')).Trim()
            }
            if ($Version -notmatch '^\d+\.\d+\.\d+$') { Fail "版本号无效：$Version" }

            $name = "AIDock_${Version}_x64-setup.exe"
            $url = "$Mirror/v$Version/$name"
            $exe = Join-Path $tmp $name
            Say "正在下载 AIDock $Version …"
            try { Save-Url $url $exe } catch { Fail "下载失败：$url" }
            try { Save-Url "$url.sha256" "$exe.sha256" } catch { Fail "下载校验文件失败：$url.sha256" }

            Say '正在验证安装包…'
            $expected = ((Get-Content -Raw "$exe.sha256").Trim() -split '\s+')[0].ToLowerInvariant()
            $actual = (Get-FileHash -Algorithm SHA256 -Path $exe).Hash.ToLowerInvariant()
            if (-not $expected -or $expected -ne $actual) { Fail '安装包校验失败（文件可能下载不完整），请重试' }
            Test-InstallerSignature $exe

            Stop-RunningApp
            Say '正在安装…'
            $proc = Start-Process -FilePath $exe -ArgumentList '/S' -Wait -PassThru
            if ($proc.ExitCode -ne 0) { Fail "安装程序返回错误（代码 $($proc.ExitCode)）" }

            $dir = Find-InstallDir
            if (-not $dir) { Fail '安装后没有找到 AIDock，请重试或联系客服' }
            Install-Cli $dir

            Say ''
            Say "✓ AIDock $Version 已安装到 $dir"
            Say '  命令行工具：重新打开终端后即可使用 aidock 命令'
            if (-not $NoLaunch) { Start-Process -FilePath (Join-Path $dir $AppExe) }
        } finally {
            Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
        }
    }

    function Uninstall-AIDock {
        Test-System
        Stop-RunningApp
        $dir = Find-InstallDir
        if ($dir) {
            $uninstaller = Join-Path $dir 'uninstall.exe'
            if (Test-Path $uninstaller) {
                $proc = Start-Process -FilePath $uninstaller -ArgumentList '/S' -Wait -PassThru
                if ($proc.ExitCode -ne 0) { Fail "卸载程序返回错误（代码 $($proc.ExitCode)）" }
            } else {
                Fail "没有找到卸载程序：$uninstaller"
            }
            Say "已卸载 $dir"
        }
        Remove-Item -Force (Join-Path (Get-AIDockHome) 'bin\aidock.cmd') -ErrorAction SilentlyContinue
        Remove-UserPath
        if ($Purge) {
            Remove-Item -Recurse -Force (Get-AIDockHome) -ErrorAction SilentlyContinue
            Say '已删除 %USERPROFILE%\.aidock'
        }
        Say '✓ AIDock 已卸载'
    }

    try {
        if ($Uninstall) { Uninstall-AIDock | Out-Null } else { Install-AIDock | Out-Null }
        return $true
    } catch {
        Write-Host ''
        $action = if ($Uninstall) { '卸载' } else { '安装' }
        Write-Host "${action}失败：$($_.Exception.Message)" -ForegroundColor Red
        Write-Host "如需帮助，请访问 $SupportUrl ，或联系客服并附上以上信息。"
        return $false
    }
}

# 整个逻辑在函数中、最后才调用：下载不完整时不会执行半截脚本。
$aidockOk = Invoke-AIDockInstaller -Version $Version -Mirror $Mirror -NoLaunch:$NoLaunch.IsPresent `
    -Uninstall:$Uninstall.IsPresent -Purge:$Purge.IsPresent -Quiet:$Quiet.IsPresent
if (-not $aidockOk -and $env:AIDOCK_EXIT_ON_ERROR -eq '1') { exit 1 }
