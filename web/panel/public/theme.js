// 在页面渲染前套上深浅色，避免刷新时闪一下。面板的安全策略不允许内联脚本，所以单独成文件。
try {
  var t = localStorage.getItem("pulse-theme");
  if (t !== "light" && t !== "dark") t = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  document.documentElement.classList.add(t);
  document.documentElement.style.colorScheme = t;
} catch (e) {}
