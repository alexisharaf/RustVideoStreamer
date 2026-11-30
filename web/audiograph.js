// Общая отрисовка звуковой волны для главной страницы и /audiograph.

const HEADER_LEN = 19;
const COLUMN_MS = 20;
const COLUMN_PX = 3;
const STORAGE_KEY = 'videostreamer-connected';

/** null — пользователь ещё не переключал подключение, true/false — сохранённый выбор. */
export function storedState() {
  try {
    const value = localStorage.getItem(STORAGE_KEY);
    return value === null ? null : value === 'true';
  } catch {
    return null;
  }
}

export function rememberConnected(connected) {
  try {
    localStorage.setItem(STORAGE_KEY, connected ? 'true' : 'false');
  } catch {
    // Приватный режим может запрещать localStorage — просто игнорируем.
  }
}

function newAcc() {
  return { min: 1, max: -1, sumSq: 0, count: 0 };
}

/**
 * Создаёт график waveform на переданном canvas.
 * configure(sampleRate, channels) задаёт масштаб по времени,
 * push(DataView) принимает бинарный кадр протокола (kind=2),
 * stats() возвращает текущие RMS/пик/счётчик кадров.
 */
export function createWaveform(canvas) {
  const ctx = canvas.getContext('2d');
  let sampleRate = 0;
  let channels = 1;
  let framesPerColumn = 1;
  let capacity = 300;
  let columns = [];
  let acc = newAcc();
  let pendingFrames = 0;
  let audioFrames = 0;
  let rafHandle = 0;

  function reset() {
    columns = [];
    acc = newAcc();
    pendingFrames = 0;
    audioFrames = 0;
  }

  function configure(rate, ch) {
    sampleRate = Math.max(1, Number(rate) || 48000);
    channels = Math.max(1, Number(ch) || 1);
    framesPerColumn = Math.max(1, Math.round(sampleRate * COLUMN_MS / 1000));
    reset();
  }

  function pushColumn() {
    if (acc.count === 0) return;
    columns.push({
      min: acc.min,
      max: acc.max,
      rms: Math.sqrt(acc.sumSq / acc.count),
    });
    if (columns.length > capacity) columns.splice(0, columns.length - capacity);
    acc = newAcc();
  }

  function push(view) {
    if (!sampleRate || view.byteLength < HEADER_LEN) return;
    const totalSamples = Math.floor((view.byteLength - HEADER_LEN) / 2);
    const frames = Math.floor(totalSamples / channels);
    if (frames === 0) return;

    audioFrames++;
    for (let frame = 0; frame < frames; frame++) {
      let sum = 0;
      const base = HEADER_LEN + frame * channels * 2;
      for (let ch = 0; ch < channels; ch++) {
        sum += view.getInt16(base + ch * 2, true);
      }
      const value = sum / channels / 32768;

      if (value < acc.min) acc.min = value;
      if (value > acc.max) acc.max = value;
      acc.sumSq += value * value;
      acc.count++;

      if (++pendingFrames >= framesPerColumn) {
        pushColumn();
        pendingFrames = 0;
      }
    }
  }

  function stats() {
    const last = columns[columns.length - 1];
    return {
      rms: last ? last.rms : 0,
      peak: last ? Math.max(Math.abs(last.min), Math.abs(last.max)) : 0,
      frames: audioFrames,
      windowSeconds: capacity * COLUMN_MS / 1000,
      hasSignal: columns.length > 0,
    };
  }

  function resize() {
    const rect = canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.max(1, Math.round(rect.width * dpr));
    canvas.height = Math.max(1, Math.round(rect.height * dpr));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    capacity = Math.max(1, Math.ceil(rect.width / COLUMN_PX));
    if (columns.length > capacity) columns.splice(0, columns.length - capacity);
  }

  function drawGrid(width, height) {
    ctx.fillStyle = '#05080d';
    ctx.fillRect(0, 0, width, height);

    ctx.strokeStyle = 'rgba(139, 148, 158, 0.16)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (const level of [-1, -0.5, 0, 0.5, 1]) {
      const y = Math.round(height / 2 - level * height * 0.46) + 0.5;
      ctx.moveTo(0, y);
      ctx.lineTo(width, y);
    }
    const verticalStep = Math.max(48, Math.round(width / 8));
    for (let x = 0; x <= width; x += verticalStep) {
      ctx.moveTo(Math.round(x) + 0.5, 0);
      ctx.lineTo(Math.round(x) + 0.5, height);
    }
    ctx.stroke();
  }

  function frame() {
    const rect = canvas.getBoundingClientRect();
    const width = rect.width;
    const height = rect.height;
    if (width > 0 && height > 0) {
      const mid = height / 2;
      const amp = height * 0.46;
      const step = width / capacity;

      drawGrid(width, height);

      const visible = columns.slice(-capacity);
      for (let i = 0; i < visible.length; i++) {
        const col = visible[i];
        const x = width - (visible.length - i) * step + step / 2;
        const alpha = 0.25 + 0.75 * (i / Math.max(1, visible.length - 1));

        ctx.lineWidth = Math.max(1, step * 0.7);
        ctx.strokeStyle = `rgba(63, 185, 145, ${alpha})`;
        ctx.beginPath();
        ctx.moveTo(x, mid - col.max * amp);
        ctx.lineTo(x, mid - col.min * amp);
        ctx.stroke();

        ctx.lineWidth = Math.max(1, step * 0.35);
        ctx.strokeStyle = `rgba(230, 237, 243, ${alpha})`;
        ctx.beginPath();
        ctx.moveTo(x, mid - col.rms * amp);
        ctx.lineTo(x, mid + col.rms * amp);
        ctx.stroke();
      }
    }
    rafHandle = requestAnimationFrame(frame);
  }

  window.addEventListener('resize', resize);
  resize();
  rafHandle = requestAnimationFrame(frame);

  return {
    configure,
    push,
    reset,
    stats,
    destroy() {
      cancelAnimationFrame(rafHandle);
      window.removeEventListener('resize', resize);
    },
  };
}
