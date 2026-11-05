// Turn the Audio Chill logo into every icon the app and installer need.
// Usage: node scripts/make-icons.mjs <logo image>
import sharp from "sharp";
import pngToIco from "png-to-ico";
import { writeFileSync } from "node:fs";

const src = process.argv[2];
const icons = "../src-tauri/icons";
const meta = await sharp(src).metadata();
const m = Math.round(meta.width * 0.072);
const side = meta.width - 2 * m;
const round = (s, r) => Buffer.from(`<svg width="${s}" height="${s}"><rect width="${s}" height="${s}" rx="${r}" ry="${r}" fill="#fff"/></svg>`);

// The full logo: the dark tile, cropped from its margin, with rounded corners.
const tile = await sharp(src).extract({ left: m, top: m, width: side, height: side }).resize(1024, 1024)
  .composite([{ input: round(1024, 200), blend: "dest-in" }]).png().toBuffer();
writeFileSync(`${icons}/chill-1024.png`, tile);
for (const s of [32, 128, 256]) writeFileSync(`${icons}/chill-${s}.png`, await sharp(tile).resize(s, s).png().toBuffer());
writeFileSync("public/chill-logo.png", await sharp(tile).resize(256, 256).png().toBuffer());

// Small sizes: the detail turns to mush at 16-48 px, so boost contrast and
// saturation so the snowflake-wave still reads in the tray.
const small = await sharp(tile).modulate({ brightness: 1.25, saturation: 1.3 }).linear(1.35, -18).png().toBuffer();
const sizes = [16, 24, 32, 48, 64, 128, 256];
const pngs = await Promise.all(sizes.map((s) => sharp(s <= 48 ? small : tile).resize(s, s, { kernel: "lanczos3" }).png().toBuffer()));
writeFileSync(`${icons}/icon.ico`, await pngToIco(pngs));
writeFileSync(`${icons}/chill-tray-32.png`, pngs[2]);
console.log("icons written");
