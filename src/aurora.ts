// Aurora: onda de luz arco-íris que nasce no canto inferior direito e se espalha pela
// janela como onda de mar, ondulando só o conteúdo por onde passa. Toca antes de reiniciar.
//
// Dois canvas por quadro: o mapa de deslocamento (pequeno, esticado na janela por um
// filtro SVG aplicado ao body) e o brilho (fora do body, para não se deformar junto).

const DURATION = 850;
const NS = "http://www.w3.org/2000/svg";
/** Resolução do mapa de deslocamento (o filtro estica com suavização). */
const MAP_W = 112;
/** Resolução do brilho, em fração da janela (ele é borrado de qualquer jeito). */
const GLOW_SCALE = 1 / 3;
const COLORS = ["#ff4fd8", "#ffb547", "#f8ff5c", "#4dffb0", "#47b5ff", "#8a5cff", "#ff4fd8"];

/** Toca a animação. Resolve quando ela termina.
 * `at` (0–1): desenha só esse instante e para (para conferir o visual). */
export function playAurora(at?: number): Promise<void> {
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const w = innerWidth;
  const h = innerHeight;
  // Nasce no canto inferior direito; as cristas passam do canto oposto.
  const cx = w;
  const cy = h;
  const rMax = Math.hypot(w, h) * 1.2;

  // Brilho: fora do body, por cima de tudo.
  const glow = document.createElement("canvas");
  glow.className = "aurora";
  glow.width = Math.ceil(w * GLOW_SCALE);
  glow.height = Math.ceil(h * GLOW_SCALE);
  document.documentElement.appendChild(glow);
  const g = glow.getContext("2d")!;

  // Mapa de deslocamento: canvas pequeno → feImage esticado na janela.
  const mw = MAP_W;
  const mh = Math.max(1, Math.round((MAP_W * h) / w));
  const map = document.createElement("canvas");
  map.width = mw;
  map.height = mh;
  const m = map.getContext("2d")!;
  const px = m.createImageData(mw, mh);

  const svg = document.createElementNS(NS, "svg");
  svg.setAttribute("width", "0");
  svg.setAttribute("height", "0");
  svg.style.position = "absolute";
  svg.innerHTML = `<filter id="aurora-warp" filterUnits="userSpaceOnUse" primitiveUnits="userSpaceOnUse"
      x="0" y="0" width="${w}" height="${h}" color-interpolation-filters="sRGB">
      <feImage x="0" y="0" width="${w}" height="${h}" preserveAspectRatio="none" result="mapa"/>
      <feDisplacementMap in="SourceGraphic" in2="mapa" scale="0" xChannelSelector="R" yChannelSelector="G"/>
    </filter>`;
  const feImg = svg.querySelector("feImage")!;
  const disp = svg.querySelector("feDisplacementMap")!;
  document.body.appendChild(svg);
  const target = document.body;
  const prev = target.style.filter;
  let warp = !reduce;
  if (warp) target.style.filter = "url(#aurora-warp)";

  /** Raio da crista no ângulo `th`: contorno ondulado que muda com o tempo. */
  const crest = (r: number, th: number, t: number) => r * (1 + 0.035 * Math.sin(5 * th + t / 70) + 0.025 * Math.sin(9 * th - t / 45));

  const drawGlow = (r: number, t: number, o: number) => {
    g.setTransform(GLOW_SCALE, 0, 0, GLOW_SCALE, 0, 0);
    g.clearRect(0, 0, w, h);
    g.lineCap = "round";
    g.lineJoin = "round";
    // O arco-íris inteiro cabe no quarto visível (da esquerda para cima), girando devagar.
    const grad = g.createConicGradient(Math.PI * 0.95 - t / 900, cx, cy);
    COLORS.forEach((c, i) => grad.addColorStop((0.3 * i) / (COLORS.length - 1), c));
    // Crista principal e uma segunda, mais fraca, logo atrás (como no mar).
    for (const [k, alpha, width] of [
      [1, 1, 0.32],
      [0.74, 0.45, 0.18],
    ] as const) {
      g.globalAlpha = o * alpha;
      g.strokeStyle = grad;
      g.lineWidth = Math.max(8, r * k * width);
      g.beginPath();
      // Só o quarto de círculo que aparece (do canto para cima e para a esquerda), com folga.
      for (let a = 0; a <= 64; a++) {
        const th = Math.PI * 0.9 + (a / 64) * Math.PI * 0.7;
        const rr = crest(r * k, th, t + k * 200);
        const x = cx + rr * Math.cos(th);
        const y = cy + rr * Math.sin(th);
        if (a === 0) g.moveTo(x, y);
        else g.lineTo(x, y);
      }
      g.stroke();
    }
  };

  const drawMap = (r: number, t: number) => {
    const d = px.data;
    const sx = w / mw;
    const sy = h / mh;
    for (let j = 0; j < mh; j++) {
      for (let i = 0; i < mw; i++) {
        const dx = (i + 0.5) * sx - cx;
        const dy = (j + 0.5) * sy - cy;
        const dist = Math.hypot(dx, dy) || 1;
        const th = Math.atan2(dy, dx);
        let vx = 0;
        let vy = 0;
        for (const [k, amp] of [
          [1, 1],
          [0.74, 0.45],
        ] as const) {
          const rr = crest(r * k, th, t + k * 200);
          const wid = 0.16 * rr + 30;
          const band = Math.exp(-(((dist - rr) / wid) ** 2)) * amp;
          if (band < 0.01) continue;
          // Ondas que correm para fora e torcem com o ângulo: mar, não lente fixa.
          const sea = Math.sin(dist / 34 - t / 40 + 2 * Math.sin(3 * th + t / 250));
          const side = Math.sin(7 * th + dist / 55 - t / 90);
          const push = band * (0.55 + 0.45 * sea);
          const twist = band * 0.4 * side;
          vx += (dx / dist) * push - (dy / dist) * twist;
          vy += (dy / dist) * push + (dx / dist) * twist;
        }
        const n = (j * mw + i) * 4;
        d[n] = 128 + 127 * Math.max(-1, Math.min(1, vx));
        d[n + 1] = 128 + 127 * Math.max(-1, Math.min(1, vy));
        d[n + 2] = 128;
        d[n + 3] = 255;
      }
    }
    m.putImageData(px, 0, 0);
    const url = map.toDataURL();
    feImg.setAttribute("href", url);
    feImg.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", url);
  };

  const frame = (p: number) => {
    // Começa devagar e acelera, como no original.
    const e = 1 - Math.pow(1 - p, 1.6);
    const r = Math.max(1, rMax * (0.03 + 0.97 * e));
    // Acende rápido, fica, e apaga no fim.
    const o = Math.min(1, p / 0.15) * Math.min(1, (1 - p) / 0.2);
    const t = p * DURATION;
    drawGlow(r, t, reduce ? o * 0.5 : o * 0.8);
    if (!warp) return;
    drawMap(r, t);
    disp.setAttribute("scale", String(Math.min(80, 30 + r * 0.04) * o));
  };

  const done = () => {
    target.style.filter = prev;
    svg.remove();
    glow.remove();
  };

  if (at !== undefined) {
    frame(at);
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const t0 = performance.now();
    let last = t0;
    let slow = 0;
    const tick = (now: number) => {
      const p = Math.min(1, (now - t0) / DURATION);
      // Filtro pesado demais para esta tela (quadros lentos): fica só o brilho.
      if (warp && now - last > 40 && ++slow >= 3) {
        warp = false;
        target.style.filter = prev;
      }
      last = now;
      frame(p);
      if (p < 1) requestAnimationFrame(tick);
      else {
        done();
        resolve();
      }
    };
    requestAnimationFrame(tick);
  });
}
