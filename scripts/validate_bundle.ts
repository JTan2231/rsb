import { closeSync, existsSync, mkdtempSync, openSync, readSync, statSync } from "fs";
import { join } from "path";
import { tmpdir } from "os";

type RunResult = {
  code: number;
  stdout: string;
  stderr: string;
};

type RunOptions = {
  cwd?: string;
  env?: Record<string, string | undefined>;
};

const cwd = process.cwd();
const cargoToml = join(cwd, "Cargo.toml");
const tempRoot = mkdtempSync(join(tmpdir(), "bundler-validate-"));
const bundlePath = join(tempRoot, "bundle.rsb");

function fail(message: string, details?: string): never {
  if (details && details.trim().length > 0) {
    console.error(details.trim());
  }
  console.error(message);
  process.exit(1);
}

async function run(command: string[], options: RunOptions = {}): Promise<RunResult> {
  const proc = Bun.spawn(command, {
    cwd: options.cwd ?? cwd,
    env: options.env ?? process.env,
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
  ]);
  const code = await proc.exited;
  return { code, stdout, stderr };
}

function readHeader(path: string, bytes = 32): string {
  const fd = openSync(path, "r");
  const buffer = Buffer.alloc(bytes);
  const size = readSync(fd, buffer, 0, buffer.length, 0);
  closeSync(fd);
  return buffer.subarray(0, size).toString("utf8");
}

if (!existsSync(cargoToml)) {
  fail("expected to run from the repo root (missing Cargo.toml)");
}


const nightly = await run(["rustc", "+nightly", "--version"]);
if (nightly.code !== 0) {
  fail("rustc +nightly is not available", nightly.stderr || nightly.stdout);
}

const build = await run(["cargo", "build", "--bin", "bundler"]);
if (build.code !== 0) {
  fail("cargo build failed", build.stderr || build.stdout);
}

const targetDir = join(cwd, "target", "debug");
const binName = process.platform === "win32" ? "bundler.exe" : "bundler";
const binPath = join(targetDir, binName);
if (!existsSync(binPath)) {
  fail(`expected bundler binary at ${binPath}`);
}

const bundle = await run([binPath, "bundle", ".", "--out", bundlePath]);
if (bundle.code !== 0) {
  fail("bundler bundle . failed", bundle.stderr || bundle.stdout);
}

if (!existsSync(bundlePath)) {
  fail("bundle.rsb not created");
}

const size = statSync(bundlePath).size;
const header = readHeader(bundlePath);
if (!header.startsWith("BUNDLE/1")) {
  fail("bundle.rsb missing BUNDLE/1 header");
}

console.log(`ok: bundle created at ${bundlePath} (${size} bytes)`);
console.log("ok: header BUNDLE/1");

const compiledName =
  process.platform === "win32" ? "bundled-bundler.exe" : "bundled-bundler";
const compiledPath = join(tempRoot, compiledName);
const compile = await run([binPath, "compile", bundlePath, "--out", compiledPath]);
if (compile.code !== 0) {
  fail("bundler compile failed", compile.stderr || compile.stdout);
}
if (!existsSync(compiledPath)) {
  fail("compiled output missing");
}
const compiledSize = statSync(compiledPath).size;
if (compiledSize === 0) {
  fail("compiled output is empty");
}
const help = await run([compiledPath, "--help"]);
if (help.code !== 0) {
  fail("compiled binary failed to run", help.stderr || help.stdout);
}

console.log(`ok: compiled output at ${compiledPath} (${compiledSize} bytes)`);
