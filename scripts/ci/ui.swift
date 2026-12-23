// CI 用（macOS）：像用户一样操作 AIDock 的窗口。macOS 的 WebKit 没有调试端口，所以用系统的辅助功能接口。
// 用法：ui <click|see> <文字> [秒数]。click 点按钮，see 等文字出现。
import AppKit
import ApplicationServices

let args = CommandLine.arguments
guard args.count >= 3 else { print("用法：ui <click|see> <文字> [秒数]"); exit(2) }
let (mode, text) = (args[1], args[2])
let end = Date().addingTimeInterval(args.count > 3 ? Double(args[3])! : 30)
guard AXIsProcessTrusted() else { print("没有辅助功能权限"); exit(3) }

func attr(_ e: AXUIElement, _ name: String) -> AnyObject? {
    var v: AnyObject?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}

var seen: [String] = []
func find(_ e: AXUIElement, _ depth: Int = 0) -> AXUIElement? {
    if depth > 60 { return nil }
    let role = attr(e, kAXRoleAttribute) as? String ?? ""
    let names = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].compactMap { attr(e, $0) as? String }
    seen.append(contentsOf: names.filter { !$0.isEmpty }.map { "\(role): \($0)" })
    if mode == "click" ? role == "AXButton" && names.contains(text) : names.contains(where: { $0.contains(text) }) {
        return e
    }
    for c in attr(e, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
        if let hit = find(c, depth + 1) { return hit }
    }
    return nil
}

while Date() < end {
    seen = []
    for app in NSWorkspace.shared.runningApplications where app.localizedName == "AIDock" {
        let ax = AXUIElementCreateApplication(app.processIdentifier)
        for w in attr(ax, kAXWindowsAttribute) as? [AXUIElement] ?? [] {
            guard let e = find(w) else { continue }
            if mode == "see" { print("看到：\(text)"); exit(0) }
            if AXUIElementPerformAction(e, kAXPressAction as CFString) == .success { print("已点击：\(text)"); exit(0) }
        }
    }
    Thread.sleep(forTimeInterval: 0.5)
}
print("没有找到：\(text)。窗口里有：\n" + seen.joined(separator: "\n"))
exit(1)
