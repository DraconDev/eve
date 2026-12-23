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
  let release, turns=0;
  const held=new Promise(resolve=>{release=resolve;});
  const provider=http.createServer((req,res)=>{
    req.resume();
    req.on('end',async()=>{
      if(req.url.startsWith('/v1/models')){
        res.writeHead(200,{'Content-Type':'application/json'});
        return res.end(JSON.stringify({object:'list',data:[{id:'m1',object:'model'}]}));
      }
      res.writeHead(200,{'Content-Type':'text/event-stream'});
      const send=choice=>res.write('data: '+JSON.stringify({choices:[choice]})+'\n\n');
      const say=content=>send({delta:{content},finish_reason:null});
      if(turns++===0){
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
      baseUrl:`http://127.0.0.1:${provider.address().port}/v1`,api:'openai-completions',models:[{id:'m1',name:'M1'}]}}}))};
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
    // A poll updates the strip in place.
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
