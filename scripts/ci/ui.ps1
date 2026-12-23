# CI 用（Windows，PowerShell 7）：像用户一样操作 AIDock 的窗口。正式版没有调试端口，所以用系统的 UI 自动化接口。
# 用法：ui.ps1 <click|see> <文字> [秒数]。click 点按钮，see 等文字出现。
param([string]$Mode, [string]$Text, [int]$Seconds = 30)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$Tree = [System.Windows.Automation.TreeScope]
$end = (Get-Date).AddSeconds($Seconds)
$seen = @()
while ((Get-Date) -lt $end) {
    foreach ($p in @(Get-Process AIDock -ErrorAction Ignore | Where-Object { $_.MainWindowHandle -ne 0 })) {
        try {
            $all = @($A::FromHandle($p.MainWindowHandle).FindAll($Tree::Descendants, [System.Windows.Automation.Condition]::TrueCondition))
            $seen = @($all | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName): $($_.Current.Name)" })
            foreach ($e in $all) {
                if ($Mode -eq 'see' -and $e.Current.Name.Contains($Text)) { "看到：$Text"; exit 0 }
                if ($Mode -eq 'click' -and $e.Current.Name -eq $Text -and $e.Current.IsEnabled -and
                    $e.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button) {
                    $e.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
                    "已点击：$Text"; exit 0
                }
            }
        } catch { $seen = @("读取窗口出错：$_") } # 窗口内容正在变化，再试一次
    }
    Start-Sleep -Milliseconds 500
}
"没有找到：$Text。窗口里有："; $seen
exit 1
