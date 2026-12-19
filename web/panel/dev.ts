import { $ } from "bun";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync, rmSync, watch } from "fs";
import { basename } from "path";

const BACKEND = "http://localhost:8080";
const PORT = 3000;

// ── Build helpers ─────────────────────────────────────────────────

const FONTS = {
  "geist-latin.woff2": "./node_modules/@fontsource-variable/geist/files/geist-latin-wght-normal.woff2",
  "geist-mono-latin.woff2": "./node_modules/@fontsource-variable/geist-mono/files/geist-mono-latin-wght-normal.woff2",
};

let firstBuild = true;

async function buildAll(): Promise<boolean> {
  // 首次启动时清空 dist，防止历史哈希 chunk 堆积
  if (firstBuild) {
    rmSync("./dist", { recursive: true, force: true });
    firstBuild = false;
  }

  const start = performance.now();

  const result = await Bun.build({
    entrypoints: ["./src/main.tsx"],
    outdir: "./dist",
    format: "esm",
    minify: false,
    splitting: true,
    target: "browser",
    sourcemap: "linked",
    naming: "[name]-[hash].[ext]",
  });

  if (!result.success) {
    for (const log of result.logs) console.error(log);
    return false;
  }

  const entryOutput = result.outputs.find((o) => o.kind === "entry-point");
  if (!entryOutput) {
    console.error("entry-point not found in build outputs");
    return false;
  }
  const entryName = basename(entryOutput.path);

  const cssOutputs = result.outputs.filter((o) => o.path.endsWith(".css"));
  const cssLinks = cssOutputs
    .map((o) => `  <link rel="stylesheet" href="/${basename(o.path)}">`)
    .join("\n");

  // stderr: "inherit" 让 Tailwind 的报错直接输出，便于调试
  await $`bunx @tailwindcss/cli -i ./src/app.css -o ./dist/app.css --minify`
    .quiet()
    .nothrow();

  mkdirSync("./dist/fonts", { recursive: true });
  for (const [name, src] of Object.entries(FONTS)) copyFileSync(src, `./dist/fonts/${name}`);
  copyFileSync("./public/theme.js", "./dist/theme.js");
  const html = readFileSync("./public/index.html", "utf-8");
  writeFileSync(
    "./dist/index.html",
    html
      .replace(/src="\/main\.js"/, `src="/${entryName}"`)
      .replace(/<\/head>/, `${cssLinks}\n</head>`),
  );

  console.log(`\x1b[32m✓\x1b[0m Built in ${(performance.now() - start).toFixed(0)}ms`);
  return true;
}

// ── Initial build ─────────────────────────────────────────────────

await buildAll();

// ── File watcher ──────────────────────────────────────────────────

let debounce: ReturnType<typeof setTimeout> | null = null;
let building = false;

function scheduleRebuild() {
  if (debounce) clearTimeout(debounce);
  debounce = setTimeout(async () => {
    if (building) return;
    building = true;
    console.log("\x1b[36m⟳\x1b[0m Rebuilding...");
    try {
      await buildAll();
    } finally {
      building = false;
    }
  }, 200);
}

for (const dir of ["./src", "./public"]) {
  watch(dir, { recursive: true }, (_event, filename) => {
    if (filename && !filename.includes("node_modules")) {
      scheduleRebuild();
    }
  });
}

// ── Dev server ────────────────────────────────────────────────────

const backendHost = new URL(BACKEND).host;

Bun.serve({
  port: PORT,
  idleTimeout: 0,
  async fetch(req) {
    const url = new URL(req.url);

    // 接口请求转给本机面板
    // 商店的接口路径和商店页面同前缀，只按精确路径转发；/shop、/shop/success 仍是前端页面
    const shopApi = ["/shop/plans", "/shop/checkout", "/webhook/stripe"].includes(url.pathname);
    if (shopApi || url.pathname.startsWith("/v1/") || url.pathname.startsWith("/sub/")) {
      const target = new URL(url.pathname + url.search, BACKEND);
      try {
        const proxyHeaders = new Headers(req.headers);
        proxyHeaders.set("Host", backendHost);
        const res = await fetch(target.toString(), {
          method: req.method,
          headers: proxyHeaders,
          body: req.body,
          redirect: "manual",
          signal: AbortSignal.timeout(30_000),
        });
        // 面板会压缩响应；Bun 取回时已经解压，但头里还写着 gzip，原样转给浏览器会解压失败
        const headers = new Headers(res.headers);
        headers.delete("content-encoding");
        headers.delete("content-length");
        return new Response(res.body, { status: res.status, statusText: res.statusText, headers });
      } catch (err) {
        if (err instanceof Error && err.name === "TimeoutError") {
          return Response.json({ error: "Request timed out" }, { status: 504 });
        }
        return Response.json({ error: "Backend unavailable" }, { status: 502 });
      }
    }

    // Serve static files from dist/
    const filePath = `./dist${url.pathname === "/" ? "/index.html" : url.pathname}`;
    const file = Bun.file(filePath);
    if (await file.exists()) return new Response(file);

    // SPA fallback — serve index.html for all other routes
    return new Response(Bun.file("./dist/index.html"));
  },
});

console.log(`Dev server → http://localhost:${PORT} (watching src/ for changes)`);
