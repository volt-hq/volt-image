# `@hansjm10/volt-image`

Native Rust (N-API) image probing, model-upload resizing, and multi-protocol terminal graphics encoding for Node.js.

## Features
- **Formats:** PNG, JPEG, GIF, WebP (pure Rust via `image-webp`), and BMP — zero C dependencies.
- **Fast header probing:** `probeImage()` reads dimensions and animation flags without decoding pixels.
- **SIMD resizing & conversion:** Premultiplied-alpha `fast_image_resize` + PNG/JPEG budget fitting (`resizeImage()`) and format conversion (`convertToPng()`) off the main thread.
- **Native Windows clipboard:** `readClipboardImage()` reads PNG, DIBv5/DIB, and file-drop images directly via Win32 APIs off the main thread without spawning PowerShell.
- **Terminal protocols:** Kitty (`a=T` + `a=p` placement reuse & vertical crop), Sixel (Wu quantization via `icy_sixel` + 6-row band-sliced vertical crop), iTerm2 (OSC 1337), and truecolor Unicode half-blocks (`▀`/`▄`).
- **Graceful unavailability:** `isNativeAvailable()` lets callers fall back to text placeholders on unsupported platforms.

## Development
```bash
npm install
npm run build
npm run check
```
