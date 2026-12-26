// Work goes on in chats nobody is looking at: the dot, the queue and the
// alert of a chat that was left, and a queue that outlives its tab.
const assert=require('node:assert/strict');
const fs=require('node:fs'), path=require('node:path'), http=require('node:http');
const {once}=require('node:events');

async function runAwaySmoke({browser,spawn,eveBin,stateRoot}){
  const home=path.join(stateRoot,'away'), app=path.join(home,'app');
  fs.mkdirSync(app,{recursive:true});
  const prompts=[], held=[];
  let busy=2;
  const srv=http.createServer((req,res)=>{
    let body='';
    req.on('data',chunk=>{body+=chunk;});
    req.on('end',()=>{
      if(req.url.startsWith('/v1/models')){
        res.writeHead(200,{'Content-Type':'application/json'});
        return res.end('{"object":"list","data":[{"id":"gpt-4o-mini","object":"model"}]}');
      }
      const last=JSON.parse(body).messages.filter(m=>m.role==='user').at(-1);
      if(JSON.stringify(last.content).includes('busy job')&&busy-->0){
        res.writeHead(429,{'Content-Type':'application/json'});
        return res.end('{"error":{"message":"Slow down please"}}');
      }
      prompts.push(typeof last.content==='string'?last.content:JSON.stringify(last.content));
      held.push(()=>{
        res.writeHead(200,{'Content-Type':'text/event-stream'});
        res.end('data: {"choices":[{"delta":{"content":"Answer '+prompts.length+'"},"finish_reason":null}]}\n\n'+
          'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n');
      });
    });
  });
  await new Promise(resolve=>srv.listen(0,'127.0.0.1',resolve));
  const until=async(check,what)=>{
    const end=Date.now()+15000;
    while(!check()){
      assert(Date.now()<end,'Timed out: '+what);
      await new Promise(resolve=>setTimeout(resolve,50));
    }
  };
  const {port}=srv.address();
  fs.writeFileSync(path.join(home,'credentials.env'),`EVE_PROVIDER_OPENAI_API_KEY=sk-smoke\nEVE_PROVIDER_OPENAI_BASE_URL=http://127.0.0.1:${port}/v1\n`,{mode:0o600});
  fs.writeFileSync(path.join(home,'catalog-openai.json'),JSON.stringify({ids:['gpt-4o-mini'],fetched_at:Math.floor(Date.now()/1000),source:'loopback'}));
  const web=spawn(eveBin,['web',app,'--port','0'],{stdio:['ignore','pipe','inherit'],env:{
    ...process.env,HOME:home,EVE_NO_OPEN:'1',
    EVE_CONFIG_FILE:path.join(home,'config'),EVE_PROJECT_CONFIG_FILE:path.join(home,'none'),
    EVE_CREDENTIALS_FILE:path.join(home,'credentials.env'),EVE_WEB_STATE_DIR:path.join(home,'web-state')
  }});
  const context=await browser.newContext({viewport:{width:1280,height:800}});
  try {
    const [line]=await once(web.stdout,'data');
    const url=line.toString().match(/http:\/\/\S+/)[0];
    const open=async()=>{
      const page=await context.newPage();
      page.setDefaultTimeout(15000);
      await page.goto(url);
      await page.waitForSelector('#prompt:enabled');
      return page;
    };
    const queue=async(page,text)=>{
      await page.fill('#prompt',text);
      await page.press('#prompt','Enter');
      await page.waitForSelector('#queued:has-text("'+text+'")');
    };
    let page=await open();
    // A new profile is asked for its tool mode before anything else.
    await page.click('#save-mode');
    await page.waitForSelector('#save-mode',{state:'hidden'});
    await page.fill('#prompt','first job');
    await page.press('#prompt','Enter');
    await until(()=>held.length===1,'first request');
    await page.waitForSelector('#composer[data-state="running"]');
    await queue(page,'second job');
    await queue(page,'third job');

    // Leave the chat. Its queue moves on without anybody opening it.
    await page.click('#new-session');
    await page.waitForSelector('#sessions .state-dot.running');
    held[0]();
    await until(()=>held.length===2,'queued message sent from a chat that is not open');
    assert.match(prompts[1],/second job/);

    // Close the tab. What is still queued is there in the next one, which
    // also sees that the chat is at work.
    // It may be left again before the first answer about it has come.
    await page.close();
    let release;
    const released=new Promise(resolve=>{ release=resolve; });
    await context.route('**/api/v0/run?*',async route=>{ await released; await route.continue().catch(()=>{}); });
    page=await open();
    await page.waitForTimeout(1800);
    await page.click('#new-session');
    release();
    await context.unroute('**/api/v0/run?*');
    await page.waitForSelector('#sessions .state-dot.running');
    held[1]();
    await until(()=>held.length===3,'queued message sent after the tab was closed');
    assert.match(prompts[2],/third job/);

    // Somebody in another window hears that the chat they left is done.
    await page.evaluate(()=>{
      window.alerts=[];
      window.Notification=class { static permission='granted'; constructor(text){ window.alerts.push(text); } close(){} };
      localStorage.setItem('eve-alerts','on');
      Object.defineProperty(document,'hidden',{get:()=>true});
    });
    held[2]();
    await page.waitForSelector('#sessions .state-dot.done');
    assert.deepEqual(await page.evaluate(()=>window.alerts),['Eve has finished']);
    assert.match(await page.title(),/Eve has finished/);
    assert.equal(prompts.length,3,'each message is sent once');
    assert.equal(await page.evaluate(()=>Object.keys(localStorage).filter(key=>key.includes('queued')).length),0);

    // One chat in two tabs: both watch its queue, and a message goes out once.
    // What one tab queues or sends, the other one shows.
    await page.close();
    const tabs=[await open(),await open()];
    for(const tab of tabs) await tab.click('#sessions .state-dot >> nth=0');
    await tabs[0].fill('#prompt','fourth job');
    await tabs[0].press('#prompt','Enter');
    await until(()=>held.length===4,'fourth request');
    for(const tab of tabs) await tab.waitForSelector('#composer[data-state="running"]');
    await queue(tabs[0],'fifth job');
    await tabs[1].waitForSelector('#queued:has-text("fifth job")');
    await queue(tabs[1],'sixth job');
    await tabs[0].waitForSelector('#queued:has-text("sixth job")');
    // Taking a message out in one tab leaves the others where they are.
    await queue(tabs[0],'dropped job');
    await tabs[1].click('#queued .line:has-text("dropped job") >> text=Remove');
    await tabs[0].waitForSelector('#queued:has-text("dropped job")',{state:'detached'});
    assert.deepEqual(await Promise.all(tabs.map(tab=>tab.locator('#queued .line').count())),[2,2]);
    held[3]();
    await until(()=>held.length===5,'fifth request');
    // A tab that looked just before the other one sent finds the chat busy:
    // the message keeps its place and goes out at the next look.
    let turnedDown=0;
    await context.route('**/api/v0/prompt*',route=>turnedDown++?route.continue()
      :route.fulfill({status:409,contentType:'application/json',body:'{"error":"Project busy"}'}));
    held[4]();
    await until(()=>held.length===6,'sixth request');
    assert(turnedDown>1,'turned down once, then sent');
    await context.unroute('**/api/v0/prompt*');
    held[5]();
    for(const tab of tabs){
      await tab.waitForSelector('#composer:not([data-state="running"])');
      await tab.waitForSelector('text=Answer 6');
    }
    await new Promise(resolve=>setTimeout(resolve,2500));
    assert.deepEqual(prompts.slice(3).map(text=>text.match(/(\w+) job/)[1]),['fourth','fifth','sixth'],'two tabs send each message once, in order');

    // A busy provider is a state of the run, not words of the model.
    await tabs[0].fill('#prompt','busy job');
    await tabs[0].press('#prompt','Enter');
    await tabs[0].waitForSelector('.live-label:has-text("trying again in 2s: rate limited (HTTP 429): Slow down please")');
    assert.equal(await tabs[0].textContent('.live-text'),'');
    if(process.env.SHOT) await tabs[0].screenshot({path:process.env.SHOT});
    await until(()=>held.length===7,'the request that gets through');
    await tabs[0].waitForSelector('.live-label:has-text("Thinking")');
    held[6]();
    await tabs[0].waitForSelector('text=Answer 7');

    // A terminal command typed here is turned down in words that stay, with
    // nothing to check or try again; one waiting in the queue says so too.
    const tab=tabs[0], status=()=>tab.textContent('#status');
    await tab.waitForSelector('#composer:not([data-state="running"])');
    await tab.fill('#prompt','/ship it');
    await tab.press('#prompt','Enter');
    await tab.waitForSelector('#status:has-text("runs only in the terminal")');
    await tab.waitForTimeout(4500);
    assert.match(await status(),/put a word in front\.$/);
    assert(await tab.isHidden('#retry'));
    await tab.fill('#prompt','last job');
    await tab.press('#prompt','Enter');
    await until(()=>held.length===8,'eighth request');
    await tab.waitForSelector('#composer[data-state="running"]');
    await queue(tab,'/ship it');
    held[7]();
    await tab.waitForSelector('#queued:has-text("Not sent · /ship it")');
    await tab.click('#queued >> text=Remove');
    assert.equal(prompts.length,8,'a refused message reaches nobody');

    // `/new` is the one everybody types, and it has a button here.
    await tab.fill('#prompt','/new');
    await tab.press('#prompt','Enter');
    await tab.waitForSelector('text=Answer 8',{state:'detached'});
    assert.equal(await tab.inputValue('#prompt'),'');

    // A chat that cannot be opened never records the message, so the page
    // must hand the words back and say why.
    const other=tabs[1], stray=path.join(app,'.eve-chat','notes.md');
    await other.waitForSelector('#composer:not([data-state="running"])');
    fs.writeFileSync(stray,'mine');
    await other.fill('#prompt','keep these words');
    await other.press('#prompt','Enter');
    await other.waitForSelector('#status:has-text("is not one of Eve\u2019s")');
    assert.equal(await other.inputValue('#prompt'),'keep these words');
    assert.equal(prompts.length,8);
    fs.unlinkSync(stray);
    await other.press('#prompt','Enter');
    await until(()=>held.length===9,'the message sent again');
    held[8]();
    await other.waitForSelector('text=Answer 9');
  } finally {
    await context.close();
    web.kill();
    srv.closeAllConnections();
    srv.close();
  }
}

module.exports={runAwaySmoke};
if(require.main===module) (async()=>{
  const {chromium}=require('playwright');
  const os=require('node:os'), {spawn}=require('node:child_process');
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM});
  const stateRoot=fs.mkdtempSync(path.join(os.tmpdir(),'eve-away-'));
  try { await runAwaySmoke({browser,spawn,eveBin:path.resolve('target/debug/eve'),stateRoot}); console.log('away smoke passed'); }
  finally { await browser.close(); fs.rmSync(stateRoot,{recursive:true,force:true}); }
})().catch(error=>{ console.error(error); process.exitCode=1; });
