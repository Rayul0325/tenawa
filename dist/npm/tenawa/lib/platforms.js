"use strict";

// The builds tenawa ships and the npm package that carries each one.
// `dist/npm/assemble.js` makes the packages from this table and the launcher
// picks from it, so the two cannot disagree. Keep the targets in step with
// dist/pack.sh (a test compares them).
const PLATFORMS = [
  { target: "aarch64-apple-darwin", os: "darwin", cpu: "arm64", package: "tenawa-darwin-arm64" },
  { target: "x86_64-apple-darwin", os: "darwin", cpu: "x64", package: "tenawa-darwin-x64" },
  { target: "aarch64-unknown-linux-musl", os: "linux", cpu: "arm64", package: "tenawa-linux-arm64" },
  { target: "x86_64-unknown-linux-musl", os: "linux", cpu: "x64", package: "tenawa-linux-x64" },
];

// Where the program sits inside its package.
const PROGRAM_PATH = "bin/tenawa";

// The row for a computer, given Node's `process.platform` and `process.arch`,
// or undefined when tenawa has no build for it.
function platformFor(platform, arch) {
  return PLATFORMS.find((row) => row.os === platform && row.cpu === arch);
}

// What to tell a person whose computer has no build.
function unsupportedMessage(platform, arch) {
  const supported = PLATFORMS.map((row) => `${row.os} ${row.cpu}`).join(", ");
  if (platform === "win32") {
    return (
      "tenawa has no npm package for Windows yet; the npm packages are for macOS and Linux. " +
      "Built from source on Windows it has the service (tenawa serve), the commands that read, and hide and unhide (see the README). " +
      "Inside WSL, npm installs the Linux build, and that is the one that runs."
    );
  }
  return `tenawa has no build for this computer (${platform} ${arch}). It supports: ${supported}.`;
}

// What to tell a person whose computer has a build that is not installed.
function missingMessage(row) {
  return (
    `tenawa is installed without its program for this computer: the package ${row.package} is missing. ` +
    "It is an optional dependency, so it is skipped when optional dependencies are turned off " +
    "(--omit=optional, --no-optional). Install tenawa again with them turned on: npm install -g tenawa"
  );
}

// Finds the program for a computer. `resolve` is `require.resolve` of the
// launcher. Returns { path } or { message }.
function locateProgram(platform, arch, resolve) {
  const row = platformFor(platform, arch);
  if (!row) {
    return { message: unsupportedMessage(platform, arch) };
  }
  try {
    return { path: resolve(`${row.package}/${PROGRAM_PATH}`) };
  } catch {
    return { message: missingMessage(row) };
  }
}

module.exports = { PLATFORMS, PROGRAM_PATH, platformFor, unsupportedMessage, missingMessage, locateProgram };
