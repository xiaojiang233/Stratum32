// Rasterize a temporary mask only. GDI composites it into the selected guest DIB.
export function rasterize(text, height, bold) {
  const c = document.createElement('canvas');
  const g = c.getContext('2d', { willReadFrequently: true });
  const font =
    (bold ? 'bold ' : '') +
    height +
    'px "MS Gothic", "Yu Gothic", "Microsoft YaHei", "SimSun", monospace';
  g.font = font;
  c.width = Math.min(4096, Math.max(1, Math.ceil(g.measureText(text).width)));
  c.height = height;
  g.font = font;
  g.textBaseline = 'middle';
  g.fillText(text, 0, height / 2);
  const pixels = g.getImageData(0, 0, c.width, height).data;
  return Uint8Array.from({length: c.width * height}, (_, i) => pixels[4 * i + 3]);
}
