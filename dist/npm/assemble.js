#!/usr/bin/env node
"use strict";

// Makes the npm packages of one release from the archives the release build
// produced.
//
//   node dist/npm/assemble.js --version <version> --archives <folder> --out <folder>
//
// <archives> holds tenawa-<target>.tar.gz for every build and SHA256SUMS
// (what the release workflow keeps as its artifact). Into <out> go:
//
//   tenawa/                 the package people install: the launcher, with the
//                           per-platform packages as optionalDependencies
//   tenawa-<os>-<cpu>/      one per build: the program, marked with `os` and
//                           `cpu` so npm installs only the one that fits
//
// Every archive is checked against SHA256SUMS before anything is written.
// This writes folders on this computer and nothing else: publishing them is
// the owner's step.

const { execFileSync } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { PLATFORMS, programPath } = require("./tenawa/lib/platforms.js");

const USAGE = "usage: node dist/npm/assemble.js --version <version> --archives <folder> --out <folder>";
const TEMPLATE = path.join(__dirname, "tenawa");
const ROOT = path.join(__dirname, "..", "..");
const NOTICES = ["LICENSE", "THIRD-PARTY-NOTICES.md"];

class Refusal extends Error {}

function options(words) {
  const given = {};
  for (let at = 0; at < words.length; at += 2) {
    const name = words[at];
    const value = words[at + 1];
    if (!["--version", "--archives", "--out"].includes(name) || value === undefined) {
      throw new Refusal(USAGE);
    }
    given[name.slice(2)] = value;
  }
  for (const name of ["version", "archives", "out"]) {
    if (!given[name]) {
      throw new Refusal(`--${name} is required. ${USAGE}`);
    }
  }
  return given;
}

// The lines of SHA256SUMS: "<64 hex digits>  <file name>".
function readChecksums(file) {
  if (!fs.existsSync(file)) {
    throw new Refusal(`there is no ${file}. Run dist/checksums.sh on the folder first.`);
  }
  const sums = new Map();
  for (const line of fs.readFileSync(file, "utf8").split("\n")) {
    if (line.trim() === "") {
      continue;
    }
    const match = /^([0-9a-f]{64})\s+\*?(\S+)$/.exec(line.trim());
    if (!match) {
      throw new Refusal(`not a checksum line in ${file}: ${line}`);
    }
    sums.set(match[2], match[1]);
  }
  return sums;
}

function sha256(file) {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function writeJson(file, value) {
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function assemble(words) {
  const { version, archives, out } = options(words);
  if (!/^[0-9][0-9A-Za-z.+-]*$/.test(version)) {
    throw new Refusal(`'${version}' is not a version (give it like 0.1.0, without a leading v).`);
  }
  if (fs.existsSync(out) && fs.readdirSync(out).length > 0) {
    throw new Refusal(`the folder ${out} is not empty. Give an empty or a new folder.`);
  }

  // Check everything before writing anything.
  const sums = readChecksums(path.join(archives, "SHA256SUMS"));
  for (const row of PLATFORMS) {
    const name = `tenawa-${row.target}.tar.gz`;
    const file = path.join(archives, name);
    if (!fs.existsSync(file)) {
      throw new Refusal(`${name} is missing from ${archives}.`);
    }
    const recorded = sums.get(name);
    if (!recorded) {
      throw new Refusal(`SHA256SUMS has no line for ${name}.`);
    }
    const actual = sha256(file);
    if (actual !== recorded) {
      throw new Refusal(
        `${name} does not match SHA256SUMS (recorded ${recorded}, actual ${actual}). Nothing was written.`,
      );
    }
  }

  const template = JSON.parse(fs.readFileSync(path.join(TEMPLATE, "package.json"), "utf8"));
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "tenawa-npm-"));
  try {
    fs.mkdirSync(out, { recursive: true });
    const optionalDependencies = {};
    let notices;

    for (const row of PLATFORMS) {
      const unpacked = path.join(scratch, row.target);
      fs.mkdirSync(unpacked);
      execFileSync("tar", ["-xzf", path.join(archives, `tenawa-${row.target}.tar.gz`), "-C", unpacked]);
      const from = path.join(unpacked, `tenawa-${row.target}`);
      // The archive holds the program under the name it has in its package.
      const inside = path.basename(programPath(row));
      if (!fs.existsSync(path.join(from, inside))) {
        throw new Refusal(`tenawa-${row.target}.tar.gz does not hold the program where it should.`);
      }
      notices = notices || from;

      const folder = path.join(out, row.package);
      const program = path.join(folder, programPath(row));
      fs.mkdirSync(path.dirname(program), { recursive: true });
      fs.copyFileSync(path.join(from, inside), program);
      fs.chmodSync(program, 0o755);
      for (const notice of NOTICES) {
        fs.copyFileSync(path.join(from, notice), path.join(folder, notice));
      }
      writeJson(path.join(folder, "package.json"), {
        name: row.package,
        version,
        description: `The tenawa program for ${row.os} ${row.cpu}. Install "tenawa" instead: it picks this package.`,
        license: template.license,
        homepage: template.homepage,
        repository: template.repository,
        os: [row.os],
        cpu: [row.cpu],
        files: ["bin", ...NOTICES],
        preferUnplugged: true,
      });
      optionalDependencies[row.package] = version;
    }

    const main = path.join(out, template.name);
    fs.cpSync(TEMPLATE, main, { recursive: true });
    fs.chmodSync(path.join(main, "bin", "tenawa.js"), 0o755);
    for (const notice of NOTICES) {
      fs.copyFileSync(path.join(notices, notice), path.join(main, notice));
    }
    fs.copyFileSync(path.join(ROOT, "README.md"), path.join(main, "README.md"));
    const manifest = { ...template, version, optionalDependencies };
    delete manifest.private;
    writeJson(path.join(main, "package.json"), manifest);
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true });
  }

  const lines = [
    `Made the npm packages of tenawa ${version} in ${out}:`,
    ...PLATFORMS.map((row) => `  ${row.package}/   the program for ${row.os} ${row.cpu}`),
    `  ${template.name}/   the launcher (publish it last: it depends on the others)`,
    "Nothing was published.",
  ];
  process.stdout.write(`${lines.join("\n")}\n`);
}

try {
  assemble(process.argv.slice(2));
} catch (error) {
  if (error instanceof Refusal) {
    process.stderr.write(`assemble: ${error.message}\n`);
    process.exit(1);
  }
  throw error;
}
