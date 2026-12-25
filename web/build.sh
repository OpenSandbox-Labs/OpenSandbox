#!/usr/bin/env bash
set -eu
# 静态产物随包发布。运行沙箱服务不需要 Node 或公网 CDN。
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
esbuild console.jsx --bundle --jsx=automatic --minify --target=es2022 --loader:.css=local-css \
  --metafile="$work/meta.json" --outdir="$work"
node build-en.cjs "$work"
cp "$work/console.en.js" console.en.js
tailwindcss -i tokens.css -o "$work/base.css" --minify
cat "$work/base.css" "$work/console.css" > console.css
cp "$work/console.js" console.js
node - "$work/meta.json" <<'JS' > THIRD_PARTY.txt
const fs = require("node:fs")
const {outputs} = JSON.parse(fs.readFileSync(process.argv[2]))
const paths = Object.values(outputs).flatMap(o => Object.keys(o.inputs))
const deps = paths.map(p => p.match(/^node_modules\/((?:@[^/]+\/)?[^/]+)/)?.[1]).filter(Boolean)
for (const name of [...new Set([...deps, "tailwindcss"])].sort()) {
  const dir = "node_modules/" + name
  const pkg = JSON.parse(fs.readFileSync(dir + "/package.json"))
  const license = fs.readdirSync(dir).find(f => /^LICENSE(\..*)?$/i.test(f))
  console.log(name, pkg.version, pkg.license)
  if (license) console.log(fs.readFileSync(dir + "/" + license, "utf8").trimEnd())
}
JS
esbuild legacy-docs.js --bundle --minify --target=es2022 --outfile=docs-redirect.js
