import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, it } from "node:test";

const ROOT = resolve(import.meta.dirname, "..");
const TARGETS = [
	"darwin-arm64",
	"darwin-x64",
	"linux-arm64-gnu",
	"linux-arm64-musl",
	"linux-x64-gnu",
	"linux-x64-musl",
	"win32-arm64-msvc",
	"win32-x64-msvc",
];

describe("release staging script", () => {
	it("verifies metadata and stages all 8 platform tarballs plus root tarball with checksums", () => {
		const work = mkdtempSync(join(tmpdir(), "volt-image-release-test-"));
		try {
			const artifacts = join(work, "artifacts");
			const out = join(work, "out");
			for (const target of TARGETS) {
				const dir = join(artifacts, `binding-${target}`);
				mkdirSync(dir, { recursive: true });
				writeFileSync(join(dir, `volt-image.${target}.node`), `dummy-${target}`);
			}

			execFileSync(process.execPath, [join(ROOT, "scripts/release.mjs"), "verify-metadata", "--tag", "v0.1.0"], {
				cwd: ROOT,
				stdio: "pipe",
			});
			execFileSync(
				process.execPath,
				[join(ROOT, "scripts/release.mjs"), "stage", "--artifacts", artifacts, "--out", out, "--tag", "v0.1.0"],
				{ cwd: ROOT, stdio: "pipe" },
			);

			const manifest = JSON.parse(readFileSync(join(out, "manifest.json"), "utf8"));
			assert.equal(manifest.version, "0.1.0");
			assert.equal(manifest.packages.length, 9);
			assert.equal(manifest.packages.at(-1).name, "@hansjm10/volt-image");

			const sums = readFileSync(join(out, "SHA256SUMS"), "utf8").trim().split(/\r?\n/);
			assert.equal(sums.length, 17); // 8 .node + 8 platform .tgz + 1 root .tgz
		} finally {
			rmSync(work, { recursive: true, force: true });
		}
	});
});
