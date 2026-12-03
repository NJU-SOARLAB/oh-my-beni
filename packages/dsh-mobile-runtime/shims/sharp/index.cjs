"use strict";
const fs = require("node:fs");

function toBuffer(input) {
  if (Buffer.isBuffer(input)) return input;
  if (input instanceof Uint8Array) return Buffer.from(input.buffer, input.byteOffset, input.byteLength);
  if (typeof input === "string") return fs.readFileSync(input);
  return Buffer.alloc(0);
}

function parseImageMeta(buf) {
  if (!buf || buf.length < 4) {
    throw new Error("Input buffer contains unsupported image format");
  }
  let format = null;
  let width = 640;
  let height = 360;
  let channels = 3;

  if (buf.length >= 24 && buf[0] === 0x89 && buf[1] === 0x50 && buf[2] === 0x4e && buf[3] === 0x47) {
    format = "png";
    width = buf.readUInt32BE(16);
    height = buf.readUInt32BE(20);
    const colorType = buf.length > 25 ? buf[25] : 6;
    channels = colorType === 6 || colorType === 4 ? 4 : 3;
  } else if (buf.length >= 10 && buf.subarray(0, 3).toString("ascii") === "GIF") {
    format = "gif";
    width = buf.readUInt16LE(6);
    height = buf.readUInt16LE(8);
  } else if (
    buf.length >= 30 &&
    buf.subarray(0, 4).toString("ascii") === "RIFF" &&
    buf.subarray(8, 12).toString("ascii") === "WEBP"
  ) {
    format = "webp";
    const chunk = buf.subarray(12, 16).toString("ascii");
    if (chunk === "VP8X" && buf.length >= 30) {
      width = 1 + (buf[24] | (buf[25] << 8) | (buf[26] << 16));
      height = 1 + (buf[27] | (buf[28] << 8) | (buf[29] << 16));
      channels = (buf[20] & 0x10) ? 4 : 3;
    } else if (chunk === "VP8 " && buf.length >= 30) {
      width = buf.readUInt16LE(26) & 0x3fff;
      height = buf.readUInt16LE(28) & 0x3fff;
    } else if (chunk === "VP8L" && buf.length >= 25) {
      const bits = buf.readUInt32LE(21);
      width = (bits & 0x3fff) + 1;
      height = ((bits >> 14) & 0x3fff) + 1;
      channels = (bits & 0x10000000) ? 4 : 3;
    }
  } else if (buf.length >= 4 && buf[0] === 0xff && buf[1] === 0xd8) {
    format = "jpeg";
    let offset = 2;
    while (offset + 4 < buf.length) {
      if (buf[offset] !== 0xff) break;
      while (offset < buf.length && buf[offset] === 0xff) offset += 1;
      if (offset >= buf.length) break;
      const marker = buf[offset];
      offset += 1;
      if (marker === 0xd8 || marker === 0xd9 || (marker >= 0xd0 && marker <= 0xd7)) continue;
      if (marker === 0xda) break;
      if (offset + 2 > buf.length) break;
      const len = buf.readUInt16BE(offset);
      if (len < 2 || offset + len > buf.length) break;
      if (
        (marker >= 0xc0 && marker <= 0xc3) ||
        (marker >= 0xc5 && marker <= 0xc7) ||
        (marker >= 0xc9 && marker <= 0xcb) ||
        (marker >= 0xcd && marker <= 0xcf)
      ) {
        if (offset + 7 <= buf.length) {
          height = buf.readUInt16BE(offset + 3);
          width = buf.readUInt16BE(offset + 5);
        }
        break;
      }
      offset += len;
    }
  }

  if (!format) {
    throw new Error("Input buffer contains unsupported image format");
  }
  return {
    format,
    width,
    height,
    channels,
    size: buf.length,
    depth: "uchar",
    space: "srgb",
    hasAlpha: channels === 4,
  };
}

class SharpShim {
  constructor(input) {
    this._buf = toBuffer(input);
    this._meta = parseImageMeta(this._buf);
  }
  clone() { return new SharpShim(this._buf); }
  raw() { return this; }
  rotate() { return this; }
  autoOrient() { return this; }
  resize() { return this; }
  toColourspace() { return this; }
  toColorspace() { return this; }
  flatten() { return this; }
  removeAlpha() { return this; }
  ensureAlpha() { return this; }
  jpeg() { return this; }
  png() { return this; }
  webp() { return this; }
  toFormat() { return this; }
  withMetadata() { return this; }
  keepExif() { return this; }
  keepIccProfile() { return this; }
  async metadata() { return { ...this._meta }; }
  async toBuffer(opts) {
    if (opts && opts.resolveWithObject) {
      return { data: this._buf, info: { ...this._meta } };
    }
    return this._buf;
  }
  async toFile(filePath) {
    fs.writeFileSync(filePath, this._buf);
    return { ...this._meta };
  }
}

function sharp(input) {
  return new SharpShim(input);
}
sharp.cache = () => ({});
sharp.concurrency = () => 1;
sharp.simd = () => false;
sharp.default = sharp;
module.exports = sharp;
