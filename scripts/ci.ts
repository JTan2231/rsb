import { existsSync } from "fs";
import { join } from "path";

type Step = {
  name: string;
  command: string[];
};

const cwd = process.cwd();
const cargoToml = join(cwd, "Cargo.toml");
const env = {
  ...process.env,
  RUST_BACKTRACE: process.env.RUST_BACKTRACE ?? "1",
};

function fail(message: string): never {
  console.error(message);
  process.exit(1);
}

async function runStep(step: Step): Promise<void> {
  console.log(`\n==> ${step.name}`);
  const proc = Bun.spawn(step.command, {
    cwd,
    env,
    stdout: "inherit",
    stderr: "inherit",
  });
  const code = await proc.exited;
  if (code !== 0) {
    fail(`step failed: ${step.name} (exit ${code})`);
  }
}

if (!existsSync(cargoToml)) {
  fail("expected to run from the repo root (missing Cargo.toml)");
}

const steps: Step[] = [
  { name: "rustc +nightly --version", command: ["rustc", "+nightly", "--version"] },
  { name: "cargo fmt --all", command: ["cargo", "fmt", "--all"] },
  {
    name: "cargo clippy --all-targets --locked -- -D warnings",
    command: ["cargo", "clippy", "--all-targets", "--locked", "--", "-D", "warnings"],
  },
  { name: "cargo test --all-targets --locked", command: ["cargo", "test", "--all-targets", "--locked"] },
  { name: "bun scripts/validate_bundle.ts", command: ["bun", "scripts/validate_bundle.ts"] },
  { name: "bun scripts/validate_verify.ts", command: ["bun", "scripts/validate_verify.ts"] },
];

for (const step of steps) {
  await runStep(step);
}

console.log("\nci ok");
