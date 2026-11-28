// Renders the macOS menu-bar template icon (and a colour tray icon for Windows)
// Requires `rsvg-convert` (brew install librsvg). Run via `npm run icons`.
import { execFileSync } from "node:child_process";
const out = "src-tauri/icons";
execFileSync("rsvg-convert", ["-w", "44", "-h", "44", "assets/tray-template.svg", "-o", `${out}/tray-template.png`]);
execFileSync("rsvg-convert", ["-w", "88", "-h", "88", "assets/tray-template.svg", "-o", `${out}/tray-template@2x.png`]);
console.log("tray icons written");
