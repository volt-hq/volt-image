export type ImageMimeType = "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp";
export type TerminalImageProtocol = "kitty" | "sixel" | "iterm2" | "halfblock";
export type ImageQuality = "balanced" | "high";
export type FitAxis = "native" | "width" | "height";

export interface ImageInfo {
	widthPx: number;
	heightPx: number;
	mimeType: ImageMimeType;
	isAnimated: boolean;
}

export interface ImageLayoutOptions {
	widthPx: number;
	heightPx: number;
	maxWidthCells: number;
	maxHeightCells?: number;
	cellWidthPx: number;
	cellHeightPx: number;
	maxTargetPixels?: number;
}

export interface ImageLayoutResult {
	columns: number;
	rows: number;
	displayWidthPx: number;
	displayHeightPx: number;
	fitAxis: FitAxis;
}

export interface ResizeImageOptions {
	/** Default: 2000 */
	maxWidth?: number;
	/** Default: 2000 */
	maxHeight?: number;
	/** Raw encoded byte limit. Default: 3 MiB. */
	maxBytes?: number;
	/** Initial JPEG quality (1..100). Default: 85. */
	jpegQuality?: number;
}

export interface ResizedImageResult {
	bytes: Buffer;
	mimeType: ImageMimeType;
	originalWidth: number;
	originalHeight: number;
	width: number;
	height: number;
	wasResized: boolean;
}

export interface ClipboardImageResult {
	bytes: Buffer;
	mimeType: ImageMimeType;
}

export interface PrepareTerminalImageOptions {
	protocol: TerminalImageProtocol;
	maxWidthCells: number;
	maxHeightCells?: number;
	cellWidthPx: number;
	cellHeightPx: number;
	backgroundRgb?: readonly [number, number, number];
	/** `"balanced"` (default) favors compact inline rendering; `"high"` uses full resolution/dithering. */
	quality?: ImageQuality;
}

export interface EncodeTerminalImageOptions {
	hiddenTopRows?: number;
	visibleRows?: number;
	imageId?: number;
	/** Kitty only: emit a lightweight placement command (`a=p`) instead of transmitting PNG bytes. */
	placementOnly?: boolean;
	/** Kitty only: whether the terminal should advance the cursor after placement. Default: false. */
	moveCursor?: boolean;
}

export interface EncodedTerminalImage {
	sequence?: string;
	lines?: string[];
	columns: number;
	rows: number;
}

export declare class PreparedTerminalImage {
	readonly protocol: TerminalImageProtocol;
	readonly columns: number;
	readonly rows: number;
	readonly widthPx: number;
	readonly heightPx: number;
	readonly byteSize: number;

	encode(options?: EncodeTerminalImageOptions): EncodedTerminalImage | null;
	dispose(): void;
}

/** Whether the platform-native N-API binding loaded cleanly. */
export declare function isNativeAvailable(): boolean;
/** Load error when `isNativeAvailable()` is false, otherwise null. */
export declare function getNativeLoadError(): unknown;

/** Fast header-only format and dimension probe (zero pixel decode). */
export declare function probeImage(bytes: Buffer | Uint8Array): ImageInfo | null;

/** Compute terminal cell footprint and display dimensions without decoding pixels. */
export declare function calculateImageLayout(options: ImageLayoutOptions): ImageLayoutResult;

/** Resize and re-encode an image on the libuv worker pool to fit dimension and byte limits. */
export declare function resizeImage(
	bytes: Buffer | Uint8Array,
	options?: ResizeImageOptions,
): Promise<ResizedImageResult | null>;

/** Decode any supported image format and re-encode it as PNG on the libuv worker pool. */
export declare function convertToPng(bytes: Buffer | Uint8Array): Promise<Buffer | null>;

/**
 * Read an image from the native OS clipboard on the libuv worker pool.
 * Currently implemented on Windows; resolves to `null` on other platforms or when no image is available.
 */
export declare function readClipboardImage(): Promise<ClipboardImageResult | null>;

/** Decode, resize, alpha-composite, and prepare a terminal image on the libuv worker pool. */
export declare function prepareTerminalImage(
	bytes: Buffer | Uint8Array,
	options: PrepareTerminalImageOptions,
): Promise<PreparedTerminalImage | null>;

/** Synchronous variant of `prepareTerminalImage`. */
export declare function prepareTerminalImageSync(
	bytes: Buffer | Uint8Array,
	options: PrepareTerminalImageOptions,
): PreparedTerminalImage | null;
