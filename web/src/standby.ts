// Default Windows 2000 Classic desktop standby background (#3A6EA5).
export function drawStandby(canvas: HTMLCanvasElement) {
  const g = canvas.getContext('2d')!;
  const { width: w, height: h } = canvas;
  g.fillStyle = '#3a6ea5';
  g.fillRect(0, 0, w, h);
}
