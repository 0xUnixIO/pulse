import { Marked } from "marked";
import DOMPurify from "dompurify";

// 工单与公告的 markdown 由用户或其他管理员撰写，渲染成 HTML 前必须清洗：
// marked 原样保留内嵌 HTML（如 <img onerror>）和 javascript: 链接，直接塞进
// dangerouslySetInnerHTML 就是存储型 XSS——管理员打开一条工单即泄露登录 token。
//
// 用独立的 Marked 实例，避免依赖某个路由模块对全局 marked 的 setOptions。
const md = new Marked({ gfm: true, breaks: true });

// 链接一律新标签页打开，并切断 window.opener。
DOMPurify.addHook("afterSanitizeAttributes", (node) => {
  if (node.tagName === "A" && node.hasAttribute("href")) {
    node.setAttribute("target", "_blank");
    node.setAttribute("rel", "noopener noreferrer");
  }
});

export function renderMarkdown(src: string | null | undefined): string {
  const html = md.parse(src ?? "", { async: false }) as string;
  return DOMPurify.sanitize(html, { USE_PROFILES: { html: true } });
}
