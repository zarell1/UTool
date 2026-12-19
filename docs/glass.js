(() => {
  // Spring positions are independent of the hit areas. Only moving surfaces repaint.
  function spring(initial, render) {
    const position = { ...initial };
    const velocity = {};
    let target = { ...initial }, id = 0, last;
    function tick(now) {
      const dt = Math.min(.032, (now - last) / 1000);
      last = now;
      let moving = false;
      for (const key in position) {
        const rate = key === 'tail' ? 14 : 23;
        const delta = target[key] - position[key];
        const speed = velocity[key] || 0;
        const damping = key === 'stretch' ? .52 : .86;
        const decay = Math.exp(-rate * damping * dt);
        const omega = rate * Math.sqrt(1 - damping ** 2);
        const wave = Math.sin(omega * dt) / omega;
        const c = Math.cos(omega * dt);
        velocity[key] = decay * (speed * c + (rate ** 2 * delta - damping * rate * speed) * wave);
        position[key] = target[key] + decay * (-delta * c + (speed - rate * damping * delta) * wave);
        if (Math.abs(delta) > .015 || Math.abs(velocity[key]) > .12) moving = true;
        else { position[key] = target[key]; velocity[key] = 0; }
      }
      render(position);
      id = moving ? requestAnimationFrame(tick) : 0;
    }
    return (values, snap = false) => {
      Object.assign(target, values);
      if (snap) {
        cancelAnimationFrame(id);
        id = 0;
        for (const key in target) velocity[key] = 0;
        render(Object.assign(position, target));
      } else if (!id) {
        last = performance.now();
        id = requestAnimationFrame(tick);
      }
    };
  }

  function createLens(parent) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    const path = document.createElementNS(svg.namespaceURI, 'path');
    svg.classList.add('lens');
    svg.setAttribute('aria-hidden', 'true');
    svg.append(path);
    parent.prepend(svg);
    return path;
  }

  // The leading edge reaches the next tab first. Both long sides stay parallel.
  function navigationLens(nav) {
    const path = createLens(nav);
    const move = spring({ center: 0, tail: 0, width: 0, height: 0 }, ({center, tail, width, height}) => {
      const r = height / 2;
      const lead = Math.min(20, Math.abs(center - tail) * .5);
      const left = Math.min(center, tail) - width / 2 - lead;
      const right = Math.max(center, tail) + width / 2 + lead;
      const a = Math.max(2, left) + r;
      const b = Math.min(nav.clientWidth - 2, right) - r;
      path.setAttribute('d', `M${a} 0 H${b} A${r} ${r} 0 0 1 ${b} ${height} H${a} A${r} ${r} 0 0 1 ${a} 0Z`);
    });
    return (center, width, height, snap) => move({center, tail:center, width, height},snap);
  }

  // Keep the front round and draw the trailing liquid back into a single drop.
  function stepDrop(steps) {
    const path = createLens(steps);
    const move = spring({ y:0, tail:0, radius:0 }, ({y,tail,radius}) => {
      const lag = tail - y;
      const stretch = Math.tanh(Math.abs(lag) / 35);
      const r = radius * (1 - .34 * stretch);
      const tip = r + radius * 2.15 * stretch;
      const shoulder = r * (.5523 + .28 * stretch);
      const end = r * .5523 * (1 - .95 * stretch);
      path.setAttribute('transform', `translate(${radius} ${y}) scale(1 ${lag < 0 ? -1 : 1})`);
      path.setAttribute('d', `M${-r} 0 A${r} ${r} 0 0 1 ${r} 0
        C${r} ${shoulder} ${end} ${tip} 0 ${tip}
        C${-end} ${tip} ${-r} ${shoulder} ${-r} 0Z`);
    });
    return (y, size, snap) => move({y,tail:y,radius:size/2},snap);
  }

  function fluidButton(button) {
    const github = button.classList.contains('github');
    const primary = button.classList.contains('primary');
    const response = primary ? 1 : github ? .3 : .55;
    const canvas = document.createElement('canvas');
    const pen = canvas.getContext('2d');
    if (!pen) return;
    canvas.setAttribute('aria-hidden','true');
    const label = document.createElement('span');
    label.className = 'button-label';
    label.append(...button.childNodes);
    button.append(canvas, label);
    button.classList.add('fluid');
    let w, h, fill, rim;
    const inset = 32;
    const sideInset = github ? 12 : inset;
    const move = spring({ x: 0, y: 0, power: 0, stretch: 0, tail: 0 }, draw);
    function draw({x, y, power, stretch, tail}) {
      pen.clearRect(-sideInset,-inset,w + sideInset * 2,h + inset * 2);
      const r = h / 2;
      const dx = (x - w/2) / (w/2), dy = (y-r) / r;
      const strength = response * Math.max(0,Math.min(1,power));
      const tx = Math.tanh(dx) * strength * 6;
      const ty = Math.tanh(dy) * strength * 5;
      const ax = Math.max(r, Math.min(w-r,x));
      const contact = Math.min(1,Math.hypot(y-r,x-ax)/r);
      const extension = Math.max(-3, Math.min(21 * response, 6 * strength * contact + 15 * stretch * response));
      const angle = Math.atan2(y-r,x-ax);
      const anchorX = ax + r * Math.cos(angle);
      const anchorY = r + r * Math.sin(angle);
      const lag = Math.max(-12,Math.min(12,tail-x));
      const glass = new Path2D();
      function edge(px, py) {
        const cy = (py-r)/r;
        const cx = (px - Math.max(r, Math.min(w-r,px))) / r;
        // A rounded lobe with two shallow shoulders, displaced along the surface normal.
        const d2 = (px-anchorX)**2 + (py-anchorY)**2;
        const bead = Math.exp(-d2 / 470);
        const shoulder = Math.exp(-d2 / 1700);
        const height = extension * (1.28 * bead - .28 * shoulder);
        glass.lineTo(px + tx + height * cx + lag * strength * bead * .45, py + ty + height * cy);
      }
      for (let side of [1,-1]) {
        for (let i=0;i<72;i++) edge(w/2 + side*(w/2-r)*(i/36-1), r-side*r);
        for (let i=0;i<36;i++) {
          const angle = Math.PI * (i/36 - .5);
          edge(w/2 + side*(w/2-r+r*Math.cos(angle)), r+side*r*Math.sin(angle));
        }
      }
      glass.closePath();
      pen.fillStyle = fill;
      pen.fill(glass);
      pen.strokeStyle = rim;
      pen.stroke(glass);
      button.style.setProperty('--shift',`translate(${tx*.38}px,${ty*.38}px)`);
    }
    new ResizeObserver(() => {
      w = button.offsetWidth;
      h = button.offsetHeight;
      if (!w || !h) return;
      const ratio = Math.min(2,devicePixelRatio);
      canvas.width = (w + 2*sideInset)*ratio;
      canvas.height = (h + 2*inset)*ratio;
      pen.setTransform(ratio,0,0,ratio,sideInset*ratio,inset*ratio);
      if (primary) {
        fill = pen.createLinearGradient(0,-4,0,h+4);
        fill.addColorStop(0,'#fff');
        fill.addColorStop(.24,'#fdfdfd');
        fill.addColorStop(.77,'#dedede');
        fill.addColorStop(1,'#fff');
      } else {
        fill = pen.createLinearGradient(w*.36,-h*.23,w*.64,h*1.23);
        fill.addColorStop(0,'#414141db');
        fill.addColorStop(.58,'#202020dc');
        fill.addColorStop(1,'#171717de');
      }
      rim = pen.createLinearGradient(0,0,primary ? 0 : h*.22,h);
      rim.addColorStop(0,primary ? '#ffffffc0' : '#ffffff78');
      rim.addColorStop(.48,primary ? '#ffffff38' : '#ffffff2b');
      rim.addColorStop(1,primary ? '#ffffff80' : '#ffffff4a');
      move({x:w/2,tail:w/2,y:h/2,power:0,stretch:0},true);
    }).observe(button);
    // Continue tracking just outside the original bounds. Release depends on
    // distance and velocity, so grazing an edge differs from a quick flick.
    let previous = null;
    function track(event) {
      if (!w || !h) return;
      const rect = button.getBoundingClientRect();
      const x = event.clientX - rect.left;
      const y = event.clientY - rect.top;
      const r = h / 2;
      const center = Math.max(r, Math.min(w-r,x));
      const outside = Math.hypot(x-center,y-r) - r;
      const elapsed = previous ? event.timeStamp - previous.time : Infinity;
      const speed = elapsed > 0 && elapsed < 100 ?
        Math.hypot(x-previous.x, y-previous.y) / elapsed : 0;
      const reach = 33 + Math.min(20, speed * 7);
      if (outside > reach) {
        reset();
        return;
      }
      previous = { x, y, time:event.timeStamp };
      const u = Math.max(0, outside / reach);
      const power = 1 - u * u * (3 - 2 * u);
      const stretch = Math.max(0, Math.min(1, (outside + 13) / 30));
      const momentum = Math.min(1.45,.75 + speed*.42);
      move({ x, y, tail:x, power, stretch:power * stretch * momentum });
    }
    function reset() {
      previous = null;
      window.removeEventListener('pointermove', track);
      move({power:0,stretch:0});
    }
    function engage(event) {
      track(event);
      window.addEventListener('pointermove', track, { passive:true });
    }
    button.addEventListener('pointerenter', engage);
    button.addEventListener('pointerdown', engage);
    button.addEventListener('pointerup', e => { if (e.pointerType !== 'mouse') reset(); });
    button.addEventListener('pointercancel', reset);
    document.documentElement.addEventListener('pointerleave', reset);
    window.addEventListener('blur', reset);
    window.addEventListener('scroll', () => { if (previous) reset(); }, {passive:true});
    button.addEventListener('focus', () => {
      if (button.matches(':focus-visible')) move({x:w/2,tail:w/2,y:h/2,power:1});
    });
    button.addEventListener('blur', reset);
  }
  document.querySelectorAll('a.glass').forEach(fluidButton);
  const nav = document.querySelector('nav');
  const links = [...nav.querySelectorAll('a')];
  const lens = navigationLens(nav);
  function select(link, snap = false, offset = 0) {
    lens(link.offsetLeft + link.offsetWidth/2 + offset,link.offsetWidth,link.offsetHeight,snap);
  }
  const sections = links.map(link => link.hash && document.querySelector(link.hash));
  const pageLink = nav.querySelector('[aria-current="page"]');
  let active = pageLink;
  function current(snap = false) {
    if (pageLink) return select(pageLink, snap);
    const line = Math.max(90, Math.min(280, innerHeight / 3));
    const bottom = scrollY + innerHeight >= document.documentElement.scrollHeight - 2;
    let index = 0;
    for (let i = 1; i < sections.length; i++) {
      if (sections[i].getBoundingClientRect().top <= line) index = i;
    }
    if (bottom) {
      // On tall screens several anchors can share the same final scroll position.
      const target = links.findIndex(link => link.hash === location.hash);
      if (target > 0 && sections[target].getBoundingClientRect().top >= nav.getBoundingClientRect().bottom) {
        index = target;
      } else if (scrollY > 0) index = links.length - 1;
    }
    if (active !== links[index]) {
      active?.removeAttribute('aria-current');
      active = links[index];
      active.setAttribute('aria-current', 'location');
      select(active, snap);
    } else if (snap) select(active, true);
  }
  let scrollFrame = 0;
  function cancelScroll() {
    cancelAnimationFrame(scrollFrame);
    scrollFrame = 0;
  }
  for (const type of ['wheel','touchstart','pointerdown','keydown','popstate']) {
    window.addEventListener(type, cancelScroll, {passive:true});
  }
  function navigate(event, target) {
    if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    cancelScroll();
    const hash = event.currentTarget.hash;
    if (location.hash !== hash) history.pushState(null, '', hash);
    const from = scrollY;
    const margin = parseFloat(getComputedStyle(target).scrollMarginTop) || 0;
    const limit = document.documentElement.scrollHeight - innerHeight;
    const to = Math.max(0, Math.min(limit, from + target.getBoundingClientRect().top - margin));
    const start = performance.now();
    const duration = Math.min(300, 180 + Math.abs(to - from) * .18);
    function step(now) {
      const t = Math.max(0, Math.min(1, (now - start) / duration));
      const progress = t * t * (3 - 2 * t);
      window.scrollTo({top: from + (to - from) * progress, behavior: 'instant'});
      if (t < 1) scrollFrame = requestAnimationFrame(step);
      else {
        scrollFrame = 0;
        current();
      }
    }
    scrollFrame = requestAnimationFrame(step);
  }
  for (const [i,link] of links.entries()) {
    if (sections[i]) link.addEventListener('click', event => navigate(event, sections[i]));
    link.addEventListener('pointerenter', () => select(link));
    link.addEventListener('pointermove', e => {
      const box = link.getBoundingClientRect();
      select(link,false,(e.clientX - box.left - box.width/2) * .15);
    });
    link.addEventListener('focus', () => select(link));
  }
  nav.addEventListener('pointerleave', () => select(active));
  nav.addEventListener('focusout', () => select(active));
  if (!pageLink) window.addEventListener('scroll', () => current(), {passive:true});
  window.addEventListener('hashchange', () => current());
  window.addEventListener('resize', () => current());
  current(true);
  new ResizeObserver(() => current(true)).observe(nav);
  document.fonts.ready.then(() => current(true));
  if (pageLink) return;


  const steps = document.querySelector('.install ol');
  const items = [...steps.children];
  const marker = stepDrop(steps);
  const caption = document.querySelector('.install h2');
  const glyph = document.createElement('canvas');
  glyph.setAttribute('aria-hidden','true');
  caption.append(glyph);
  glyph.width = 480;
  glyph.height = 344;
  const ink = glyph.getContext('2d');
  // The download arrow becomes a play symbol and then a sheet, one column at a time.
  const shapes = [
    (x,y) => (Math.abs(x)<2 && y>=-9 && y<2) ||
      (Math.abs(Math.abs(x)+y-4)<1.9 && y>=-2) ||
      (Math.abs(x)<=9 && (y===8 || y===9 || (Math.abs(x)>=8 && y>=5))),
    (x,y) => x>=-6 && Math.abs(y)*1.6 <= 9-x,
    (x,y) => Math.abs(x)<=9 && Math.abs(y)<=8 &&
      (Math.abs(x)===9 || Math.abs(y)===8 || y===-4 || y===0 || y===4 || (x===-3 && y>=-4))
  ];
  const animateGlyph = spring({step:0,tail:0}, ({step,tail}) => {
    if (!ink) return;
    ink.clearRect(0,0,glyph.width,glyph.height);
    ink.font = 'bold 16px Consolas, monospace';
    ink.textAlign = 'center';
    ink.textBaseline = 'middle';
    for (let x=-14;x<=14;x++) {
      const t = Math.max(0,Math.min(2,step+(tail-step)*(x+14)/28));
      const i = Math.floor(t);
      for (let y=-10;y<=10;y++) {
        const a = Number(shapes[i](x,y));
        const b = Number(shapes[Math.min(i+1,2)](x,y));
        const level = a+(b-a)*(t-i);
        const offset = (step-tail)*Math.sin(y*.6+x*.23)*24;
        ink.fillStyle = 'rgba(255,255,255,'+(.18 + level*.82)+')';
        ink.fillText(level>.7 ? '#' : level>.3 ? '+' : '·',240+x*16,172+y*16+offset);
      }
    }
  });
  let activeStep = 0;
  function showStep(index,snap = false) {
    activeStep = index;
    const target = items[index];
    const size = parseFloat(getComputedStyle(steps).getPropertyValue('--size'));
    items.forEach(item=>item.classList.toggle('selected',item===target));
    marker(target.offsetTop+size/2,size,snap);
    animateGlyph({step:index,tail:index},snap);
  }
  items.forEach((item,index)=>{
    for (const event of ['pointerenter','pointerdown','focusin']) {
      item.addEventListener(event,()=>showStep(index));
    }
  });
  new ResizeObserver(()=>showStep(activeStep,true)).observe(steps);
  // Follow the reading position on touch screens until the user chooses a row.
  let tracking = true;
  steps.addEventListener('pointerdown',()=>{tracking=false;});
  steps.addEventListener('pointerleave',()=>{tracking=true;});
  const reading = new IntersectionObserver(entries=>{
    if (!tracking || steps.matches(':hover,:focus-within')) return;
    for (const entry of entries) {
      if (entry.isIntersecting) showStep(items.indexOf(entry.target));
    }
  },{rootMargin:'-40% 0px -45% 0px'});
  items.forEach(item=>reading.observe(item));

  // Three small ASCII diagrams echo the actual functions of the app.
  document.querySelectorAll('.panel article').forEach((article,index) => {
    const canvas = document.createElement('canvas');
    canvas.width = 300;
    canvas.height = 84;
    canvas.setAttribute('aria-hidden','true');
    const ink = canvas.getContext('2d');
    if (!ink) return;
    article.prepend(canvas);
    ink.font = 'bold 16px Consolas, monospace';
    ink.textAlign = 'center';
    ink.textBaseline = 'middle';
    const animate = spring({amount:0,tail:0}, ({amount,tail}) => {
      ink.clearRect(0,0,300,84);
      for (let row=0; row<5; row++) {
        for (let col=0; col<25; col++) {
          const t = amount + (tail - amount) * col/24;
          const seed = (col * 13 + row * 7) % 17;
          let char, on;
          if (index === 0) {
            on = row === 0 || row === 2 || row === 4;
            char = col === 0 ? '>' : col < 6 + row*2 + t*8 ? '=:.-+'[seed%5] : ' ';
          } else if (index === 1) {
            on = row % 2 === 0 || col % 8 === 0 || col < t*25;
            char = col%8 === 0 ? (row%2 === 0 ? '+' : '|') : row%2 === 0 ? '-' : '#';
          } else {
            const offset = (col - 5 + t*4 + 24) % 8;
            on = offset === Math.abs(row-2);
            char = on ? (row === 2 ? '<' : row < 2 ? '/' : '\\') : '·';
          }
          ink.fillStyle = 'rgba(255,255,255,' + (on ? .46 + .48*t : .12) + ')';
          ink.fillText(char, 6+col*12, 10+row*16);
        }
      }
    });
    animate({},true);
    function hover(amount) { animate({amount,tail:amount}); }
    article.addEventListener('pointerenter',()=>hover(1));
    article.addEventListener('pointerleave',()=>hover(0));
  });
})();
