// 没有脚本时两个系统的安装方式都显示；有脚本时按访问者的系统只显示一个，可以切换。
const root = document.documentElement;
const switcher = document.querySelector(".switch");

function detect() {
  const ua = navigator.userAgent;
  // iPad 会自称 Macintosh，用触摸点数区分
  if (/Android|iPhone|iPad|Mobile|HarmonyOS/i.test(ua)) return "phone";
  if (/Macintosh/.test(ua)) return navigator.maxTouchPoints > 1 ? "phone" : "macos";
  return "windows";
}

function pick(os) {
  root.dataset.show = os;
  for (const b of switcher.querySelectorAll("button")) {
    b.setAttribute("aria-pressed", String(b.dataset.pick === os));
  }
}

if (switcher) {
  const os = detect();
  switcher.hidden = false;
  document.querySelector(".phone").hidden = os !== "phone";
  pick(os === "phone" ? "windows" : os);
  switcher.addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (b) pick(b.dataset.pick);
  });
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const el = document.createElement("textarea");
    el.value = text;
    el.className = "sr";
    document.body.append(el);
    el.select();
    const ok = document.execCommand("copy");
    el.remove();
    return ok;
  }
}

for (const b of document.querySelectorAll(".copy")) {
  b.hidden = false;
  let timer;
  b.addEventListener("click", async () => {
    const code = b.parentElement.querySelector("code");
    const ok = await copy(code.textContent);
    // 复制不了就选中，让用户自己按快捷键
    if (!ok) getSelection().selectAllChildren(code);
    b.textContent = ok ? "已复制" : "请按复制键";
    document.getElementById("copied").textContent = ok ? "命令已复制" : "没能自动复制，命令已选中";
    clearTimeout(timer);
    timer = setTimeout(() => (b.textContent = "复制"), 2000);
  });
}
