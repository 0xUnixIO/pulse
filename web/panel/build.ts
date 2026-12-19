import { $ } from "bun";
import { copyFileSync, mkdirSync, readFileSync, renameSync, writeFileSync, rmSync } from "fs";
import { basename } from "path";

// 每次构建前清空输出目录，防止旧哈希文件堆积
rmSync("./dist", { recursive: true, force: true });

// Build React app
const result = await Bun.build({
  entrypoints: ["./src/main.tsx"],
  outdir: "./dist",
  format: "esm",
  minify: true,
  splitting: true,
  target: "browser",
  sourcemap: false,
  naming: "[name]-[hash].[ext]",
});

if (!result.success) {
  for (const log of result.logs) console.error(log);
  process.exit(1);
}

const entryOutput = result.outputs.find((o) => o.kind === "entry-point");
if (!entryOutput) {
  console.error("entry-point not found in build outputs");
  process.exit(1);
}
const entryName = basename(entryOutput.path);

// 收集 Bun 输出的 CSS chunk（来自 JS 里 import 的第三方库 CSS）
const cssOutputs = result.outputs.filter((o) => o.path.endsWith(".css"));
const cssLinks = cssOutputs
  .map((o) => `  <link rel="stylesheet" href="/${basename(o.path)}">`)
  .join("\n");

// Build Tailwind CSS
await $`bunx @tailwindcss/cli -i ./src/app.css -o ./dist/app.css --minify`.quiet();

// 面板给静态文件设了一年的强缓存，所以每个文件名都要带内容哈希，发版后浏览器才会取新的
function hashed(file: string): string {
  const body = readFileSync(`./dist/${file}`);
  const hash = new Bun.CryptoHasher("sha256").update(body).digest("hex").slice(0, 10);
  const name = file.replace(/(\.[a-z0-9]+)$/, `-${hash}$1`);
  renameSync(`./dist/${file}`, `./dist/${name}`);
  return name;
}
const FONTS = {
  "geist-latin.woff2": "./node_modules/@fontsource-variable/geist/files/geist-latin-wght-normal.woff2",
  "geist-mono-latin.woff2": "./node_modules/@fontsource-variable/geist-mono/files/geist-mono-latin-wght-normal.woff2",
};
mkdirSync("./dist/fonts", { recursive: true });
let css = readFileSync("./dist/app.css", "utf-8");
for (const [name, src] of Object.entries(FONTS)) {
  copyFileSync(src, `./dist/fonts/${name}`);
  css = css.replaceAll(`/fonts/${name}`, `/${hashed(`fonts/${name}`)}`);
}
writeFileSync("./dist/app.css", css);
copyFileSync("./public/theme.js", "./dist/theme.js");
const cssName = hashed("app.css");
const themeName = hashed("theme.js");

// 生成 index.html，注入 JS 入口和 CSS
const html = readFileSync("./public/index.html", "utf-8");
writeFileSync(
  "./dist/index.html",
  html
    .replace(/src="\/main\.js"/, `src="/${entryName}"`)
    .replace(/href="\/app\.css"/, `href="/${cssName}"`)
    .replace(/src="\/theme\.js"/, `src="/${themeName}"`)
    .replace(/<\/head>/, `${cssLinks}\n</head>`),
);

console.log(`Build complete → dist/ (entry: ${entryName})`);
