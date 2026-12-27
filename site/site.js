const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const $ = id => document.getElementById(id);

// The notch at the top. Left edge of each icon, in the app's own units (the picture is 700 wide, the panel starts at 30).
const pages = {
  home: ['Home', 14, 'The song that is playing, volume, brightness, calendar, weather.', 644],
  shelf: ['Shelf', 52, 'Drop files in, drag them out, convert them.', 596],
  tools: ['Tools', 90, 'Screenshots, text from the screen, colours, drawing, recording.', 634],
  clip: ['Clipboard', 128, 'What you copied. Click to copy it again, pin what you need.', 865],
  timer: ['Timer', 166, 'Timer, pomodoro and stopwatch.', 620],
  notes: ['Notes', 204, 'A note that saves itself, and tasks to tick off.', 841],
  projects: ['Projects', 242, 'A block for each thing you work on, with a symbol for how it stands.', 663],
  system: ['System', 280, 'What uses your processor, memory, network and disk, and the volume of each app.', 1095],
  agents: ['Agents', 318, 'What your AI agents are doing, and which one is waiting for you.', 701],
  phone: ['Phone', 366, 'Photos, files and text from your phone.', 716],
  voice: ['Speak', 396, 'What you say is written down. It stays on this PC.', 773],
  search: ['Search', 426, 'Apps, files, sums, units and the web.', 740],
  settings: ['Settings', 456, 'How long to rest the mouse, colours, shortcuts, updates.', 1155],
};
const notch = $('notch'), names = document.createElement('div'), all = [];
names.className = 'names';
let now = 'home';
async function show(k) {
  now = k;
  const [name, , text, h] = pages[k], next = new Image();
  next.src = `shots/${k}.webp`;
  try { await next.decode(); } catch { return; }
  if (now !== k) return;
  const im = $('shot');
  im.src = next.src; im.height = h; im.alt = `Notch open on its ${name} page`;
  notch.style.aspectRatio = `1681 / ${h}`;
  const b = document.createElement('b'); b.textContent = name + '.';
  $('page').replaceChildren(b, ' ' + text);
  mark();
}
const mark = () => all.forEach(b => b.setAttribute('aria-pressed', b.dataset.k === now));
for (const [k, [name, x]] of Object.entries(pages)) {
  const b = document.createElement('button'), c = document.createElement('button');
  b.ariaLabel = b.title = c.textContent = name;
  b.style.cssText = `left:${(x + 30.2) / 7.004}%;width:${(x < 350 ? 36 : 30) / 7.004}%;aspect-ratio:${x < 350 ? 36 : 30}/38`;
  for (const e of [b, c]) { e.dataset.k = k; e.type = 'button'; e.onclick = () => show(k); all.push(e); }
  $('tabs').append(b); names.append(c);
}
$('page').after(names);
mark();
if (!calm) {
  notch.classList.add('shut');
  const open = () => notch.classList.remove('shut');
  setTimeout(open, 1100);
  notch.addEventListener('pointerenter', open);
  notch.addEventListener('focusin', open);
}
addEventListener('load', () => Object.keys(pages).forEach(k => { new Image().src = `shots/${k}.webp`; }));

// The film and its parts.
const film = $('film'), parts = [...$('jump').children];
for (const b of parts) b.onclick = () => {
  const go = () => { film.currentTime = +b.dataset.t; };
  film.readyState ? go() : film.addEventListener('loadedmetadata', go, { once: true });
  film.play();
};
film.addEventListener('timeupdate', () => {
  const on = parts.findLast(b => +b.dataset.t <= film.currentTime + .05);
  parts.forEach(b => b === on ? b.setAttribute('aria-current', 'true') : b.removeAttribute('aria-current'));
});

// Each clip plays once when it comes into view.
const seen = new IntersectionObserver(es => es.forEach(e => {
  if (e.isIntersecting) { seen.unobserve(e.target); e.target.play().catch(() => {}); }
}), { threshold: .6 });
document.querySelectorAll('.clip video').forEach(v => {
  const b = document.createElement('button');
  b.className = 'btn again'; b.type = 'button'; b.textContent = calm ? 'Play' : 'Play again'; b.classList.toggle('off', !calm);
  b.onclick = () => { v.currentTime = 0; v.play(); };
  v.onplay = () => { b.classList.add('off'); };
  v.onended = () => { b.textContent = 'Play again'; b.classList.remove('off'); };
  v.after(b);
  if (!calm) seen.observe(v);
});
