import { readFileSync } from "node:fs";
import { defineConfig } from "vite";

const bridge = process.env.BRO_WEB_BRIDGE || "http://127.0.0.1:10001";
export default defineConfig({
  plugins: [
    {
      name: "font-licenses",
      generateBundle() {
        // Vite's module license list excludes files referenced only from CSS.
        const source =
          ["inter", "jetbrains-mono"]
            .map((font) =>
              readFileSync(
                new URL("./node_modules/@fontsource-variable/" + font + "/LICENSE", import.meta.url),
                "utf8",
              ).trimEnd(),
            )
            .join("\n\n") + "\n";
        this.emitFile({ type: "asset", fileName: "font-licenses.txt", source });
      },
    },
  ],
  build: { outDir: "../web", emptyOutDir: true, assetsInlineLimit: 0, license: { fileName: "licenses.txt" } },
  server: {
    host: "127.0.0.1",
    fs: { allow: ["..", "../../bro-tui/assets"] },
    proxy: {
      // Preserve Host so the bridge can compare it with the browser's Origin.
      "/api": { target: bridge, changeOrigin: false },
      "/ws": { target: bridge, changeOrigin: false, ws: true },
    },
  },
});
