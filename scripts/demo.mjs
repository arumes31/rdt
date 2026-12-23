import { chromium } from 'playwright';
import { spawn, execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync, mkdtempSync, rmSync, statSync } from 'node:fs';
import { once } from 'node:events';
import { resolve, join } from 'node:path';
import sharp from 'sharp';
import ffmpeg from '@ffmpeg-installer/ffmpeg';

const tmp = mkdtempSync(resolve('target/demo-'));
const root = join(tmp, 'Studio');
const assets = '.github/assets';
const w = 1200, h = 740;
for (const d of ['Control','Scripts','Images','Applications/Editor','Applications/Audio','Applications/Archive']) {
  mkdirSync(join(root,d), {recursive:true});
}
writeFileSync(join(root,'Images/studio.wim'),'');
writeFileSync(join(root,'Control/CustomSettings.ini'),'[Settings]\nPriority=Default\n[Default]\nOSInstall=YES\n');
let server, browser;
try {
  server = spawn(resolve('target/debug/rdt'+(process.platform==='win32'?'.exe':'')),['serve',root,'--bind','127.0.0.1:0'],
    {env:{...process.env,RDT_TOKEN:'',RDT_READ_ONLY:'0',RDT_STATE_DIR:join(tmp,'kept')},stdio:['ignore','pipe','inherit']});
  browser = await chromium.launch();
  let output='';
  for await (const chunk of server.stdout) {
    output += chunk;
    if (output.match(/http:\/\/127.0.0.1:\d+\//)) break;
  }
  const base = output.match(/http:\/\/127.0.0.1:\d+\//)[0];
  const api = await browser.newContext({baseURL:base});
  async function add(path,data) {
    const res = await api.request.post('api/'+path,{data});
    if(!res.ok()) throw Error(await res.text());
    return res.json();
  }
  const os = await add('operating-systems',{name:'Windows 11 Pro',platform:'x64',imageFile:'Images/studio.wim',imageIndex:'1'});
  const apps=[];
  for(const [name,shortName,version] of [['Studio Editor','Editor','4.2'],['Audio Tools','Audio','2.1'],['Archive Manager','Archive','8.0']]){
    apps.push(await add('applications',{name,shortName,version,publisher:'Studio IT',commandLine:shortName+'.exe /quiet'}));
  }
  for(const [id,name,count] of [['STUDIO','Studio workstation',2],['FIELD','Field laptop',1],['LAB','Training room',3]]){
    await add('task-sequences',{name,id,description:'Windows 11 with the '+name.toLowerCase()+' software bundle.',osGuid:os.guid,
      applications:apps.slice(0,count).map(a=>a.guid),onlineUpdates:true});
  }
  for (const [pc,step,label] of [['STUDIO-01',10,'Install applications'],['FIELD-02',6,'Apply image'],['LAB-03',3,'Check hardware']]) {
    const query=new URLSearchParams({uniqueID:pc,computerName:pc,messageID:'41001',severity:'1',stepName:label,currentStep:step,totalSteps:12,message:'Running'});
    await api.request.get('MDTMonitorEvent/PostEvent?'+query);
  }
  for(const theme of ['light','dark']){
    const page=await browser.newPage({viewport:{width:w,height:h},colorScheme:theme,reducedMotion:'reduce'});
    page.setDefaultTimeout(5000);
    // Never capture the workstation path or any real deployment data.
    await page.route('**/api/state',async route=>{
      const response=await route.fetch();
      await route.fulfill({response,json:{...await response.json(),share:'/data/Studio'}});
    });
    await page.goto(base);
    await page.locator('#live-note').waitFor();
    await page.evaluate(()=>{
      const cursor=document.createElement('div');
      cursor.id='cursor';
      cursor.style.cssText='position:fixed;z-index:9999;pointer-events:none;filter:drop-shadow(1px 2px 3px #0006);top:0;left:0';
      cursor.innerHTML='<svg width="26" height="32"><path d="M2 2L22 18H13L18 28L13 30L8 20L2 26Z" fill="#121b2c" stroke="white" stroke-width="2"/></svg>';
      document.body.append(cursor);
    });
    let x=415,y=184;
    const frames=[];
    async function frame(repeat=1) {
      await page.evaluate(([x,y])=>document.querySelector('#cursor').style.transform='translate('+x+'px,'+y+'px)',[x,y]);
      const buf=await page.screenshot();
      for(let i=0;i<repeat;i++) {
        writeFileSync(join(tmp,frames.length+'.png'),buf);
        frames.push(buf);
      }
    }
    async function visit(sel,ready,still) {
      const link=page.locator(sel).first();
      const box=await link.boundingBox();
      const dx=box.x+box.width*.52-x, dy=box.y+box.height*.52-y;
      for(let i=0;i<10;i++) {
        const t=(Math.cos(Math.PI*i/10)-Math.cos(Math.PI*(i+1)/10))/2;
        x+=dx*t; y+=dy*t; await frame();
      }
      await link.click();
      await page.locator(ready).first().waitFor().catch(async e=>{console.log(await page.locator('body').innerText()); throw e;});
      await frame(14);
      if(still) await sharp(frames.at(-1)).webp({quality:90}).toFile(`${assets}/${still}-${theme}.webp`);
    }
    await frame(10);
    await visit('#tree a[href="#/task-sequences"]','td a[href="#/task-sequences/STUDIO"]');
    await visit('td a[href="#/task-sequences/STUDIO"]','input[name="onlineUpdates"]','builder');
    await page.locator('#ts-name').fill('Studio workstation');
    const saved=page.waitForResponse(r=>r.request().method()==='PUT' && r.url().endsWith('/api/task-sequences/STUDIO'));
    await page.locator('#sequence-form').evaluate(form=>form.requestSubmit());
    if(!(await saved).ok()) throw Error('Could not save edited sequence');
    await page.waitForFunction(()=>location.hash==='#/task-sequences/STUDIO');
    await visit('#tree a[href="#/applications"]','#app-list td:has-text("Studio Editor")');
    await visit('#tree a[href="#/monitoring"]','#monitor-list td:has-text("STUDIO-01")','monitor');
    await visit('#tree a[href="#/dashboard"]','#live-note');
    await page.close();
    execFileSync(ffmpeg.path,['-loglevel','error','-y','-framerate','10','-i',join(tmp,'%d.png'),'-pix_fmt','yuv420p','-movflags','+faststart',`target/demo-${theme}.mp4`]);
    const file=`${assets}/demo-${theme}.webp`;
    await sharp(frames,{join:{animated:true}}).webp({quality:75,loop:0,delay:100,mixed:true}).toFile(file);
    const meta=await sharp(file,{animated:true}).metadata();
    console.log(file,statSync(file).size,meta.width,meta.pages);
    if(statSync(file).size>=1000000||meta.pages<5) throw Error('Unexpected animation size or length');
  }
} finally {
  await browser?.close();
  if (server?.pid && server.exitCode === null) { server.kill(); await once(server, 'exit'); }
  rmSync(tmp, { recursive: true, force: true });
}
