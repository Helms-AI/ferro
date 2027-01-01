import { reducedMotion } from './motion';

interface HeatExports extends WebAssembly.Exports {
  step(now: number, nowLength: bigint, plate: number, plateLength: bigint, next: number, width: bigint, height: bigint): void;
}

/** Cells across the longer side of the plate. */
const LONG_SIDE = 320;
const STEPS_PER_FRAME = 10;

interface Channel { readonly radius: number; readonly turns: number }

/** The milled rings, as parts of the picture's width, with the way the metal runs around each. */
const WIDE = { x: 0.637, y: 0.495, channels: [{ radius: 0.137, turns: 1 }, { radius: 0.193, turns: -1 }, { radius: 0.253, turns: 1 }] } as const;
const TALL = { x: 0.496, y: 0.611, channels: [{ radius: 0.179, turns: 1 }, { radius: 0.295, turns: -1 }, { radius: 0.397, turns: 1 }] } as const;
/** Where the page keeps the record that describes the `next` list. */
const LIST = 1024;
const CELLS = 65536;

/** Dark steel, then crimson, orange and pale yellow. */
const HEAT_COLORS: readonly (readonly [number, number, number, number])[] = [
  [0, 90, 8, 14], [0.18, 185, 28, 28], [0.5, 239, 84, 28], [0.8, 255, 176, 64], [1, 255, 240, 205],
];

function colorTable(): Uint8ClampedArray {
  const table = new Uint8ClampedArray(256 * 4);
  for (let index = 0; index < 256; index++) {
    const heat = index / 255;
    const upper = Math.max(1, HEAT_COLORS.findIndex(([at]) => at >= heat));
    const from = HEAT_COLORS[upper - 1]!, to = HEAT_COLORS[upper]!;
    const mix = (heat - from[0]) / (to[0] - from[0]);
    table.set([from[1] + (to[1] - from[1]) * mix, from[2] + (to[2] - from[2]) * mix, from[3] + (to[3] - from[3]) * mix, 255 * Math.min(1, heat * 2.6)], index * 4);
  }
  return table;
}

/** Runs `ferro/heat.ferro` on the plate in the picture. The dark channels carry it, and the solid metal around them holds it back. `signal` stops it. */
export async function startHeat(canvas: HTMLCanvasElement, picture: HTMLImageElement, reading: HTMLElement | null, pause: HTMLButtonElement | null, signal: AbortSignal): Promise<void> {
  const pen = canvas.getContext('2d');
  if (!pen) return;
  await picture.decode();
  if (signal.aborted) return;
  const scale = LONG_SIDE / Math.max(picture.naturalWidth, picture.naturalHeight);
  const width = Math.round(picture.naturalWidth * scale), height = Math.round(picture.naturalHeight * scale), cells = width * height;
  canvas.width = width;
  canvas.height = height;

  const memory = new WebAssembly.Memory({ initial: Math.ceil((CELLS + cells * 24) / 65536) });
  const { instance } = await WebAssembly.instantiateStreaming(fetch(`${import.meta.env.BASE_URL}wasm/heat.wasm`), { env: { __linear_memory: memory } });
  if (signal.aborted) return;
  const { step } = instance.exports as HeatExports;
  const metalAt = CELLS, starts = [CELLS + cells * 8, CELLS + cells * 16] as const;
  const metal = new Float64Array(memory.buffer, metalAt, cells);
  const plates = starts.map(start => new Float64Array(memory.buffer, start, cells));
  const list = new DataView(memory.buffer, LIST);
  list.setBigInt64(8, BigInt(cells), true);
  list.setBigInt64(16, BigInt(cells), true);

  pen.drawImage(picture, 0, 0, width, height);
  const pixels = pen.getImageData(0, 0, width, height).data;
  for (let cell = 0; cell < cells; cell++) {
    const light = ((pixels[cell * 4] ?? 0) + (pixels[cell * 4 + 1] ?? 0) + (pixels[cell * 4 + 2] ?? 0)) / 3;
    metal[cell] = light < 30 ? 0.25 : 0.02;
  }

  const colors = colorTable();
  const frame = pen.createImageData(width, height);
  const upright = height > width;
  const mould = upright ? TALL : WIDE;
  /** The plain part of the plate, under the words, stays cold. */
  const underWords = (x: number, y: number): boolean => upright ? y < height * 0.3 : x < width * 0.36;
  let hot = 0, pointer: { x: number; y: number } | null = null, visible = true, running = false, paused = false, spent = 0, frames = 0;

  const warm = (x: number, y: number, radius: number, onlyChannels: boolean): void => {
    const plate = plates[hot]!;
    for (let row = Math.max(1, Math.floor(y - radius)); row < Math.min(height - 1, y + radius); row++)
      for (let column = Math.max(1, Math.floor(x - radius)); column < Math.min(width - 1, x + radius); column++)
        if ((column - x) ** 2 + (row - y) ** 2 < radius * radius && (!onlyChannels || (metal[row * width + column] ?? 0) > 0.1)) plate[row * width + column] = 1;
  };
  const advance = (steps: number): void => {
    for (let count = 0; count < steps; count++) {
      const next = 1 - hot;
      list.setUint32(0, starts[next]!, true);
      step(starts[hot]!, BigInt(cells), metalAt, BigInt(cells), LIST, BigInt(width), BigInt(height));
      hot = next;
    }
  };
  const draw = (): void => {
    const plate = plates[hot]!;
    for (let cell = 0; cell < cells; cell++) {
      const color = Math.min(255, Math.round((plate[cell] ?? 0) * 255)) * 4;
      frame.data[cell * 4] = colors[color]!;
      frame.data[cell * 4 + 1] = colors[color + 1]!;
      frame.data[cell * 4 + 2] = colors[color + 2]!;
      frame.data[cell * 4 + 3] = colors[color + 3]!;
    }
    pen.putImageData(frame, 0, 0);
  };
  const pour = (time: number): void => {
    for (const { radius, turns } of mould.channels) {
      const angle = turns * time / (radius * 9000) + radius * 20;
      warm(width * (mould.x + Math.cos(angle) * radius), height * mould.y + Math.sin(angle) * width * radius, 4, true);
    }
    if (pointer && !underWords(pointer.x, pointer.y)) warm(pointer.x, pointer.y, 4, false);
  };
  const measured = (): void => {
    const before = performance.now();
    advance(STEPS_PER_FRAME);
    spent += performance.now() - before;
    if (++frames < 90) return;
    if (reading) reading.textContent = `${(spent / frames / STEPS_PER_FRAME).toFixed(2)} ms`;
    frames = 0;
    spent = 0;
  };
  const tick = (time: number): void => {
    if (signal.aborted || !visible || paused || reducedMotion.matches || document.hidden) { running = false; return; }
    pour(time);
    measured();
    draw();
    requestAnimationFrame(tick);
  };
  const run = (): void => {
    if (reducedMotion.matches) {
      for (let moment = 0; moment < 260; moment++) { pour(moment * 16); measured(); }
      draw();
    } else if (!running && !paused) { running = true; requestAnimationFrame(tick); }
  };

  const showPause = (): void => { if (pause) pause.hidden = reducedMotion.matches; };
  pause?.addEventListener('click', () => {
    paused = !paused;
    pause.textContent = paused ? 'Play heat' : 'Pause heat';
    run();
  }, { signal });
  if (pause) pause.textContent = 'Pause heat';
  reducedMotion.addEventListener('change', showPause, { signal });
  showPause();

  const stage = canvas.closest('section') ?? canvas;
  stage.addEventListener('pointermove', event => {
    const box = canvas.getBoundingClientRect();
    const cover = Math.max(box.width / width, box.height / height);
    pointer = {
      x: width / 2 + ((event as PointerEvent).clientX - box.left - box.width / 2) / cover,
      y: height / 2 + ((event as PointerEvent).clientY - box.top - box.height / 2) / cover,
    };
  }, { passive: true, signal });
  stage.addEventListener('pointerleave', () => { pointer = null; }, { signal });
  const watcher = new IntersectionObserver(entries => { visible = entries.some(entry => entry.isIntersecting); if (visible) run(); });
  watcher.observe(canvas);
  signal.addEventListener('abort', () => watcher.disconnect());
  document.addEventListener('visibilitychange', run, { signal });
  reducedMotion.addEventListener('change', run, { signal });
}
