(() => {
  const canvas = document.getElementById('ascii');
  const ctx = canvas?.getContext('2d');
  if (!ctx) return;

  const pointer = { x: 0, y: 0, active: false, amount: 0 };
  const pulse = { x: 0, y: 0, start: -1 };
  const atlas = document.createElement('canvas');
  const ink = atlas.getContext('2d');
  const ramps = ['..:;+xX0#@', '.,:-=oUO#%', '.:~+=u8B@#'];
  const colors = ['#505050', '#787878', '#a2a2a2', '#c4c4c4', '#e1e1e1', '#f4f4f4', '#fff'];
  const { sin, cos, sqrt, min, max, round, exp } = Math;
  const clamp = n => min(1, max(0, n));
  const sq = n => n * n;
  let buffer, raster, tiles, particles;
  let stride, line, size, visible = true, frame, last, time = 0;

  // Rasterize the glyphs once per size, including a few softer shade steps.
  function resize() {
    const ratio = min(2, window.devicePixelRatio || 1);
    canvas.width = round(canvas.clientWidth * ratio);
    canvas.height = round(canvas.clientHeight * ratio);
    size = min(canvas.width, canvas.height);
    stride = max(round(4 * ratio), round(size / 120));
    line = max(round(6 * ratio), round(size / 80));
    atlas.width = stride * 40;
    atlas.height = line * ramps.length;
    ink.textAlign = 'center';
    ink.textBaseline = 'middle';
    ink.font = `bold ${line}px Consolas, monospace`;
    for (let i = 0; i < 40; i++) {
      ink.fillStyle = colors[Math.floor(i * colors.length / 40)];
      ink.globalAlpha = 0.56 + 0.44 * min(1, i / 13);
      ramps.forEach((ramp, row) => {
        ink.fillText(ramp[i >> 2], (i + 0.5) * stride, (row + 0.55) * line, stride);
      });
    }
    if (!size) return;
    const count = Math.floor(canvas.width/stride)*Math.floor(canvas.height/line);
    particles = createGlyphMotion(count,size*.135);
    buffer = ctx.createImageData(canvas.width, canvas.height);
    raster = new Uint32Array(buffer.data.buffer);
    const atlasData = ink.getImageData(0,0,atlas.width,atlas.height);
    const pixels = new Uint32Array(atlasData.data.buffer);
    tiles = Array.from({length:40 * ramps.length},(_,index)=>{
      const start = Math.floor(index/40) * line * atlas.width + (index%40)*stride;
      const inked = [];
      for (let y=0;y<line;y++) {
        for (let x=0;x<stride;x++) {
          const color = pixels[start+y*atlas.width+x];
          if (color) inked.push(y*canvas.width+x,color);
        }
      }
      return new Uint32Array(inked);
    });
    restart();
  }

  // Depth and analytic normal of the U, blended with its three satellites.
  const normal = {x:0,y:0};
  function surface(x,y,drops) {
    let nx = x - (x < 0 ? -.245 : .245);
    let ny = min(0,y+.258);
    if (y>.028) {
      const dy = y-.028;
      const scale = 1-.245/sqrt(x*x+dy*dy);
      nx = x*scale;
      ny = dy*scale;
    }
    let depth = .018-nx*nx-ny*ny;
    for (let i=0;i<drops.length;i++) {
      const drop = drops[i];
      const dx = x-drop.x, dy = y-drop.y;
      const sphere = drop.r2-dx*dx-dy*dy;
      if (sphere <= depth-.006) continue;
      const blend = min(1,.5+(sphere-depth)/.012);
      nx += (dx-nx)*blend;
      ny += (dy-ny)*blend;
      depth += (sphere-depth)*blend+.006*blend*(1-blend);
    }
    normal.x = nx;
    normal.y = ny;
    return depth;
  }

  function stamp(tile,start) {
    for (let k=0;k<tile.length;k+=2) raster[start+tile[k]] = tile[k+1];
  }

  function drawOrbit(width, height) {
    for (let i = 0; i < 114; i++) {
      const phase = i * 2.4 + time * (0.055 + 0.02 * sin(i));
      const radius = 0.457 + 0.079 * sin(i * 5.3);
      const x = width / 2 + size * radius * cos(phase);
      const y = height / 2 + size * radius * sin(phase);
      const edge = min(x, width - x, y, height - y);
      if (edge < line*2) continue;
      const shade = round(8 + 6*cos(phase*3+i));
      const start = round(x)+round(y)*width;
      stamp(tiles[shade+40*(i%3)], start);
      if (i%4 === 0) stamp(tiles[4], start+stride+line*width);
    }
  }

  function draw(dt = 0) {
    particles.begin(dt);
    let id = 0;
    const { width, height } = canvas;
    raster.fill(0);
    drawOrbit(width,height);
    const a = 0.145 + 0.032 * sin(time * 0.63) + pointer.amount * pointer.x * 0.14;
    const c = cos(a), s = sin(a);
    const drops = [
      { x: -0.351, y: 0.249 + 0.089 * sin(time * 1.14), r2: 0.0031 },
      { x: 0.056, y: -0.277 + 0.048 * cos(time), r2: 0.0012 },
      { x: 0.4, y: 0.179 + 0.044 * sin(time * 1.33), r2: 0.00072 }
    ];
    const age = time - pulse.start;
    const sway = sin(time * 0.78);
    for (let j = 0; j + line <= height; j += line) {
      const v = (j + line / 2 - height / 2) / size;
      const bend = .005 * sin(15 * v + time);
      for (let i = 0; i + stride <= width; i += stride) {
        const u = (i + stride / 2 - width / 2) / size;
        const x = u*c + v*s + bend;
        const y = v*c - u*s + .008*sway;
        const seed = ((i / stride * 137 + j / line * 83) ^ (j * i)) >>> 0;
        const k = particles.advance(id++,i+stride/2,j+line/2,(seed%97)/96);
        const depth = surface(x,y,drops);
        if (depth <= 0) continue;
        const left = i + round(particles.state[k]);
        const top = j + round(particles.state[k+1]);
        if (left<0 || top<0 || left+stride>width || top+line>height) continue;

        const nx = normal.x, ny = normal.y;
        const inv = 1 / sqrt(nx * nx + ny * ny + depth);
        const nz = sqrt(depth) * inv;
        const rx = 2 * nx * inv * nz, ry = 2 * ny * inv * nz;
        let wave = 0;
        if (age < 1) {
          const front = sqrt(sq(u - pulse.x) + sq(v - pulse.y)) - age * 0.85;
          wave = sin(52 * front) * exp(-38 * sq(front)) * (1 - age) * 0.34;
        }
        const stripe = rx * 0.82 + ry * 0.58 + 0.17 * sin(9 * y + time) + 0.16 * sway + wave;
        const highlight = exp(-7 * sq(stripe + 0.45)) + 0.72 * exp(-37 * sq(stripe - 0.67));
        const rim = sq(1 - nz);
        const light = 0.22 + 0.69 * highlight + rim * 1.38 - ry * 0.13;
        const shade = round(clamp(light + (seed % 23 - 11) * 0.009) * 39);
        const tile = tiles[shade + (seed % 3)*40];
        stamp(tile,top*width+left);
      }
    }
    ctx.putImageData(buffer,0,0);
  }

  function tick(now) {
    const dt = max(0, min(0.06, (now - last) / 1000));
    time += dt;
    last = now;
    pointer.amount += (Number(pointer.active) - pointer.amount) * (1 - exp(-dt * 13));
    draw(dt);
    frame = requestAnimationFrame(tick);
  }

  function restart() {
    cancelAnimationFrame(frame);
    if (!size || !visible || document.hidden) return;
    last = performance.now();
    frame = requestAnimationFrame(tick);
    draw();
  }

  function track(event) {
    if (!particles) return;
    const box = canvas.getBoundingClientRect();
    const scale = min(box.width, box.height);
    pointer.x = (event.clientX - box.left - box.width / 2) / scale;
    pointer.y = (event.clientY - box.top - box.height / 2) / scale;
    pointer.active = true;
    particles.scatter((pointer.x+.5)*size,(pointer.y+.5)*size,event.timeStamp,event.type==='pointerdown');
  }
  canvas.addEventListener('pointermove', track);
  canvas.addEventListener('pointerdown', event => {
    track(event);
    Object.assign(pulse, { x: pointer.x, y: pointer.y, start: time });
  });
  for (const event of ['pointerleave', 'pointercancel', 'pointerup']) {
    canvas.addEventListener(event, () => { pointer.active = false; particles?.leave(); });
  }
  new ResizeObserver(resize).observe(canvas);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    restart();
  }).observe(canvas);
  document.addEventListener('visibilitychange', restart);
})();
