#!/usr/bin/env node
// Converts a "{{token}}" SPFx template folder (the layout a SharePoint generator uses:
// one skeleton, plus a folder per web part that the generator copies once for each web
// part) into a Forge.Scaffold engine template: a manifest.json, a solution/ folder
// and a webpart/ folder that the engine repeats once per web part.
//
//   node script/convert-token-template.mjs --source <template folder> --version 1.23.2 \
//        --id my-spfx --out <parent folder> [--title "..."] [--description "..."]
//
// It reads --source and writes <out>/<id>.<version>/ only: the source is never changed,
// and the output folder must not exist. It runs nothing and sends nothing anywhere.
//
// What it assumes (the generator's own rules): the files under src/webparts/{{webpartName}}
// and src/Types/I{{WebpartName}}* belong to each web part; config/config.json and
// src/Types/index.ts are generated for the web parts there are, so the engine does it
// instead (config.json by two merges; the Types barrel cannot be generated, see the
// message at the end); everything else is the solution.
import fs from "node:fs";
import path from "node:path";

// --- arguments ---
const args = {};
for (let i = 2; i < process.argv.length; i++) {
  const a = process.argv[i];
  if (a.startsWith("--")) args[a.slice(2)] = process.argv[++i];
}
for (const required of ["source", "version", "id", "out"]) {
  if (!args[required]) {
    console.error(`missing --${required}. See the top of this file for the usage.`);
    process.exit(2);
  }
}
const source = path.resolve(args.source);
const target = path.join(path.resolve(args.out), `${args.id}.${args.version}`);
if (!fs.existsSync(source)) fail(`no such folder: ${source}`);
if (fs.existsSync(target)) fail(`${target} already exists: choose a new --out. Nothing is overwritten.`);
function fail(message) {
  console.error(message);
  process.exit(1);
}

// --- the rules ---
// The generator's own list of files it processes; anything else is copied as it is.
const TEXT_EXT = new Set([
  ".ts", ".tsx", ".js", ".jsx", ".json", ".json5", ".jsonc", ".scss", ".css", ".html", ".md",
  ".txt", ".yml", ".yaml",
]);
const isText = (file) => TEXT_EXT.has(path.extname(file).toLowerCase()) || path.extname(file) === "";

// Folders and files that belong to each web part (prefix match, as the generator does).
const PER_ITEM = ["src/webparts/{{webpartName}}", "src/Types/I{{WebpartName}}"];
// Written by the generator for the web parts there are: not copied.
const GENERATED = ["src/Types/index.ts", "config/config.json"];
// Real names the generator restores after copying.
const RESTORE = { "_package.json": "package.json", "_gitignore": ".gitignore", "_npmignore": ".npmignore" };

const SOLUTION_TOKENS = {
  "{{projectName}}": "{__solutionName__}",
  "{{solutionGuid}}": "{__solutionId__}",
  "{{featureGuid}}": "{__featureId__}",
  "{{WebpartTitle}}": "{__solutionTitle__}",
};
const WEBPART_TOKENS = {
  "{{WebpartName}}": "{__webpartPascal__}",
  "{{webpartName}}": "{__webpartCamel__}",
  "{{webpart-name}}": "{__webpartKebab__}",
  "{{WebpartTitle}}": "{__webpart__}",
  "{{componentGuid}}": "{__webpartId__}",
};
const ENGINE_SOLUTION = new Set(["solutionName", "solutionId", "featureId", "solutionTitle"]);
const ENGINE_WEBPART = new Set(["webpart", "webpartPascal", "webpartCamel", "webpartKebab", "webpartId"]);

const replaceAll = (text, map) => {
  let out = text;
  for (const [from, to] of Object.entries(map)) out = out.split(from).join(to);
  return out;
};

// --- walk the source ---
const problems = [];
let solutionFiles = 0;
let webpartFiles = 0;
const skippedGenerated = [];
const renames = {};

function walk(dir, rel = "") {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === ".git") continue;
    const relPath = rel ? `${rel}/${entry.name}` : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, relPath);
      continue;
    }
    if (GENERATED.includes(relPath)) {
      skippedGenerated.push(relPath);
      continue;
    }
    const perItem = PER_ITEM.some((prefix) => relPath.startsWith(prefix));
    const map = perItem ? WEBPART_TOKENS : SOLUTION_TOKENS;
    const allowed = perItem ? ENGINE_WEBPART : ENGINE_SOLUTION;
    const destRel = replaceAll(relPath, map);
    const dest = path.join(target, perItem ? "webpart" : "solution", destRel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    if (isText(full)) {
      const text = replaceAll(fs.readFileSync(full, "utf8"), map);
      // Anything still looking like a generator token, or an engine token this location
      // may not use, would fail or be wrong when the template is used.
      for (const m of text.matchAll(/\{\{[a-zA-Z][a-zA-Z0-9-]*\}\}/g)) problems.push(`${destRel}: unmapped ${m[0]}`);
      for (const m of text.matchAll(/\{__([a-zA-Z0-9]+)__\}/g)) {
        if (!allowed.has(m[1])) problems.push(`${destRel}: {__${m[1]}__} is not available ${perItem ? "per web part" : "at solution level"}`);
      }
      fs.writeFileSync(dest, text, "utf8");
    } else {
      fs.copyFileSync(full, dest);
    }
    if (/\{\{/.test(destRel)) problems.push(`${destRel}: a token is left in the path`);
    perItem ? webpartFiles++ : solutionFiles++;
    if (!perItem && !relPath.includes("/") && RESTORE[entry.name]) renames[entry.name] = RESTORE[entry.name];
  }
}
fs.mkdirSync(target, { recursive: true });
walk(source);

// The base config.json the web parts are merged into (the generator writes the same shape).
const baseConfig = {
  $schema: "https://developer.microsoft.com/json-schemas/spfx-build/config.2.0.schema.json",
  version: "2.0",
  bundles: {},
  externals: {},
  localizedResources: {},
};
fs.mkdirSync(path.join(target, "solution", "config"), { recursive: true });
fs.writeFileSync(path.join(target, "solution", "config", "config.json"), JSON.stringify(baseConfig, null, 2) + "\n", "utf8");

// The Node range, from the package.json the template makes.
let node;
for (const name of ["_package.json", "package.json"]) {
  const file = path.join(source, name);
  if (fs.existsSync(file)) {
    try {
      node = JSON.parse(fs.readFileSync(file, "utf8")).engines?.node;
    } catch {}
    break;
  }
}

// --- the manifest ---
const manifest = {
  $schema: "https://schemas.mentenaz-server.com/forge-scaffold/manifest.v1.json",
  id: args.id,
  version: args.version,
  title: args.title ?? `SPFx ${args.version} solution`,
  description: args.description ?? `A SharePoint Framework ${args.version} solution from a baseline, with one or more web parts.`,
  tags: ["spfx", "webpart"],
  prompts: [
    { key: "solutionName", type: "text", label: "Solution name", rule: "solution-name" },
    { key: "solutionTitle", type: "text", label: "Solution title", default: "My solution" },
    { key: "webparts", type: "list", label: "Web part names", rule: "webpart-names" },
    { key: "install", type: "bool", label: "Run install afterwards", default: false },
  ],
  folderFrom: "solutionName",
  nestedMarker: ".yo-rc.json",
  guids: ["solutionId", "featureId"],
  include: [{ folder: "solution", ...(Object.keys(renames).length ? { rename: renames } : {}) }],
  repeat: [{ over: "webparts", as: "webpart", folder: "webpart", guids: ["webpartId"] }],
  merge: [
    {
      file: "config/config.json",
      strategy: "json-set",
      path: "bundles.{__webpartKebab__}-web-part",
      per: "webparts",
      value: {
        components: [
          {
            entrypoint: "./lib/webparts/{__webpartCamel__}/{__webpartPascal__}WebPart.js",
            manifest: "./src/webparts/{__webpartCamel__}/{__webpartPascal__}WebPart.manifest.json",
          },
        ],
      },
    },
    {
      file: "config/config.json",
      strategy: "json-set",
      path: "localizedResources.{__webpartPascal__}WebPartStrings",
      per: "webparts",
      value: "lib/webparts/{__webpartCamel__}/loc/{locale}.js",
    },
  ],
  post: [{ action: "install", when: { key: "install", equals: true } }],
  packageManagers: { default: "npm", tested: ["npm"] },
  ...(node ? { requires: { node } } : {}),
};
fs.writeFileSync(path.join(target, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n", "utf8");

// --- report ---
console.log(`Wrote ${target}`);
console.log(`  solution/: ${solutionFiles + 1} files   webpart/: ${webpartFiles} files   (config.json base added)`);
console.log(`  renames on copy: ${JSON.stringify(renames)}`);
console.log(`  Node range: ${node ?? "(none found)"}`);
console.log(`  not copied, the generator writes them: ${skippedGenerated.join(", ")}`);
console.log("");
console.log("About src/Types/index.ts: the generator writes one export line per web part. The engine cannot generate");
console.log("that yet (merges edit JSON only), so the generated project has no src/Types/index.ts.");
if (problems.length) {
  console.log("");
  console.log(`${problems.length} PROBLEM(S): fix the template or the rules above, then run again with a new --out.`);
  for (const p of problems.slice(0, 40)) console.log("  " + p);
  process.exit(1);
}
console.log("\nNo problems found: every token was mapped and every engine token is one its location may use.");
