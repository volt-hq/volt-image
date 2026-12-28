import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { deflateSync } from "node:zlib";
import voltImage from "../index.js";

const {
	isNativeAvailable,
	probeImage,
	calculateImageLayout,
	resizeImage,
	convertToPng,
	readClipboardImage,
	prepareTerminalImage,
	prepareTerminalImageSync,
} = voltImage;

/** Build a valid minimal uncompressed RGBA PNG without external JS deps. */
function makeSolidPng(width, height, [r, g, b, a]) {
	const crcTable = new Uint32Array(256);
	for (let n = 0; n < 256; n++) {
		let c = n;
		for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
		crcTable[n] = c >>> 0;
	}
	const crc32 = (buf) => {
		let c = 0xffffffff;
		for (let i = 0; i < buf.length; i++) c = crcTable[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
		return (c ^ 0xffffffff) >>> 0;
	};
	const chunk = (type, data) => {
		const out = Buffer.alloc(12 + data.length);
		out.writeUInt32BE(data.length, 0);
		out.write(type, 4, "ascii");
		data.copy(out, 8);
		out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length);
		return out;
	};
	const ihdr = Buffer.alloc(13);
	ihdr.writeUInt32BE(width, 0);
	ihdr.writeUInt32BE(height, 4);
	ihdr[8] = 8; // bit depth
	ihdr[9] = 6; // RGBA
	const raw = Buffer.alloc((width * 4 + 1) * height);
	for (let y = 0; y < height; y++) {
		const rowOff = y * (width * 4 + 1);
		raw[rowOff] = 0;
		for (let x = 0; x < width; x++) {
			const off = rowOff + 1 + x * 4;
			raw[off] = (r + x * 3) & 0xff;
			raw[off + 1] = (g + y * 5) & 0xff;
			raw[off + 2] = (b + x + y) & 0xff;
			raw[off + 3] = a;
		}
	}
	const compressed = deflateSync(raw);
	return Buffer.concat([
		Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
		chunk("IHDR", ihdr),
		chunk("IDAT", compressed),
		chunk("IEND", Buffer.alloc(0)),
	]);
}

describe("@hansjm10/volt-image", () => {
	it("loads the native binding cleanly", () => {
		assert.equal(isNativeAvailable(), true);
	});

	it("probes PNG dimensions without full decode", () => {
		const png = makeSolidPng(72, 54, [40, 120, 200, 255]);
		assert.deepEqual(probeImage(png), {
			widthPx: 72,
			heightPx: 54,
			mimeType: "image/png",
			isAnimated: false,
		});
		assert.equal(probeImage(Buffer.from("not-an-image")), null);
	});

	it("calculates terminal cell geometry without upscaling", () => {
		const native = calculateImageLayout({
			widthPx: 18,
			heightPx: 36,
			maxWidthCells: 80,
			cellWidthPx: 9,
			cellHeightPx: 18,
		});
		assert.equal(native.columns, 2);
		assert.equal(native.rows, 2);
		assert.equal(native.fitAxis, "native");
	});

	it("resizes oversized images asynchronously within dimension and byte limits", async () => {
		const png = makeSolidPng(320, 240, [20, 80, 160, 255]);
		const resized = await resizeImage(png, { maxWidth: 80, maxHeight: 80, maxBytes: 16 * 1024 });
		assert.ok(resized);
		assert.equal(resized.wasResized, true);
		assert.equal(resized.originalWidth, 320);
		assert.equal(resized.originalHeight, 240);
		assert.ok(resized.width <= 80 && resized.height <= 80);
		assert.ok(resized.bytes.length <= 16 * 1024);

		// Small in-budget image passes through untouched.
		const passthrough = await resizeImage(png, { maxWidth: 500, maxHeight: 500, maxBytes: 1024 * 1024 });
		assert.ok(passthrough);
		assert.equal(passthrough.wasResized, false);
		assert.equal(passthrough.mimeType, "image/png");

		// Malformed or truncated images (including truncated trailing IEND) are rejected even within limits.
		const truncatedPng = png.subarray(0, 40);
		assert.ok(probeImage(truncatedPng));
		assert.equal(await resizeImage(truncatedPng), null);
		assert.equal(await convertToPng(truncatedPng), null);
		const truncatedIend = png.subarray(0, png.length - 4);
		assert.equal(await resizeImage(truncatedIend), null);
		assert.equal(await convertToPng(truncatedIend), null);
		assert.equal(await resizeImage(png, { maxWidth: 500, maxHeight: 500, maxBytes: 0 }), null);
	});

	it("converts supported formats to PNG asynchronously", async () => {
		const tinyWebp = Buffer.from("UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA", "base64");
		const pngBytes = await convertToPng(tinyWebp);
		assert.ok(pngBytes);
		assert.deepEqual(probeImage(pngBytes), {
			widthPx: 1,
			heightPx: 1,
			mimeType: "image/png",
			isAnimated: false,
		});
		assert.equal(await convertToPng(Buffer.from("not-an-image")), null);
	});

	it("exports readClipboardImage and resolves without throwing", async () => {
		const clip = await readClipboardImage();
		if (process.platform !== "win32") {
			assert.equal(clip, null);
		} else if (clip !== null) {
			assert.ok(Buffer.isBuffer(clip.bytes) && clip.bytes.length > 0);
			assert.ok(probeImage(clip.bytes));
			assert.match(clip.mimeType, /^image\/(png|jpeg|gif|webp)$/);
		}
	});

	it("prepares and crops Kitty, Sixel, iTerm2, and halfblock images", async () => {
		const png = makeSolidPng(72, 54, [200, 90, 40, 255]);
		const baseOpts = {
			maxWidthCells: 20,
			maxHeightCells: 10,
			cellWidthPx: 9,
			cellHeightPx: 18,
			backgroundRgb: [16, 16, 20],
			quality: "balanced",
		};

		// Kitty (async + placementOnly + crop)
		const kitty = await prepareTerminalImage(png, { ...baseOpts, protocol: "kitty" });
		assert.ok(kitty);
		assert.equal(kitty.columns, 8);
		assert.equal(kitty.rows, 3);
		assert.ok(kitty.byteSize > 0);
		const kittyFull = kitty.encode({ imageId: 7 });
		assert.ok(kittyFull?.sequence?.startsWith("\x1b_Ga=T,f=100,q=2,C=1,i=7"));
		const kittyPlacement = kitty.encode({ imageId: 7, placementOnly: true, hiddenTopRows: 1, visibleRows: 2 });
		assert.ok(kittyPlacement?.sequence?.startsWith("\x1b_Ga=p,q=2,C=1,i=7,y=18,h=36"));
		kitty.dispose();
		assert.equal(kitty.encode(), null);

		// Sixel (sync + band-sliced crop)
		const sixel = prepareTerminalImageSync(png, { ...baseOpts, protocol: "sixel" });
		assert.ok(sixel);
		assert.equal(sixel.rows, 3);
		const sixelFull = sixel.encode();
		assert.ok(sixelFull?.sequence?.startsWith('\x1b7\x1bP0;1;0q"1;1;72;54'));
		assert.ok(sixelFull?.sequence?.endsWith("\x1b\\\x1b8"));
		const sixelCrop = sixel.encode({ hiddenTopRows: 1, visibleRows: 2 });
		assert.ok(sixelCrop?.sequence?.startsWith('\x1b7\x1bP0;1;0q"1;1;72;36'));
		sixel.dispose();

		// iTerm2 (full ok, cropped returns null)
		const iterm2 = prepareTerminalImageSync(png, { ...baseOpts, protocol: "iterm2" });
		assert.ok(iterm2);
		assert.ok(iterm2.encode()?.sequence?.startsWith("\x1b]1337;File=inline=1;"));
		assert.equal(iterm2.encode({ hiddenTopRows: 1, visibleRows: 2 }), null);
		iterm2.dispose();

		// Half-block (ANSI lines + row slicing)
		const halfblock = prepareTerminalImageSync(png, { ...baseOpts, protocol: "halfblock" });
		assert.ok(halfblock);
		const hbFull = halfblock.encode();
		assert.ok(Array.isArray(hbFull?.lines) && hbFull.lines.length === halfblock.rows);
		assert.ok(hbFull.lines[0].includes("\x1b["));
		const hbSlice = halfblock.encode({ hiddenTopRows: 1, visibleRows: 1 });
		assert.equal(hbSlice?.lines?.length, 1);
		halfblock.dispose();
	});
});
