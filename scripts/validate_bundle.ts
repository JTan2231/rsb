import {
  closeSync,
  existsSync,
  mkdtempSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
  statSync,
  writeFileSync,
} from "fs";
import { dirname, join } from "path";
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

type SectionInfo = {
  start: number;
  length: number;
  encoding: string;
};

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

function writeFile(path: string, contents: string): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, contents);
}

function parseBundleSections(buffer: Buffer): Map<string, SectionInfo> {
  let offset = 0;
  const sections = new Map<string, SectionInfo>();
  const readLine = (): string | null => {
    if (offset >= buffer.length) {
      return null;
    }
    const newline = buffer.indexOf("\n", offset);
    if (newline === -1) {
      const line = buffer.subarray(offset).toString("utf8");
      offset = buffer.length;
      return line;
    }
    const line = buffer.subarray(offset, newline).toString("utf8");
    offset = newline + 1;
    return line;
  };

  const header = readLine();
  if (!header || header.trim() !== "BUNDLE/1") {
    fail("bundle header missing BUNDLE/1");
  }

  for (;;) {
    const line = readLine();
    if (line === null) {
      break;
    }
    if (line.trim().length === 0) {
      continue;
    }
    const match = line.trim().match(/^SECTION\s+(\S+)\s+(\S+)\s+(\d+)$/);
    if (!match) {
      fail(`unexpected bundle line: ${line}`);
    }
    const [, sectionName, encoding, lengthRaw] = match;
    const length = Number.parseInt(lengthRaw, 10);
    const dataStart = offset;
    const dataEnd = dataStart + length;
    if (dataEnd > buffer.length) {
      fail(`section ${sectionName} exceeds bundle length`);
    }
    sections.set(sectionName, { start: dataStart, length, encoding });
    offset = dataEnd;
    for (;;) {
      const footer = readLine();
      if (footer === null) {
        fail(`missing ENDSECTION for ${sectionName}`);
      }
      if (footer.trim().length === 0) {
        continue;
      }
      break;
    }
  }

  return sections;
}

function readSection(buffer: Buffer, sections: Map<string, SectionInfo>, name: string): Buffer {
  const info = sections.get(name);
  if (!info) {
    fail(`section ${name} not found in bundle`);
  }
  return buffer.subarray(info.start, info.start + info.length);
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

const closedRoot = join(tempRoot, "closed-crate");
writeFile(
  join(closedRoot, "Cargo.toml"),
  `[package]
name = "closed-crate"
version = "0.1.0"
edition = "2021"
`,
);
writeFile(
  join(closedRoot, "src/main.rs"),
  `fn main() {
    println!("closed");
}
`,
);

const closedBundlePath = join(tempRoot, "bundle-closed.rsb");
const closedBundle = await run([
  binPath,
  "bundle",
  closedRoot,
  "--closed",
  "--preflight=off",
  "--out",
  closedBundlePath,
]);
if (closedBundle.code !== 0) {
  fail("bundler bundle --closed failed", closedBundle.stderr || closedBundle.stdout);
}
if (!existsSync(closedBundlePath)) {
  fail("closed bundle not created");
}

const closedSize = statSync(closedBundlePath).size;
const closedHeader = readHeader(closedBundlePath);
if (!closedHeader.startsWith("BUNDLE/1")) {
  fail("closed bundle missing BUNDLE/1 header");
}

const closedBuffer = readFileSync(closedBundlePath);
const closedSections = parseBundleSections(closedBuffer);
const closedMeta = JSON.parse(
  readSection(closedBuffer, closedSections, "meta.json").toString("utf8"),
) as { closed?: boolean; vendor_format?: string; vendor_digest?: string; preflight_policy?: string };

if (closedMeta.closed !== true) {
  fail("closed bundle meta.closed is not true");
}
if (closedMeta.vendor_format !== "tar.zst") {
  fail(`closed bundle vendor_format mismatch: ${closedMeta.vendor_format ?? "missing"}`);
}
if (!closedMeta.vendor_digest || closedMeta.vendor_digest.trim().length === 0) {
  fail("closed bundle vendor_digest missing");
}
if (closedMeta.preflight_policy !== "off") {
  fail(`closed bundle preflight_policy mismatch: ${closedMeta.preflight_policy ?? "missing"}`);
}

const vendorSection = closedSections.get("vendor.tar.zst");
if (!vendorSection || vendorSection.length === 0) {
  fail("closed bundle vendor.tar.zst missing or empty");
}
const cargoConfig = readSection(closedBuffer, closedSections, "cargo-config.toml")
  .toString("utf8")
  .trim();
if (cargoConfig.length === 0) {
  fail("closed bundle cargo-config.toml empty");
}
const preflightSection = closedSections.get("preflight.json");
if (preflightSection) {
  const preflight = JSON.parse(
    readSection(closedBuffer, closedSections, "preflight.json").toString("utf8"),
  ) as { policy?: string };
  if (preflight.policy !== "off") {
    fail(`closed bundle preflight.json policy mismatch: ${preflight.policy ?? "missing"}`);
  }
}

console.log(`ok: closed bundle created at ${closedBundlePath} (${closedSize} bytes)`);

const closedCompiledName =
  process.platform === "win32" ? "bundled-closed.exe" : "bundled-closed";
const closedCompiledPath = join(tempRoot, closedCompiledName);
const closedCompile = await run([binPath, "compile", closedBundlePath, "--out", closedCompiledPath]);
if (closedCompile.code !== 0) {
  fail("bundler compile (closed) failed", closedCompile.stderr || closedCompile.stdout);
}
if (!existsSync(closedCompiledPath)) {
  fail("closed compiled output missing");
}
const closedOutput = await run([closedCompiledPath]);
if (closedOutput.code !== 0) {
  fail("closed compiled binary failed to run", closedOutput.stderr || closedOutput.stdout);
}
if (closedOutput.stdout.trim() !== "closed") {
  fail(`closed compiled output mismatch: ${closedOutput.stdout.trim()}`);
}

console.log(`ok: closed compiled output at ${closedCompiledPath}`);
