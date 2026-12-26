// Reading a reply in Chromium: streaming, Markdown, and the panels beside it.
// web-smoke.cjs runs this. It also runs alone, with the same prerequisites:
//   node scripts/web-smoke-reading.cjs
const assert=require('node:assert/strict');
const fs=require('node:fs'), os=require('node:os'), path=require('node:path');
const http=require('node:http');
const {spawn,execFileSync}=require('node:child_process');
const {once}=require('node:events');

const REPLY=`The cursor moves before the checksum,
so a torn tail is skipped.

| File | Problem | Risk |
|:---|---|---:|
| \`journal.rs\` | a \\| b | high |

1. Verify first:

\`\`\`rust
// verify before moving
fn advance<'a>(frame: &'a Frame) -> u64 { frame.verify("x"); 42 }
\`\`\`

2. Add tests
   - torn header
   - torn payload
3. Run the gate

- [x] traced
- [ ] fixed

> Quoted **note**

[the design note](https://example.com/design), [bad](javascript:alert(1)) and <img src=x onerror=alert(1)>`;

async function runReadingSmoke(browser,eveBin){
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'eve-reading-'));
  const workspace=path.join(home,'ws'), project=path.join(workspace,'demo');
  fs.mkdirSync(project,{recursive:true});
  let release, turns=0, lastBody='', script=[];
  const held=new Promise(resolve=>{release=resolve;});
  const provider=http.createServer((req,res)=>{
    let body='';
    req.on('data',piece=>{body+=piece;});
    req.on('end',async()=>{
      if(req.url.startsWith('/v1/models')){
        res.writeHead(200,{'Content-Type':'application/json'});
        return res.end(JSON.stringify({object:'list',data:[{id:'m1',object:'model'}]}));
      }
      res.writeHead(200,{'Content-Type':'text/event-stream'});
      const send=choice=>res.write('data: '+JSON.stringify({choices:[choice]})+'\n\n');
      const say=content=>send({delta:{content},finish_reason:null});
      lastBody=body;
      const turn=turns++;
      const next=script.shift();
      if(next){
        send({delta:{tool_calls:[{index:0,id:'call-'+turn,function:{name:'tool/shell',arguments:JSON.stringify({command:next})}}]},finish_reason:null});
        send({delta:{},finish_reason:'tool_calls'});
        return res.end('data: [DONE]\n\n');
      }
      if(turn===3){
        send({delta:{tool_calls:[{index:0,id:'call-slow',function:{name:'tool/shell',arguments:JSON.stringify({command:`cd ${project} && sleep 2; echo slow_ok`})}}]},finish_reason:null});
        send({delta:{},finish_reason:'tool_calls'});
        return res.end('data: [DONE]\n\n');
      }
      if(turn===0){
        const half=REPLY.indexOf('2. Add tests');
        say(REPLY.slice(0,40));
        await new Promise(resolve=>setTimeout(resolve,250));
        say(REPLY.slice(40,half));
        // The reply stays unfinished until the page has shown this half.
        await held;
        say(REPLY.slice(half));
      } else say('Second reply.');
      send({delta:{},finish_reason:'stop'});
      res.end('data: [DONE]\n\n');
    });
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  const write=(name,body)=>{const file=path.join(home,name);fs.writeFileSync(file,body,{mode:0o600});return file;};
  const env={...process.env,HOME:home,EVE_NO_OPEN:'1',
    EVE_CONFIG_FILE:path.join(home,'config'),EVE_PROJECT_CONFIG_FILE:path.join(home,'project-config'),
    EVE_CREDENTIALS_FILE:path.join(home,'credentials.env'),EVE_WEB_STATE_DIR:path.join(home,'web-state'),
    EVE_SUBQ_KEY_FILE:write('subq.key','sk-reading'),EVE_PI_AUTH_FILE:write('pi-auth.json','{}'),
    EVE_PI_MODELS_FILE:write('pi-models.json',JSON.stringify({providers:{subq:{
      baseUrl:`http://127.0.0.1:${provider.address().port}/v1`,api:'openai-completions',models:[{id:'m1',name:'M1',input:['text','image']}]}}}))};
  execFileSync(eveBin,['exec','--demo','--session-root',path.join(project,'.eve-chat'),'--','seed'],{cwd:project,env});
  const web=spawn(eveBin,['web',workspace,'--port','0'],{stdio:['ignore','pipe','inherit'],env});
  let page;
  try{
    const [line]=await once(web.stdout,'data');
    page=await browser.newPage({viewport:{width:1440,height:900}});
    page.setDefaultTimeout(10000);
    const errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    const shot=async name=>{if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,name+'.png')});};
    await page.goto(line.toString().match(/http:\/\/\S+/)[0]);
    await page.waitForSelector('#prompt:enabled');
    await page.evaluate(()=>setPendingModel(view.p,{provider:'subq',model:'m1'}));
    const chat=await page.evaluate(()=>view.s.key);
    if(chat!=='new') await page.click('#new-session');
    await page.waitForSelector('#model:has-text("m1") .done');
    if(await page.locator('#save-mode').count()) await page.click('#save-mode');
    await page.waitForSelector('dialog:not([open])',{state:'attached'});
    await page.fill('#prompt','Why does replay skip the torn tail?');
    await page.press('#prompt','Enter');

    // Half the reply is on screen while the provider still holds the rest.
    await page.waitForSelector('#live-turn .live-text figure:has-text("verify before moving")');
    assert.equal(await page.locator('article.assistant').count(),0);
    assert.equal(await page.locator('.live-label').textContent(),'Writing…');
    await page.waitForFunction(()=>/^[1-9]\d*s$/.test(document.querySelector('.live-clock').textContent));
    assert.equal(await page.getAttribute('#prompt','placeholder'),'Queue a follow-up…');
    // A poll updates the strip in place, once the arrived text has flowed out.
    await page.waitForFunction(()=>document.querySelector('.live-text').dataset.text===view.liveTarget);
    await page.evaluate(()=>{window.liveStrip=document.querySelector('.live-turn-box');window.liveFigure=document.querySelector('.live-text figure');});
    for(let i=0;i<2;i++) await page.waitForResponse(r=>r.url().includes('/api/v0/run?'));
    assert(await page.evaluate(()=>window.liveStrip.isConnected && window.liveFigure.isConnected));
    assert(await page.evaluate(()=>{
      const text=document.querySelector('.live-text').getBoundingClientRect(), line=document.querySelector('.live-line').getBoundingClientRect();
      return line.top>=text.bottom;
    }),'the status line must not cover the text');
    await shot('streaming');
    release();
    await page.waitForSelector('article.assistant:has-text("Run the gate")');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert.equal(await page.locator('#live-turn:visible').count(),0);
    assert(!fs.readdirSync(project).some(name=>fs.existsSync(path.join(project,name,'ui.live.tmp'))),'the preview file is removed');

    const read=await page.evaluate(()=>{
      const root=document.querySelector('article.assistant');
      const text=selector=>[...root.querySelectorAll(selector)].map(node=>node.textContent);
      return {first:root.querySelector('p').textContent, cells:text('td'), heads:text('th'),
        starts:[...root.querySelectorAll('ol')].map(list=>list.start), top:root.querySelectorAll('ol > li').length,
        nested:text('ol li ul li'), tasks:[...root.querySelectorAll('.md-task input')].map(box=>box.checked),
        quote:text('blockquote strong'), links:[...root.querySelectorAll('a')].map(a=>[a.href,a.rel,a.target]),
        host:text('.md-host'), images:root.querySelectorAll('img').length, all:root.textContent,
        code:root.querySelector('pre').textContent, comment:text('.tok-comment'), keys:text('.tok-key'), strings:text('.tok-string')};
    });
    assert.equal(read.first,'The cursor moves before the checksum, so a torn tail is skipped.');
    assert.deepEqual(read.heads,['File','Problem','Risk']);
    assert.deepEqual(read.cells,['journal.rs','a | b','high']);
    assert.deepEqual(read.starts,[1,2]);
    assert.equal(read.top,3);
    assert.deepEqual(read.nested,['torn header','torn payload']);
    assert.deepEqual(read.tasks,[true,false]);
    assert.deepEqual(read.quote,['note']);
    assert.deepEqual(read.links,[['https://example.com/design','noreferrer noopener','_blank']]);
    assert.deepEqual(read.host,[' (example.com)']);
    assert.equal(read.images,0);
    assert(read.all.includes('[bad](javascript:alert(1))') && read.all.includes('<img src=x onerror=alert(1)>'));
    assert.equal(read.code,REPLY.split('```rust\n')[1].split('```')[0]);
    assert.deepEqual(read.comment,['// verify before moving']);
    assert(read.keys.includes('fn') && read.strings.includes('"x"') && !read.strings.some(s=>s.startsWith("'")));
    await shot('reading');

    // Availability is decided when the menu opens, not when the row was drawn.
    await page.hover('article.user');
    await page.click('.turn-meta .msg-more-trigger');
    await page.click('.msg-menu button:has-text("Retry as a new turn"):enabled');
    await page.waitForSelector('article.assistant:has-text("Second reply.")');
    await page.waitForSelector('#composer[data-state="completed"]');

    // More space between turns than inside one.
    const gaps=await page.evaluate(()=>{
      const [ask,again]=[...document.querySelectorAll('article.user')].map(n=>n.getBoundingClientRect());
      const [reply]=[...document.querySelectorAll('article.assistant')].map(n=>n.getBoundingClientRect());
      return {inside:reply.top-ask.bottom,between:again.top-reply.bottom};
    });
    assert(gaps.between>=2*gaps.inside,JSON.stringify(gaps));
    await page.setViewportSize({width:390,height:844});
    await page.waitForSelector('#prompt[placeholder="Message Eve"]');
    await page.setViewportSize({width:1440,height:900});
    await page.waitForSelector('#prompt[placeholder="Message Eve · @ for files"]');

    // A marker opens its turn beside the chat; clicking the chat closes it.
    await page.click('#timeline button:first-child');
    await page.waitForSelector('dialog.drawer[open] .turn-trace-header:has-text("You #1")');
    assert(await page.evaluate(()=>document.querySelector('article.user').getBoundingClientRect().right<=document.querySelector('dialog').getBoundingClientRect().left));
    assert.equal(await page.locator('#settings-nav:visible').count(),0);
    const rows=await page.locator('#panel > details > summary').allTextContents();
    assert(rows.some(row=>row.includes('Your prompt')) && rows.some(row=>/^Bookkeeping · \d+ records$/.test(row)),rows.join('\n'));
    assert(!rows.some(row=>row.includes('eve/')),rows.join('\n'));
    await shot('drawer');
    await page.mouse.click(400,500);
    await page.waitForSelector('dialog:not([open])',{state:'attached'});

    // A failure raised inside a dialog is readable there.
    await page.fill('#prompt','x'.repeat(32000));
    await page.click('#settings');
    await page.waitForSelector('.profile-form');
    for(const name of ['Profile name','Welcome artwork','Tool policy','Preferred model'])
      assert.equal(await page.getByLabel(name,{exact:true}).count(),1,name);
    assert.equal(await page.evaluate(()=>insert('y'.repeat(4000))),false);
    await page.waitForSelector('#dialog-notice:visible:has-text("Message exceeds 32,768 bytes")');
    assert(await page.evaluate(()=>{
      const box=document.getElementById('dialog-notice').getBoundingClientRect();
      return document.elementFromPoint(box.x+box.width/2,box.y+box.height/2).id==='dialog-notice';
    }));
    await page.click('#board');
    await page.waitForSelector('.board-create[open]');
    assert(await page.locator('#dialog-notice').isHidden());
    await shot('board-empty');
    // The recovery link after a failed policy save opens the policy itself.
    await page.evaluate(()=>{view.run={...view.run,state:'failed',category:'policy_save'};inspect(false);});
    await page.click('#panel button:has-text("Open policy")');
    await page.waitForSelector('#panel .policy-options');
    await page.click('#close');

    // A prompt past the old 8 KiB ceiling reaches the model.
    await page.waitForSelector('#composer[data-state="completed"]');
    await page.fill('#prompt','long '+'z'.repeat(20000));
    await page.press('#prompt','Enter');
    await page.waitForSelector('article.user:has-text("long zzz")');
    await page.waitForSelector('#composer[data-state="completed"]');

    // The line on the start page runs, answers typing, and rests under a dialog.
    await page.click('#new-session');
    await page.waitForFunction(()=>signal.moving());
    const drawn=()=>page.evaluate(()=>document.getElementById('signal-field').toDataURL());
    const before=await drawn();
    await page.fill('#prompt','run the slow check');
    await page.waitForFunction(old=>document.getElementById('signal-field').toDataURL()!==old,before);
    await page.click('#settings');
    await page.waitForFunction(()=>!signal.moving());
    await page.click('#close');
    await page.waitForFunction(()=>signal.moving());

    // A new chat is listed just before its journal opens. Losing that race
    // reads as opening, never as an error, and the running call has a name.
    let early=0, said='';
    await page.exposeFunction('smokeSaid',text=>{said+=text+'\n';});
    await page.evaluate(()=>new MutationObserver(()=>smokeSaid(document.getElementById('status').textContent))
      .observe(document.getElementById('status'),{childList:true,characterData:true,subtree:true}));
    await page.route(/\/api\/v0\/(run|events)\?/,route=>early<4
      ? route.fulfill({status:[404,500,503,404][early++],contentType:'application/json',body:'{"error":"Session unavailable"}'})
      : route.continue());
    // What the page chooses to wait, not what a busy machine makes of it.
    await page.evaluate(()=>{
      const real=window.setTimeout;
      window.waits=[];
      window.setTimeout=(run,ms,...rest)=>{window.waits.push(ms||0);return real(run,ms,...rest);};
    });
    await page.press('#prompt','Enter');
    await page.waitForSelector('.live-label:has-text("Running sleep 2; echo slow_ok")');
    const waits=await page.evaluate(()=>window.waits);
    assert(waits.length && !waits.includes(4000),'the first turn must not sit out the old four second wait: '+waits);
    assert.equal(early,4);
    await page.waitForSelector('#events details[data-inflight] > summary .state-dot.running');
    await shot('running');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert(!said.includes('Session unavailable'),said);
    assert.equal(await page.locator('[data-inflight]').count(),0);
    // One row for the call: plain words, a readable time, and the policy
    // record that let it through folded inside.
    const calls=page.locator('#events > details');
    assert.equal(await calls.count(),1);
    assert.match(await calls.locator('> summary').innerText(),/^Ran\s+sleep 2; echo slow_ok\s+2\.\d s$/);
    assert.equal(await calls.locator('> summary .row-verb').getAttribute('title'),'tool/shell');
    // Moving to the folder it is already in says nothing, so the row leaves
    // it out and keeps the whole command one hover away.
    assert.equal(await calls.locator('> summary .row-subject').getAttribute('title'),`cd ${project} && sleep 2; echo slow_ok`);
    assert.equal(await calls.locator('details > summary:has-text("Allowed by policy")').count(),1);
    await page.waitForFunction(()=>!signal.moving());
    // A smaller window still ends at the newest message, at once rather
    // than when something next redraws the chat.
    const below=await page.evaluate(async()=>{
      const pane=document.getElementById('scroll');
      const filler=document.createElement('div');
      filler.style.height='3000px';
      document.getElementById('events').prepend(filler);
      pane.scrollTop=pane.scrollHeight;
      const frames=async count=>{while(count--)await new Promise(done=>requestAnimationFrame(done));};
      await frames(3);
      pane.style.maxHeight='200px';
      await frames(4);
      const left=pane.scrollHeight-pane.scrollTop-pane.clientHeight;
      pane.style.maxHeight='';
      filler.remove();
      return left;
    });
    assert(below<3,`the newest message is ${below}px below the window`);

    // A pasted picture is drawn beside the words, reaches the model as an
    // image, and stands in for its file name in the chat.
    const paste=()=>page.evaluate(async()=>{
      const canvas=Object.assign(document.createElement('canvas'),{width:640,height:360});
      canvas.getContext('2d').fillRect(0,0,300,300);
      const clip=new DataTransfer();
      clip.items.add(new File([await new Promise(done=>canvas.toBlob(done))],'image.png',{type:'image/png'}));
      document.getElementById('prompt').dispatchEvent(new ClipboardEvent('paste',{clipboardData:clip,bubbles:true,cancelable:true}));
    });
    await page.click('#new-session');
    await page.waitForSelector('#prompt:enabled');
    await page.fill('#prompt','look at this');
    await paste();
    await page.waitForSelector('#pictures canvas');
    assert.match(await page.inputValue('#prompt'),/^look at this\n@\.eve-images\/[0-9a-f]{8}\.png$/);
    await page.click('#pictures button');
    assert.equal(await page.inputValue('#prompt'),'look at this');
    assert(await page.locator('#pictures').isHidden());
    await paste();
    await page.waitForSelector('#pictures canvas');
    await shot('picture-draft');
    await page.press('#prompt','Enter');
    await page.waitForSelector('.sent-picture canvas');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert.equal(await page.locator('article.user').last().textContent(),'look at this');
    assert.equal(await page.locator('.sent-picture figcaption').textContent(),'Image · 640 × 360');
    assert(lastBody.includes('data:image/png;base64,'),'the model gets the picture');
    execFileSync('git',['init','-q'],{cwd:project,env});
    assert.equal(execFileSync('git',['status','--porcelain','--','.eve-images'],{cwd:project,env}).toString(),'');
    await page.click('.sent-picture button');
    await page.waitForSelector('.sent-picture button[aria-label="Shrink image"]');
    await shot('picture-sent');

    // Refuse one call, allow the rest: the run finishes, each call has one
    // row in plain words, and a stopped command stops saying it is running.
    await page.click('#new-session');
    await page.waitForSelector('#prompt:enabled');
    // A message sent while the choice is still being saved waits for it.
    await page.route(/\/api\/v0\/policy\?/,async route=>{await new Promise(done=>setTimeout(done,400));await route.continue();},{times:1});
    await page.click('#policy');
    await page.click('.dock-menu button:has-text("Ask me first")');
    script=['echo no','echo one','echo two','echo three'];
    await page.fill('#prompt','ask me');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#approval:has-text("echo no")');
    await page.waitForSelector('#approval:has-text("Eve wants to run a command")');
    await page.click('#approval button.deny');
    await page.waitForSelector('#approval:has-text("echo one")');
    await page.click('#approval button.approve:not(.yolo)');
    await page.waitForSelector('#approval:has-text("echo two")');
    await page.click('#approval button.yolo');
    await page.waitForSelector('#composer[data-state="completed"]');
    const heads=(await page.locator('#events > details > summary').allInnerTexts()).map(text=>text.replace(/\s+/g,' '));
    assert.equal(heads.length,4,heads.join('\n'));
    assert.match(heads[0],/^Denied when asked · tool\/shell · echo no/);
    assert.match(heads[1],/^Ran echo one you approved/);
    assert.match(heads[2],/^Ran echo two/);
    assert.match(heads[3],/^Ran echo three(?!.*you approved)/);
    assert.equal(await page.locator('article.assistant:has-text("DeniedByAsk")').count(),0);
    assert.equal(await page.getAttribute('#settings','data-policy'),'allow-explicit');
    script=['sleep 30'];
    await page.fill('#prompt','then wait');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#events details[data-inflight]:has-text("sleep 30")');
    await page.click('#send[aria-label="Stop run"]');
    await page.waitForSelector('#composer[data-state="interrupted"]');
    await page.waitForSelector('#events > details > summary:has-text("Stopped")');
    assert.equal(await page.locator('[data-inflight]').count(),0);
    await page.fill('#prompt','what happened');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#composer[data-state="completed"]');
    for(const words of ['echo no: refused by the user','echo three: done','sleep 30: stopped before it finished']) assert(lastBody.includes(words),words);
    await shot('refused-and-stopped');

    // Reduced motion: one still frame, no loop, no entrances.
    await page.emulateMedia({reducedMotion:'reduce'});
    await page.click('#new-session');
    await page.fill('#prompt','still');
    assert.equal(await page.evaluate(()=>signal.moving()),false);
    assert(await page.evaluate(()=>{
      const c=document.getElementById('signal-field');
      return c.getContext('2d').getImageData(0,0,c.width,c.height).data.some(Boolean);
    }),'the still frame is drawn');
    await page.fill('#prompt','');
    assert.deepEqual(errors,[]);
  } finally {
    release();
    if(page) await page.close();
    web.kill();
    provider.close();
    provider.closeAllConnections();
    fs.rmSync(home,{recursive:true,force:true});
  }
}
module.exports={runReadingSmoke};

if(require.main===module)(async()=>{
  const {chromium}=require('playwright');
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM || 'chromium',headless:true});
  try{await runReadingSmoke(browser,path.resolve('target/debug/eve'));console.log('Eve reading smoke passed');}
  finally{await browser.close();}
})().catch(error=>{console.error(error);process.exitCode=1;});
