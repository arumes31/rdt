import { writeFileSync } from 'node:fs';
import { optimize } from 'svgo';
import { chromium } from 'playwright';

const browser = await chromium.launch();
try {
const page = await browser.newPage({ viewport: { width: 1280, height: 640 }, reducedMotion: 'reduce' });
const motion = `
@keyframes drift{50%{transform:translate(76px,-16px)}}
@keyframes rise{from{opacity:0;transform:translateY(12px)}}
@keyframes ink{from{stroke-dashoffset:480}to{stroke-dashoffset:0}}
@keyframes fade{from{opacity:0}}
@keyframes type{from{transform:scaleX(0)}}
@keyframes cursor{from{transform:translateX(0)}to{transform:translateX(610px)}}
@keyframes blink{50%{opacity:0}}
@keyframes breathe{50%{transform:translateY(-4px)}}
@keyframes pass{to{stroke-dashoffset:-144}}
@keyframes pulse{0%,30%,100%{opacity:1}15%{opacity:.42;transform:translateY(-3px)}}
.wash{animation:drift 8s ease-in-out infinite}
.slow{animation:drift 11s -4s ease-in-out infinite}
.float{animation:breathe 6s ease-in-out infinite}
.trace{stroke-dasharray:480;animation:ink 1.5s ease-out both}
.solid{animation:fade .45s 1.35s both}
.title{animation:rise .6s .8s both}
.type{animation:type 2.5s 1.45s steps(46) both}
.cursor{transform:translateX(610px);animation:cursor 2.5s 1.45s steps(46) both,blink 1.4s 4s 2}
.route{stroke-dasharray:8 10;animation:pass 8s linear infinite}
@media (prefers-reduced-motion: reduce){*{animation:none!important}}
`;
for (const theme of ['light','dark']) {
  const dark = theme === 'dark';
  const fg = dark ? '#ecfff8' : '#0a2931';
  const accent = dark ? '#59efb9' : '#00674f';
  const panel = dark ? '#142937' : '#f1f8f6';
  const line = dark ? '#2b4856' : '#d1e5df';
  const sub = dark ? '#b5cfd7' : '#43606a';
  const mark = 'M0 0H63L95 32V66L72 89L98 124H65L36 82V66H59L69 56V43L55 29H28V124H0Z';
  const text = (x,y,size,value,color=fg,weight=650) =>
    `<text x="${x}" y="${y}" font-size="${size}" font-weight="${weight}" fill="${color}">${value}</text>`;
  function save(name,h,content) {
    const raw = `<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="${h}" viewBox="0 0 1280 ${h}">
      <style>text{font-family:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}${motion}</style>${content}</svg>`;
    // Keep references and classes inside animated groups intact.
    const svg = optimize(raw,{plugins:['removeComments','removeMetadata','removeEditorsNSData','cleanupAttrs','removeEmptyAttrs','sortAttrs']}).data;
    writeFileSync(`.github/assets/${name}-${theme}.svg`,svg+'\n');
    return svg;
  }
  const screen = (y,label,percent) => `<g transform="translate(914 ${y})">
    <rect width="286" height="60" rx="14" fill="${dark?'#122c36':'#ffffff'}" stroke="${line}" />
    <g fill="none" stroke="${accent}" stroke-width="2.4" stroke-linecap="round">
      <rect x="19" y="17" width="30" height="21" rx="3"/><path d="M34 38v5m-8 0h16"/>
      <path d="M29 27l4 4 7-8"/>
    </g>
    ${text(68,28,16,label)}
    <rect x="69" y="39" width="189" height="4" rx="2" fill="${line}"/>
    <rect x="69" y="39" width="${percent}" height="4" rx="2" fill="${accent}"/>
  </g>`;
  const hero = save('banner',320,`<defs>
    <linearGradient id="g" x2="1" y2=".45"><stop stop-color="${dark?'#0c182b':'#eaf6ff'}"/><stop offset="1" stop-color="${dark?'#094337':'#bdf8dd'}"/></linearGradient>
    <filter id="blur" x="-80%" y="-80%" width="260%" height="260%"><feGaussianBlur stdDeviation="49"/></filter>
    <pattern id="dots" width="21" height="21" patternUnits="userSpaceOnUse"><circle cx="4" cy="4" r="1.6" fill="${fg}"/></pattern>
    <clipPath id="frame"><rect width="1280" height="320" rx="26"/></clipPath>
    <clipPath id="typing"><rect class="type" width="610" height="45"/></clipPath>
    <path id="mark" d="${mark}"/>
    </defs><g clip-path="url(#frame)">
    <rect class="wash" x="-180" y="-80" width="1600" height="500" fill="url(#g)"/>
    <g filter="url(#blur)" opacity=".26"><ellipse class="slow" cx="802" cy="275" rx="226" ry="101" fill="#33e9b1"/>
    <ellipse class="wash" cx="408" cy="-50" rx="282" ry="113" fill="#71adff"/></g>
    <rect width="1280" height="320" fill="url(#dots)" opacity=".055"/>
    <g transform="translate(75 75) scale(.79)"><use href="#mark" class="trace" fill="none" stroke="${accent}" stroke-width="3"/><use href="#mark" class="solid" fill="${accent}"/></g>
    <g class="title">${text(193,172,129,'RDT',fg,850)}${text(480,122,24,'Rust Deployment',fg,600)}${text(480,154,24,'Toolkit',fg,600)}</g>
    <g transform="translate(81 209)">
    <g clip-path="url(#typing)"><text y="31" font-size="26" textLength="605" lengthAdjust="spacingAndGlyphs" fill="${fg}">Build, simulate and monitor Windows deployments.</text></g>
    <path class="cursor" d="M0 9v26" stroke-width="2" stroke="${accent}"/></g>
    <g class="float">
    <path class="route" d="M910 80H860V240H910M803 160H914" stroke="${accent}" stroke-width="2.5" fill="none"/>
    <g transform="translate(790 160)" stroke="${accent}" stroke-width="3" stroke-linejoin="round" fill="${panel}">
    <path d="M-46 14L0 39 46 14 0-10Z"/><path d="M-46 0L0 25 46 0 0-24Z"/><path d="M-46-14L0 11 46-14 0-38Z" fill="${accent}"/></g>
    ${screen(50,'Studio  /  01',189)}${screen(130,'Field  /  02',142)}${screen(210,'Lab  /  03',88)}</g></g>`);
  if(dark) {
    await page.setContent(`<body style="margin:0;background:#0c182b">${hero}<div style="font:600 36px system-ui;color:#dcfff0;margin:80px;text-align:center">Task sequences &nbsp; / &nbsp; Boot media &nbsp; / &nbsp; Live progress</div><div style="font:28px system-ui;color:#59efb9;text-align:center">github.com/arumes31/rdt</div></body>`);
    await page.screenshot({path:'.github/social-preview.png'});
  }
  const cards = [
    ['Task sequences','Build steps or edit XML','M4 5h5v5H4zM15 7h20M4 18h5v5H4zM15 20h20M4 31h5v5H4zM15 33h20'],
    ['Software','Bundle apps and updates','M3 11l17-9 17 9v18l-17 9-17-9zM3 11l17 9 17-9M20 20v18M12 6l17 9'],
    ['Machine records','Match hardware to rules','M3 5h34v24H3zM20 29v7M11 36h18M10 17h20M15 12v10'],
    ['Boot media','Stage WIM and ISO files','M20 2a18 18 0 1 1 0 36 18 18 0 1 1 0-36M20 14a6 6 0 1 1 0 12 6 6 0 1 1 0-12M28 12l4-4M8 32l4-4'],
    ['Simulation','Rehearse a deployment','M4 5h32v30H4zM12 14l6 6-6 6M22 26h7'],
    ['Live progress','Track each target PC','M2 21h8l6-15 8 28 6-13h8']
  ];
  save('features',286,cards.map(([title,desc,d],i)=>`<g transform="translate(${(i%3)*430+2} ${Math.floor(i/3)*148+2})"><rect width="415" height="132" rx="18" fill="${panel}" stroke="${line}"/><g transform="translate(29 44)"><path style="animation:pulse 6s ${-i}s infinite" d="${d}" stroke="${accent}" fill="none" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/></g>${text(94,59,25,title)}${text(94,91,20,desc,sub,450)}</g>`).join(''));
  save('how-it-works',126,['Prepare share','Build sequence','Simulate','Deploy'].map((t,i)=>`<g transform="translate(${i*334+2} 8)">${i<3?`<path d="M274 55h60" class="route" stroke="${accent}" stroke-width="3"/>`:''}<rect width="274" height="108" rx="18" fill="${panel}" stroke="${line}"/>${text(23,39,19,'0'+(i+1),accent)}${text(23,79,27,t)}</g>`).join(''));
}
} finally {
  await browser.close();
}
