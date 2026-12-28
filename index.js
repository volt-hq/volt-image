"use strict";

let binding = null;
let loadError = null;

try {
	binding = require("./binding.js");
} catch (error) {
	loadError = error;
}

function isNativeAvailable() {
	return binding !== null;
}

function getNativeLoadError() {
	return loadError;
}

function requireBinding() {
	if (!binding) {
		throw loadError ?? new Error("@hansjm10/volt-image native binding is unavailable on this platform");
	}
	return binding;
}

module.exports = {
	isNativeAvailable,
	getNativeLoadError,
	probeImage(bytes) {
		return requireBinding().probeImage(bytes);
	},
	calculateImageLayout(options) {
		return requireBinding().calculateImageLayout(options);
	},
	resizeImage(bytes, options) {
		return requireBinding().resizeImage(bytes, options);
	},
	convertToPng(bytes) {
		return requireBinding().convertToPng(bytes);
	},
	readClipboardImage() {
		return requireBinding().readClipboardImage();
	},
	prepareTerminalImage(bytes, options) {
		return requireBinding().prepareTerminalImage(bytes, options);
	},
	prepareTerminalImageSync(bytes, options) {
		return requireBinding().prepareTerminalImageSync(bytes, options);
	},
	get PreparedTerminalImage() {
		return requireBinding().PreparedTerminalImage;
	},
};
