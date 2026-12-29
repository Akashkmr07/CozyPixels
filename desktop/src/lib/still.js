// Small stills made in the webview, for videos and for pictures the backend can't read.

const WIDTH = 384;
const HEIGHT = 240;
const LOAD_TIMEOUT = 8_000;

/** Runs a few jobs at a time. `cancel` drops the job if it has not started yet. */
function makeQueue(atOnce) {
  const waiting = [];
  let running = 0;

  const next = () => {
    while (running < atOnce && waiting.length) {
      running += 1;
      // Newest first: those are the cards on screen now.
      const { work, resolve, reject } = waiting.pop();
      work().then(resolve, reject).finally(() => {
        running -= 1;
        next();
      });
    }
  };

  return (work) => {
    let job;
    const promise = new Promise((resolve, reject) => {
      job = { work, resolve, reject };
      waiting.push(job);
    });
    next();
    return {
      promise,
      cancel: () => {
        const at = waiting.indexOf(job);
        if (at !== -1) waiting.splice(at, 1);
      },
    };
  };
}

export const queueImage = makeQueue(3);
/** Decode up to 4 tiny video previews in parallel so local video folders populate quickly. */
export const queueVideo = makeQueue(4);

function isNearlyBlack(ctx) {
  try {
    const { data } = ctx.getImageData(0, 0, WIDTH, HEIGHT);
    let sum = 0;
    let samples = 0;
    // Sparse pixel stride for sub-millisecond black-frame detection.
    for (let i = 0; i < data.length; i += 256) {
      sum += data[i] + data[i + 1] + data[i + 2];
      samples += 3;
    }
    return samples > 0 && sum / samples < 6;
  } catch {
    return false;
  }
}

function drawFrame(ctx, source, width, height) {
  const scale = Math.max(WIDTH / width, HEIGHT / height);
  const [w, h] = [width * scale, height * scale];
  ctx.clearRect(0, 0, WIDTH, HEIGHT);
  ctx.drawImage(source, (WIDTH - w) / 2, (HEIGHT - h) / 2, w, h);
}

function shrink(source, width, height) {
  if (!width || !height) throw new Error('Media has no visible dimensions');
  const canvas = document.createElement('canvas');
  canvas.width = WIDTH;
  canvas.height = HEIGHT;
  const ctx = canvas.getContext('2d');
  drawFrame(ctx, source, width, height);
  return { url: canvas.toDataURL('image/jpeg', 0.78), black: isNearlyBlack(ctx) };
}

const loaded = (element, event) =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('Took too long to load')), LOAD_TIMEOUT);
    element.addEventListener(event, () => (clearTimeout(timer), resolve()), { once: true });
    element.addEventListener('error', () => (clearTimeout(timer), reject(new Error('Could not be read'))), { once: true });
  });

const waitForFrame = (video) =>
  typeof video.requestVideoFrameCallback === 'function'
    ? new Promise((resolve) => {
        const timer = setTimeout(resolve, 60);
        video.requestVideoFrameCallback(() => {
          clearTimeout(timer);
          resolve();
        });
      })
    : new Promise((resolve) => setTimeout(resolve, 20));

async function captureAt(video, time) {
  if (Number.isFinite(time) && time > 0 && Math.abs(video.currentTime - time) > 0.05) {
    const seeked = loaded(video, 'seeked');
    video.currentTime = time;
    await seeked;
  }
  await waitForFrame(video);
  return shrink(video, video.videoWidth, video.videoHeight);
}

/** A representative non-black frame of a video. */
export async function stillOfVideo(url) {
  const video = document.createElement('video');
  video.crossOrigin = 'anonymous'; // a canvas can't be read back without it
  video.muted = true;
  video.playsInline = true;
  video.preload = 'auto';
  const ready = loaded(video, 'loadeddata');
  video.src = url;
  try {
    await ready;
    if (!video.videoWidth || !video.videoHeight) throw new Error('Video has no image track');
    const duration = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    const firstTime = duration > 0.4 ? Math.min(0.4, duration * 0.1) : 0;
    const first = await captureAt(video, firstTime);
    if (!first.black || duration <= 0.8) return first.url;
    // Fade-in or dark intro frame: sample deeper into the clip once.
    const secondTime = Math.min(2.0, duration * 0.3);
    const second = await captureAt(video, secondTime);
    return second.black ? first.url : second.url;
  } finally {
    // Frees the decoder now instead of whenever the element is collected.
    video.removeAttribute('src');
    video.load();
  }
}

export async function stillOfImage(url) {
  const image = new Image();
  image.crossOrigin = 'anonymous';
  image.src = url;
  await image.decode();
  return shrink(image, image.naturalWidth, image.naturalHeight).url;
}
