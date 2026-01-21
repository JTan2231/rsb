import { copyFileSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from "fs";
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
const tempRoot = mkdtempSync(join(tmpdir(), "bundler-verify-"));
const bundlePath = join(tempRoot, "verify-bundle.rsb");
const driftPath = join(tempRoot, "verify-bundle-drift.rsb");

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

function findSectionData(buffer: Buffer, name: string): { start: number; length: number } {
  let offset = 0;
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
    const [, sectionName, , lengthRaw] = match;
    const length = Number.parseInt(lengthRaw, 10);
    const dataStart = offset;
    const dataEnd = dataStart + length;
    if (dataEnd > buffer.length) {
      fail(`section ${sectionName} exceeds bundle length`);
    }
    if (sectionName === name) {
      return { start: dataStart, length };
    }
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
  fail(`section ${name} not found in bundle`);
}

function mutateCargoToml(path: string): void {
  const buffer = readFileSync(path);
  const section = findSectionData(buffer, "Cargo.toml");
  const data = buffer.subarray(section.start, section.start + section.length);
  const needle = Buffer.from("bundler");
  const index = data.indexOf(needle);
  if (index === -1) {
    fail("unable to find crate name in Cargo.toml section");
  }
  const mutateAt = section.start + index + 4;
  buffer[mutateAt] = "L".charCodeAt(0);
  writeFileSync(path, buffer);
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

const verify = await run([binPath, "verify", bundlePath, "--path", "."]);
if (verify.code !== 0) {
  fail("bundler verify failed for fresh bundle", verify.stderr || verify.stdout);
}

copyFileSync(bundlePath, driftPath);
mutateCargoToml(driftPath);

const verifyDrift = await run([binPath, "verify", driftPath, "--path", "."]);
if (verifyDrift.code === 0) {
  fail("expected bundler verify to fail for drifted bundle");
}

console.log(`ok: verify succeeded for ${bundlePath}`);
console.log(`ok: verify failed as expected for ${driftPath}`);
