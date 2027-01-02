// The front page's interactions. The page reads fine without them.
const $ = (s, root = document) => root.querySelector(s), $$ = (s, root = document) => [...root.querySelectorAll(s)]
const still = matchMedia('(prefers-reduced-motion: reduce)')
const clamp = (x, a, b) => Math.min(b, Math.max(a, x))
const ink = '#10291f', yellow = '#ffc02e'

// --- The rattle: a chain of scales on springs. `alarm` (0 to 1) is how agitated it is.
const rattle = $('#rattle'), mood = $('#mood'), N = 8
const widths = [188, 184, 174, 160, 142, 120, 94, 64], step = 54
// Two rounded lobes with a groove between them, like a real rattle's.
const scale = w => {
  const h = 64, x = w / 2, lobe = k => `C${k * x * .2} ${-h - 7} ${k * x * .5} ${-h - 9} ${k * x * .68} ${-h + 1} C${k * (x + 9)} ${-h * .86} ${k * (x + 11)} ${-h * .3} ${k * x * .84} ${-h * .1} C${k * x * .6} 9 ${k * x * .2} 9 0 -5`
  return `<path d="M0 ${-h + 7} ${lobe(1)}M0 ${-h + 7} ${lobe(-1)}" fill="${ink}" stroke="${yellow}" stroke-width="7" stroke-linejoin="round"/><path d="M0 ${-h + 9}V-7" stroke="${ink}" stroke-width="12"/><path d="M0 ${-h * .62}V${-h * .2}M${-x * .74} ${-h * .52}Q${-x * .46} ${-h * .3} ${-x * .2} ${-h * .42}M${x * .74} ${-h * .52}Q${x * .46} ${-h * .3} ${x * .2} ${-h * .42}" stroke="${yellow}" stroke-width="4.5" fill="none" stroke-linecap="round"/>`
}
const diamond = (x, y, k) => `<path d="M${x} ${y - k}l${k * .72} ${k}l${-k * .72} ${k}l${-k * .72} ${-k}z" fill="${yellow}"/>`
rattle.innerHTML = `<path d="M-82 -6 C-92 40 -104 70 -122 420 L122 420 C104 70 92 40 82 -6 Q0 16 -82 -6Z" fill="${ink}"/>${diamond(0, 64, 38)}${diamond(-58, 64, 17)}${diamond(58, 64, 17)}<g></g>`
const links = widths.map(w => { const g = document.createElementNS('http://www.w3.org/2000/svg', 'g'); g.innerHTML = scale(w); return g })
links.forEach(g => $('g', rattle).append(g))
const angle = Array(N).fill(0), speed = Array(N).fill(0)
let alarm = 0, near = 0, held = false, lean = 0, clock = 0, running = false, shown = ''

function drawRattle() {
  let x = 0, y = 0, a = 0
  links.forEach((g, i) => {
    a += angle[i]
    const buzz = still.matches ? 0 : alarm * (.5 + i * .5) * Math.sin(clock * .17 + i * .5)
    g.setAttribute('transform', `translate(${x.toFixed(1)} ${y.toFixed(1)}) rotate(${(a * 57.3 + buzz).toFixed(2)})`)
    x += Math.sin(a) * step; y -= Math.cos(a) * step
  })
  const words = held ? 'Hey. Hands off.' : alarm > .62 ? 'That’s close enough.' : alarm > .2 ? 'It knows you’re here.' : ''
  if (words !== shown) mood.textContent = shown = words
}
let last = 0
function frame(now) {
  const dt = Math.min(now - last, 40); last = now; clock += dt
  for (let n = 0; n < 2; n++) for (let i = 0; i < N; i++) {
    const want = held ? lean : Math.sin(clock / 1100 + i * .35) * .012
    const pull = (want - angle[i]) * .075 + ((i ? angle[i - 1] : 0) - angle[i]) * .05
    speed[i] = (speed[i] + pull) * .93; angle[i] += speed[i]
  }
  const energy = clamp(speed.reduce((s, v) => s + Math.abs(v), 0) * 4, 0, 1)
  alarm += (Math.max(near, energy, held ? .75 : 0) - alarm) * (near > alarm ? .12 : .035)
  drawRattle(); hiss(alarm)
  if (running) requestAnimationFrame(frame)
}
const wake = on => { if (still.matches) on = false; if (on && !running) { running = true; last = performance.now(); requestAnimationFrame(frame) } else if (!on) { running = false; hiss(0) } }
new IntersectionObserver(e => wake(e[0].isIntersecting)).observe(rattle)
still.addEventListener('change', () => { wake(!still.matches); drawRattle() })
drawRattle()
const middle = () => { const r = rattle.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height * .45, r.top + r.height * .9] }
addEventListener('pointermove', e => {
  const [x, y, base] = middle()
  if (held) lean = clamp(Math.atan2(e.clientX - x, Math.max(60, base - e.clientY)) / 4.2, -.24, .24)
  else if (e.pointerType === 'mouse') near = clamp(1.15 - Math.hypot(e.clientX - x, (e.clientY - y) * .7) / 430, 0, 1)
}, { passive: true })
document.documentElement.addEventListener('pointerleave', () => near = 0)
rattle.addEventListener('pointerdown', e => { held = true; rattle.classList.add('held'); rattle.setPointerCapture(e.pointerId); lean = e.clientX < middle()[0] ? -.16 : .16; drawRattle() })
for (const end of ['pointerup', 'pointercancel']) rattle.addEventListener(end, () => { held = false; near = 0; rattle.classList.remove('held'); drawRattle() })
const startle = (force = .05) => speed.forEach((_, i) => speed[i] += (i % 2 ? -1 : 1) * force)

// --- Sound: filtered noise chopped into clicks. Off until asked for.
const sound = $('#sound'); let audio, volume, filter, chop, loud = false
sound.hidden = !window.AudioContext
sound.addEventListener('click', () => {
  loud = !loud; sound.setAttribute('aria-pressed', loud); $('span', sound).textContent = loud ? 'on' : 'off'
  if (!audio) {
    audio = new AudioContext()
    const noise = audio.createBufferSource(), buffer = audio.createBuffer(1, audio.sampleRate, audio.sampleRate), data = buffer.getChannelData(0)
    for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1
    noise.buffer = buffer; noise.loop = true
    filter = audio.createBiquadFilter(); filter.type = 'bandpass'; filter.frequency.value = 5200; filter.Q.value = .7
    const gate = audio.createGain(); gate.gain.value = .5
    chop = audio.createOscillator(); chop.type = 'sawtooth'; chop.frequency.value = 24
    const depth = audio.createGain(); depth.gain.value = .5; chop.connect(depth).connect(gate.gain)
    volume = audio.createGain(); volume.gain.value = 0
    noise.connect(filter).connect(gate).connect(volume).connect(audio.destination); noise.start(); chop.start()
  }
  loud ? (audio.resume(), burst()) : (volume.gain.cancelScheduledValues(0), volume.gain.value = 0, audio.suspend())
})
let quiet = 0
function hiss(level) {
  if (!loud || audio.currentTime < quiet) return
  volume.gain.setTargetAtTime(level < .08 ? 0 : level * level * .22, audio.currentTime, .04); chop.frequency.setTargetAtTime(16 + level * 22, audio.currentTime, .05)
}
function burst() {
  startle()
  if (!loud) return
  const t = audio.currentTime; quiet = t + .6; chop.frequency.setValueAtTime(34, t)
  volume.gain.cancelScheduledValues(t); volume.gain.setValueAtTime(.24, t); volume.gain.setTargetAtTime(0, t + .3, .09)
}
document.addEventListener('visibilitychange', () => { if (audio && loud) document.hidden ? audio.suspend() : audio.resume() })

// --- Break it. Each message is what Rattle 0.1.0-preview.4 printed for that mistake in examples/hello.
const errors = {
  write: ['A page can read the notes, not clear them.', `error[immutable-place]: this place can't be borrowed as mutable
   --> examples/hello/src/main.rs:126:5
126 |     notes.items.clear();
    |     ^^^^^^^^^^^`],
  cell: ['That cell has no row.', `error: expected \`Vec<Node<InRowGroup>, Global>\`, found \`Vec<Node<InRow>, Global>\`
   --> examples/hello/src/main.rs:107:15
107 |         tbody(rows),
    |               ^^^^`],
  link: ['This link needs a note’s ID, not its title.', `error: expected \`&u64\`, found \`&String\`
   --> examples/hello/src/main.rs:105:56`],
  raw: ['Plain text isn’t HTML.', `error: expected \`Html\`, found \`String\`
   --> examples/hello/src/main.rs:143:35`],
  get: ['A GET can’t run code that changes the notes.', `error: expected \`fn(&Cx, &Notes) -> Result<Response, Error>\`, found \`fn(&Cx, &mut Notes) -> Result<Response, Error>\`
   --> examples/hello/src/main.rs:194:43`],
}
const verdict = $('#verdict'), spots = $$('#code button'), bench = $('.bench')
bench.addEventListener('animationend', () => bench.classList.remove('jolt'))
for (const spot of spots) {
  const good = spot.textContent, label = spot.getAttribute('aria-label')
  spot.setAttribute('aria-pressed', false)
  spot.addEventListener('click', () => {
    const broke = spot.getAttribute('aria-pressed') !== 'true'
    spot.setAttribute('aria-pressed', broke); spot.textContent = broke ? spot.dataset.bad : good
    if (label) broke ? spot.removeAttribute('aria-label') : spot.setAttribute('aria-label', label)
    const wrong = spots.filter(s => s.getAttribute('aria-pressed') === 'true')
    verdict.classList.toggle('bad', wrong.length > 0); verdict.replaceChildren()
    const title = document.createElement('strong'), line = document.createElement('p')
    title.textContent = !wrong.length ? 'It builds.' : wrong.length === spots.length ? 'You broke all of it.' : 'It won’t build.'
    line.textContent = wrong.length ? 'Press the red code to fix it.' : 'Good as new.'
    verdict.append(title, line)
    // Newest mistake first.
    for (const s of wrong.sort((a, b) => (b === spot) - (a === spot))) {
      const item = document.createElement('article'), b = document.createElement('b'); b.textContent = errors[s.dataset.k][0]; item.append(b)
      if (s === spot || wrong.length < 3) { const pre = document.createElement('pre'); pre.textContent = errors[s.dataset.k][1]; item.append(pre) }
      verdict.append(item)
    }
    if (broke) { bench.classList.remove('jolt'); void bench.offsetWidth; bench.classList.add('jolt'); burst() }
  })
}

// --- Bite it: the same three replacements as core/src/lib.rt's push_text_escaped.
const venom = $('#venom'), seen = $('#seen'), sent = $('#sent code'), swaps = { '&': '&amp;', '<': '&lt;', '>': '&gt;' }
function bite() {
  seen.textContent = venom.value; sent.replaceChildren('<h1>')
  for (const part of venom.value.split(/([&<>])/)) {
    if (!swaps[part]) { sent.append(part); continue }
    const m = document.createElement('mark'); m.textContent = swaps[part]; sent.append(m)
  }
  sent.append('</h1>')
}
venom.addEventListener('input', bite); bite()
$$('.chips button').forEach(b => b.addEventListener('click', () => { venom.value = b.textContent; bite(); venom.focus() }))

// --- Say it once. Lengths are UTF-8 bytes, as in the schema.
const limit = $('#limit'), title = $('#title'), three = $('.three')
function once() {
  const max = +limit.value, size = new TextEncoder().encode(title.value).length, fits = size >= 1 && size <= max
  $('#n').textContent = max; $('#f3').textContent = `CHECK (length(CAST("title" AS BLOB)) BETWEEN 1 AND ${max})`
  $('#f1').textContent = fits ? `Fits. ${size} of ${max} bytes.` : size ? `Too long by ${size - max}. You can’t send it.` : 'Needs a title.'
  $('#f2').textContent = fits ? 'Accepts it.' : 'Turns it away, even if the form is skipped.'
  if (!fits && !three.classList.contains('no')) burst()
  three.classList.toggle('no', !fits)
}
let ready = false
for (const el of [limit, title]) el.addEventListener('input', once)
new IntersectionObserver((e, o) => { if (e[0].isIntersecting && !ready) { ready = true; once(); o.disconnect() } }).observe(three)

// --- The snake: 121 scales along a winding line, hollow ones at the tail.
const snake = $('#snake'), groups = [5, 3, 4], total = 121, solid = 109
const why = ['Five had a contract, theorem or final check that failed: the JavaScript compiler, Fernet encryption, the schema check, and two test fixtures for our own contract tools.',
  'Three can’t be checked until the JavaScript compiler is: its trace generator, the client runtime and the stopwatch example.',
  'Four are built with proofs turned off: the notes, board and todo examples, and the test kit’s shell.']
let scales = [], chosen = -1, pointer = null, slither = 0, moving = false
const groupOf = i => i < solid ? -1 : i < solid + groups[0] ? 0 : i < solid + groups[0] + groups[1] ? 1 : 2
function layout() {
  const width = snake.clientWidth, rows = width < 600 ? 6 : width < 1000 ? 4 : 3, size = width < 600 ? 19 : 27, gap = size * 3.3, r = gap / 2
  const run = width - gap - size * 1.4, length = rows * run + (rows - 1) * Math.PI * r, left = gap / 2 + size * .7
  const at = d => { // distance along the line to a point and direction
    for (let k = 0; k < rows; k++) {
      const right = k % 2 === 0, y = size + k * gap
      if (d <= run || k === rows - 1) return [right ? left + d : left + run - d, y, right ? 0 : Math.PI]
      d -= run
      if (d <= Math.PI * r) { const t = d / r; return right ? [left + run + Math.sin(t) * r, y + r - Math.cos(t) * r, t] : [left - Math.sin(t) * r, y + r - Math.cos(t) * r, Math.PI - t] }
      d -= Math.PI * r
    }
  }
  const pitch = (length - size * 2.6) / (total - 1), head = size * 1.15
  snake.setAttribute('viewBox', `0 0 ${width} ${size * 2 + (rows - 1) * gap}`); snake.replaceChildren()
  const make = (tag, set, parent = snake) => { const el = document.createElementNS('http://www.w3.org/2000/svg', tag); for (const k in set) el.setAttribute(k, set[k]); parent.append(el); return el }
  scales = Array.from({ length: total }, (_, i) => {
    const [x, y, a] = at(size * 2.6 + i * pitch), taper = i > total - 14 ? 1 - (i - total + 14) * .035 : 1, g = make('g', {}), bend = Math.abs(Math.sin(a)), h = size * 1.45 * taper * (1 - bend * .22), w = Math.max(6, pitch * .8) * (1 - bend * .16)
    const body = make('rect', { class: 'scale', x: -w / 2, y: -h / 2, width: w, height: h, rx: Math.min(w / 2, 8), fill: i < solid ? ink : 'transparent', stroke: ink, 'stroke-width': 2.5 }, g)
    if (i < solid && i % 6 === 3) make('path', { d: `M0 ${-h * .26}L${w * .38} 0L0 ${h * .26}L${-w * .38} 0Z`, fill: yellow }, g)
    if (groupOf(i) >= 0) { g.style.cursor = 'pointer'; g.addEventListener('click', () => choose(groupOf(i))) }
    return { g, body, x, y, a, lift: 0 }
  })
  const [hx, hy] = at(size * 1.1), face = make('g', { transform: `translate(${hx} ${hy})` })
  make('path', { class: 'tongue', d: `M${-head} 0h${-head * .7}m0 0l-8 -6m8 6l-8 6`, stroke: '#d23a15', 'stroke-width': 3.5, fill: 'none', 'stroke-linecap': 'round' }, face)
  make('path', { d: `M${head} ${-size * .72}C${head * .2} ${-size * 1.05} ${-head * 1.15} ${-size * .6} ${-head * 1.15} 0C${-head * 1.15} ${size * .6} ${head * .2} ${size * 1.05} ${head} ${size * .72}Z`, fill: ink }, face)
  make('circle', { cx: -head * .15, cy: -size * .3, r: size * .17, fill: yellow }, face); make('circle', { cx: -head * .2, cy: -size * .3, r: size * .07, fill: ink }, face)
  paint()
}
function paint() {
  scales.forEach((s, i) => {
    let want = 0
    if (pointer && !still.matches) { const d = Math.hypot(s.x - pointer[0], s.y - pointer[1]); want = d < 90 ? Math.cos(d / 90 * Math.PI / 2) * 13 : 0 }
    if (chosen >= 0 && groupOf(i) === chosen && !still.matches) want = 5 * Math.sin(slither * .03 + i)
    s.lift += (want - s.lift) * .2
    const wave = still.matches ? 0 : Math.sin(slither / 420 - i * .32) * 1.6, off = wave - s.lift
    s.g.setAttribute('transform', `translate(${(s.x - Math.sin(s.a) * off).toFixed(1)} ${(s.y + Math.cos(s.a) * off).toFixed(1)}) rotate(${(s.a * 57.3).toFixed(1)})`)
  })
}
function choose(g) {
  chosen = chosen === g ? -1 : g; $('#why').textContent = chosen < 0 ? 'Pick a group to find it on the snake.' : why[chosen]
  $$('#reasons button').forEach((b, i) => b.setAttribute('aria-pressed', i === chosen))
  scales.forEach((s, i) => { if (i >= solid) s.body.setAttribute('fill', groupOf(i) === chosen ? '#d23a15' : 'transparent') })
  if (chosen >= 0) burst()
}
$$('#reasons button').forEach((b, i) => { b.setAttribute('aria-pressed', false); b.addEventListener('click', () => choose(i)) })
snake.addEventListener('pointermove', e => { const r = snake.getBoundingClientRect(); pointer = [e.clientX - r.left, e.clientY - r.top] })
snake.addEventListener('pointerleave', () => pointer = null)
function crawl(now) { slither = now; paint(); if (moving) requestAnimationFrame(crawl) }
new IntersectionObserver(e => { const on = e[0].isIntersecting && !still.matches; if (on && !moving) requestAnimationFrame(crawl); moving = on }).observe(snake)
let snakeWidth = 0
new ResizeObserver(() => requestAnimationFrame(() => {
  if (snake.clientWidth === snakeWidth) return
  snakeWidth = snake.clientWidth; layout()
  scales.forEach((s, i) => { if (chosen >= 0 && groupOf(i) === chosen) s.body.setAttribute('fill', '#d23a15') })
})).observe(snake)

// --- Copy the prompt.
$('#copy').addEventListener('click', async () => {
  const text = $('#prompt'); let said = 'Copied. Good luck.'
  try { await navigator.clipboard.writeText(text.textContent) } catch { getSelection().selectAllChildren(text); said = 'Selected. Press Ctrl+C or ⌘C.' }
  $('#copied').textContent = said
})
