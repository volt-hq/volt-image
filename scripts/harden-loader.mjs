import { readFileSync, writeFileSync } from "node:fs";

const path = new URL("../binding.js", import.meta.url);
const source = readFileSync(path, "utf8");
const hardened = source.replaceAll(
	" && process.env.NAPI_RS_ENFORCE_VERSION_CHECK && process.env.NAPI_RS_ENFORCE_VERSION_CHECK !== '0'",
	"",
);
if (hardened === source) {
	throw new Error("Expected NAPI_RS_ENFORCE_VERSION_CHECK guard in binding.js");
}
writeFileSync(path, hardened);
