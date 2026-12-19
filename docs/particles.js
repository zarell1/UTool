// Position and velocity are relative to each glyph's moving home on the surface.
function createGlyphMotion(count, radius) {
  const state = new Float32Array(count*4);
  const directions = new Float32Array(count*2);
  for (let i=0; i<count; i++) {
    const angle = i*2.39996323;
    directions[2*i] = Math.cos(angle);
    directions[2*i+1] = Math.sin(angle);
  }
  let stroke, previous, pending;
  let a, b, c, d;

  function scatter(x,y,time,press) {
    const first = press || !previous || time-previous.time > 100;
    const start = first ? {x,y} : pending || previous;
    const dx = x-start.x, dy = y-start.y;
    const length = Math.hypot(dx,dy);
    if (!first && length < .8) return;
    pending = {
      x:start.x, y:start.y, dx, dy, inv:1/Math.max(1,length*length),
      impulse:radius*(first ? 11 : Math.min(9,length*30/radius)),
      dragX:dx/Math.max(1,length)*.28, dragY:dy/Math.max(1,length)*.28
    };
    previous = {x,y,time};
  }

  function leave() { previous = pending = null; }

  // Exact damped spring step. The same coefficients serve all particles in a frame.
  function begin(dt) {
    stroke = pending;
    pending = null;
    const decay = Math.exp(-7*dt);
    const wave = decay*Math.sin(6*dt)/6;
    const base = decay*Math.cos(6*dt);
    a = base + 7*wave;
    b = wave;
    c = -85*wave;
    d = base - 7*wave;
  }

  function advance(id,x,y,seed) {
    const k = id*4;
    const ox = state[k], oy = state[k+1];
    let vx = state[k+2], vy = state[k+3];
    if (stroke) {
      // Distance to the whole swept segment catches fast passes between frames.
      const px = x+ox-stroke.x, py = y+oy-stroke.y;
      const t = Math.max(0,Math.min(1,(px*stroke.dx+py*stroke.dy)*stroke.inv));
      const rx = px-t*stroke.dx, ry = py-t*stroke.dy;
      const distance2 = rx*rx+ry*ry;
      if (distance2 < radius*radius) {
        const length = Math.sqrt(distance2) || 1;
        // Vary the launch direction and ease off once a glyph is in flight.
        const impulse = stroke.impulse*(1-distance2/(radius*radius))*(.26+seed*1.05);
        const kick = impulse/(1+(vx*vx+vy*vy)/(radius*radius*18));
        vx += kick*(.76*rx/length + .83*directions[2*id] + stroke.dragX);
        vy += kick*(.76*ry/length + .83*directions[2*id+1] + stroke.dragY);
      }
    }
    if (!ox && !oy && !vx && !vy) return k;
    state[k+2] = c*ox + d*vx;
    state[k+3] = c*oy + d*vy;
    state[k] = a*ox + b*vx;
    state[k+1] = a*oy + b*vy;
    if (ox*ox+oy*oy+vx*vx+vy*vy<.01) state.fill(0,k,k+4);
    return k;
  }
  return {state, scatter, leave, begin, advance};
}
