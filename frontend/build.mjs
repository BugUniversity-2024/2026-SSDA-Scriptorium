// Bundles src/editor.js into ../src/view/static/editor.js.
//
// Bare imports ("yjs", "@codemirror/view", ...) are resolved by Node's own ESM resolver rather
// than esbuild's. esbuild obeys any Yarn Plug'n'Play manifest it finds in a parent directory
// (for example a stray ~/.pnp.cjs) and then refuses this package's node_modules; Node does not.
// The npm script runs Node with --conditions=browser so packages resolve to their browser builds.
import { build } from "esbuild";

const nodeResolve = {
  name: "node-resolve",
  setup(b) {
    b.onResolve({ filter: /^[^./]/ }, (args) => ({
      path: new URL(import.meta.resolve(args.path)).pathname,
    }));
  },
};

await build({
  entryPoints: ["src/editor.js"],
  bundle: true,
  format: "esm",
  minify: process.env.SCRIPTORIUM_EDITOR_DEBUG !== "1",
  target: "es2020",
  legalComments: "external",
  outfile: "../src/view/static/editor.js",
  plugins: [nodeResolve],
  logLevel: "info",
});

// Licence notices of every bundled package, shipped next to the bundle.
import { readdirSync, readFileSync, existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const packages = [];
for (const entry of readdirSync("node_modules")) {
  if (entry.startsWith(".") || entry === "esbuild" || entry === "@esbuild") continue;
  const dirs = entry.startsWith("@")
    ? readdirSync(join("node_modules", entry)).map((sub) => join(entry, sub))
    : [entry];
  packages.push(...dirs);
}
const notices = packages.sort().map((name) => {
  const dir = join("node_modules", name);
  const meta = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const file = ["LICENSE", "LICENSE.md", "LICENSE.txt", "license"].map((f) => join(dir, f)).find(existsSync);
  const text = file ? readFileSync(file, "utf8").trim() : `License: ${meta.license}`;
  return `${meta.name} ${meta.version} (${meta.license})\n\n${text}\n`;
});
writeFileSync(
  "../src/view/static/editor.js.LICENSES.txt",
  `Third-party code bundled in editor.js\n\n${notices.join("\n" + "-".repeat(72) + "\n\n")}`,
);
