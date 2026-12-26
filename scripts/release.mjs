import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
	copyFileSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";

const ROOT = resolve(import.meta.dirname, "..");
const TARGETS = [
	{ name: "darwin-arm64", triple: "aarch64-apple-darwin", os: "darwin", cpu: "arm64" },
	{ name: "darwin-x64", triple: "x86_64-apple-darwin", os: "darwin", cpu: "x64" },
	{ name: "linux-arm64-gnu", triple: "aarch64-unknown-linux-gnu", os: "linux", cpu: "arm64", libc: "glibc" },
	{ name: "linux-arm64-musl", triple: "aarch64-unknown-linux-musl", os: "linux", cpu: "arm64", libc: "musl" },
	{ name: "linux-x64-gnu", triple: "x86_64-unknown-linux-gnu", os: "linux", cpu: "x64", libc: "glibc" },
	{ name: "linux-x64-musl", triple: "x86_64-unknown-linux-musl", os: "linux", cpu: "x64", libc: "musl" },
	{ name: "win32-arm64-msvc", triple: "aarch64-pc-windows-msvc", os: "win32", cpu: "arm64" },
	{ name: "win32-x64-msvc", triple: "x86_64-pc-windows-msvc", os: "win32", cpu: "x64" },
];

function sha256File(filePath) {
	return createHash("sha256").update(readFileSync(filePath)).digest("hex");
}

function readVersions() {
	const pkg = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8"));
	const cargoToml = readFileSync(join(ROOT, "Cargo.toml"), "utf8");
	const cargoMatch = /^version\s*=\s*"([^"]+)"/m.exec(cargoToml);
	if (!cargoMatch) throw new Error("Could not read version from Cargo.toml");
	return { pkg, pkgVersion: pkg.version, cargoVersion: cargoMatch[1] };
}

function verifyMetadata(expectedTag) {
	const { pkg, pkgVersion, cargoVersion } = readVersions();
	if (pkgVersion !== cargoVersion) {
		throw new Error(`Version mismatch: package.json=${pkgVersion} vs Cargo.toml=${cargoVersion}`);
	}
	if (expectedTag) {
		const normalized = expectedTag.startsWith("v") ? expectedTag.slice(1) : expectedTag;
		if (normalized !== pkgVersion) {
			throw new Error(`Tag ${expectedTag} does not match package version ${pkgVersion}`);
		}
	}
	const configuredTriples = pkg.napi?.targets ?? [];
	const expectedTriples = TARGETS.map((t) => t.triple);
	if (
		configuredTriples.length !== expectedTriples.length ||
		expectedTriples.some((triple) => !configuredTriples.includes(triple))
	) {
		throw new Error(`package.json napi.targets must match ${expectedTriples.join(", ")}`);
	}
	const bindingSource = readFileSync(join(ROOT, "binding.js"), "utf8");
	if (bindingSource.includes("NAPI_RS_ENFORCE_VERSION_CHECK")) {
		throw new Error("binding.js is not hardened; run scripts/harden-loader.mjs");
	}
	if (!bindingSource.includes(`!== '${pkgVersion}'`)) {
		throw new Error(`binding.js version guard does not match package.json version ${pkgVersion}`);
	}
	return { pkg, version: pkgVersion };
}

function collectNodeBinaries(dir, found = new Map()) {
	for (const entry of readdirSync(dir)) {
		const full = join(dir, entry);
		const st = statSync(full);
		if (st.isDirectory()) {
			collectNodeBinaries(full, found);
		} else if (entry.endsWith(".node")) {
			if (found.has(entry)) {
				throw new Error(`Duplicate native binary found: ${entry}`);
			}
			found.set(entry, full);
		}
	}
	return found;
}

function runNpm(args, cwd) {
	const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
	return execFileSync(npmCmd, args, {
		cwd,
		encoding: "utf8",
		shell: process.platform === "win32",
		stdio: ["ignore", "pipe", "inherit"],
	}).trim();
}

function stageRelease(artifactsDir, outDir, expectedTag) {
	const { pkg, version } = verifyMetadata(expectedTag);
	const binaryName = pkg.napi?.binaryName;
	if (!binaryName) throw new Error("Missing napi.binaryName in package.json");

	const resolvedArtifacts = resolve(artifactsDir);
	const resolvedOut = resolve(outDir);
	const binaries = collectNodeBinaries(resolvedArtifacts);

	for (const target of TARGETS) {
		const expectedFile = `${binaryName}.${target.name}.node`;
		if (!binaries.has(expectedFile)) {
			throw new Error(`Missing required native binary: ${expectedFile} in ${resolvedArtifacts}`);
		}
	}

	rmSync(resolvedOut, { recursive: true, force: true });
	mkdirSync(resolvedOut, { recursive: true });

	const workDir = mkdtempSync(join(tmpdir(), "volt-image-stage-"));
	try {
		const checksums = [];
		const platformTarballs = [];
		const optionalDependencies = {};

		for (const target of TARGETS) {
			const pkgName = `${pkg.name}-${target.name}`;
			const expectedFile = `${binaryName}.${target.name}.node`;
			const targetDir = join(workDir, target.name);
			mkdirSync(targetDir, { recursive: true });

			copyFileSync(binaries.get(expectedFile), join(targetDir, expectedFile));
			copyFileSync(join(ROOT, "LICENSE-MIT"), join(targetDir, "LICENSE-MIT"));
			copyFileSync(join(ROOT, "LICENSE-APACHE"), join(targetDir, "LICENSE-APACHE"));

			const targetPkg = {
				name: pkgName,
				version,
				description: `${pkg.description} (${target.name} native binary)`,
				os: [target.os],
				cpu: [target.cpu],
				...(target.libc ? { libc: [target.libc] } : {}),
				main: expectedFile,
				files: [expectedFile, "LICENSE-MIT", "LICENSE-APACHE"],
				license: pkg.license,
				engines: pkg.engines,
				repository: pkg.repository,
				publishConfig: { access: "public", provenance: true },
			};
			writeFileSync(join(targetDir, "package.json"), `${JSON.stringify(targetPkg, null, 2)}\n`);

			const tgzName = runNpm(["pack", "--pack-destination", resolvedOut], targetDir).split(/\r?\n/).pop();
			if (!tgzName || !existsSync(join(resolvedOut, tgzName))) {
				throw new Error(`Failed to pack ${pkgName}`);
			}
			optionalDependencies[pkgName] = version;
			platformTarballs.push({ name: pkgName, version, file: tgzName });
			checksums.push(`${sha256File(join(resolvedOut, tgzName))}  ${tgzName}`);
			checksums.push(`${sha256File(binaries.get(expectedFile))}  ${expectedFile}`);
		}

		// Stage root package in an isolated directory with exact optionalDependencies so source package.json
		// stays installable via `npm ci` before new platform packages are published.
		const rootStageDir = join(workDir, "root");
		mkdirSync(rootStageDir, { recursive: true });
		for (const file of pkg.files ?? []) {
			copyFileSync(join(ROOT, file), join(rootStageDir, file));
		}
		if (existsSync(join(ROOT, "README.md"))) {
			copyFileSync(join(ROOT, "README.md"), join(rootStageDir, "README.md"));
		}
		const stagedRootPkg = {
			name: pkg.name,
			version,
			description: pkg.description,
			license: pkg.license,
			repository: pkg.repository,
			main: pkg.main,
			types: pkg.types,
			files: pkg.files,
			engines: pkg.engines,
			publishConfig: { access: "public", provenance: true },
			optionalDependencies,
		};
		writeFileSync(join(rootStageDir, "package.json"), `${JSON.stringify(stagedRootPkg, null, 2)}\n`);

		const rootTgz = runNpm(["pack", "--pack-destination", resolvedOut], rootStageDir).split(/\r?\n/).pop();
		if (!rootTgz || !existsSync(join(resolvedOut, rootTgz))) {
			throw new Error(`Failed to pack ${pkg.name}`);
		}
		checksums.push(`${sha256File(join(resolvedOut, rootTgz))}  ${rootTgz}`);

		const manifest = {
			version,
			packages: [...platformTarballs, { name: pkg.name, version, file: rootTgz }],
		};
		writeFileSync(join(resolvedOut, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
		writeFileSync(join(resolvedOut, "SHA256SUMS"), `${checksums.sort().join("\n")}\n`);
		console.log(`Staged ${manifest.packages.length} verified tarballs for ${pkg.name}@${version} in ${resolvedOut}`);
	} finally {
		rmSync(workDir, { recursive: true, force: true });
	}
}

function isAlreadyPublished(name, version) {
	try {
		const out = runNpm(["view", `${name}@${version}`, "version"], ROOT);
		return out === version;
	} catch {
		return false;
	}
}

function publishRelease(stageDir) {
	const resolvedDir = resolve(stageDir);
	const manifest = JSON.parse(readFileSync(join(resolvedDir, "manifest.json"), "utf8"));
	const sumLines = readFileSync(join(resolvedDir, "SHA256SUMS"), "utf8").trim().split(/\r?\n/);
	const expectedSums = new Map();
	for (const line of sumLines) {
		const match = /^([0-9a-f]{64})\s+(.+)$/.exec(line);
		if (!match) throw new Error(`Malformed SHA256SUMS line: ${line}`);
		expectedSums.set(match[2], match[1]);
	}

	// Verify every tarball digest before publishing anything.
	for (const entry of manifest.packages) {
		const tgzPath = join(resolvedDir, entry.file);
		const expected = expectedSums.get(basename(tgzPath));
		if (!expected) throw new Error(`Missing checksum for ${entry.file}`);
		const actual = sha256File(tgzPath);
		if (actual !== expected) {
			throw new Error(`Checksum mismatch for ${entry.file}: expected ${expected}, got ${actual}`);
		}
	}

	// Publish platform packages first, then root package last.
	for (const entry of manifest.packages) {
		if (isAlreadyPublished(entry.name, entry.version)) {
			console.log(`Skipping ${entry.name}@${entry.version} (already published)`);
			continue;
		}
		const tgzPath = join(resolvedDir, entry.file);
		console.log(`Publishing ${entry.name}@${entry.version} from ${entry.file}...`);
		const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
		execFileSync(npmCmd, ["publish", tgzPath, "--provenance", "--access", "public"], {
			cwd: ROOT,
			shell: process.platform === "win32",
			stdio: "inherit",
		});
	}
}

function parseArgs(argv) {
	const args = new Map();
	for (let i = 0; i < argv.length; i++) {
		if (argv[i].startsWith("--") && i + 1 < argv.length) {
			args.set(argv[i].slice(2), argv[i + 1]);
			i++;
		}
	}
	return args;
}

const [command, ...rest] = process.argv.slice(2);
const opts = parseArgs(rest);

if (command === "verify-metadata") {
	const { pkg, version } = verifyMetadata(opts.get("tag"));
	console.log(`Verified ${pkg.name}@${version} metadata (${TARGETS.length} targets)`);
} else if (command === "stage") {
	const artifacts = opts.get("artifacts");
	const out = opts.get("out");
	if (!artifacts || !out) throw new Error("Usage: release.mjs stage --artifacts <dir> --out <dir> [--tag vX.Y.Z]");
	stageRelease(artifacts, out, opts.get("tag"));
} else if (command === "publish") {
	const dir = opts.get("dir");
	if (!dir) throw new Error("Usage: release.mjs publish --dir <dir>");
	publishRelease(dir);
} else {
	throw new Error("Usage: release.mjs <verify-metadata|stage|publish> ...");
}
