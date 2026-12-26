// Run after a locked offline eve-cli build, with an existing Playwright and Chromium.
const {chromium}=require('playwright');
const assert=require('node:assert/strict');
const fs=require('node:fs'), os=require('node:os'), path=require('node:path');
const http=require('node:http');
const {spawn:start,execFileSync}=require('node:child_process');
const {once}=require('node:events');
const {runReadingSmoke}=require('./web-smoke-reading.cjs');
const {runAwaySmoke}=require('./web-smoke-away.cjs');

// However this script ends, the servers it started end with it.
const started=[];
const spawn=(...args)=>{ const child=start(...args); started.push(child); return child; };
process.on('exit',()=>started.forEach(child=>child.kill()));
for(const signal of ['SIGINT','SIGTERM','SIGHUP']) process.on(signal,()=>process.exit(1));

const eveBin=path.resolve('target/debug/eve');
const root=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-'));
const stateRoot=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-state-'));
const fixturePath=path.join(stateRoot,'contrib.json');
// One fixture, two consumers: the Rust production-path test and this
// browser pass assert on the same declared kinds, so a drift in either
// one cannot quietly shrink the other's coverage.
fs.copyFileSync(path.resolve('crates/eve-cli/tests/fixtures/contrib.json'),fixturePath);
const demoEnv={
  ...process.env,
  HOME:stateRoot,
  EVE_CONFIG_FILE:path.join(stateRoot,'config'),
  EVE_PROJECT_CONFIG_FILE:path.join(stateRoot,'project-config'),
  EVE_CREDENTIALS_FILE:path.join(stateRoot,'no-creds.env'),
  EVE_WEB_STATE_DIR:path.join(stateRoot,'web-state'),
  EVE_WEB_CONTRIB_FIXTURE:fixturePath,
  EVE_INERT_ADAPTER_MANIFEST:path.resolve('dist/web/inert-pty-v0.json'),
  EVE_NO_OPEN:'1'
};
const server=spawn(eveBin,['web',root,'--port','0','--demo'],{stdio:['ignore','pipe','inherit'],env:demoEnv});

// The dock is one composer row: the folder switcher and the run controls
// live in the composer menu, so every test opens it by name.
async function openComposerMenu(page){
  if(await page.locator('#more-menu').isHidden()) await page.click('#more');
  await page.waitForSelector('#more-menu:visible');
}

function startMockOpenAI(holdFourth){
  let turn=0;
  const responses=[
    'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-web-1","function":{"name":"tool/shell","arguments":"{\\"command\\":\\"printf chrome_ok\\"}"}}]},"finish_reason":null}]}\n\n'+
    'data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}\n\n'+
    'data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}\n\n'+
    'data: [DONE]\n\n',
    'data: {"choices":[{"delta":{"content":"Approved in Chromium!"},"finish_reason":null}]}\n\n'+
    'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'+
    'data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":6,"total_tokens":18}}\n\n'+
    'data: [DONE]\n\n'
  ];
  const srv=http.createServer((req,res)=>{
    let body='';
    req.on('data',chunk=>{body+=chunk;});
    req.on('end',async()=>{
      if(req.url.startsWith('/v1/models')){
        res.writeHead(200,{'Content-Type':'application/json'});
        res.end(JSON.stringify({object:'list',data:[{id:'gpt-4o-mini',object:'model'}]}));
      } else if(req.url.startsWith('/v1/chat/completions')){
        const index=turn++;
        if(index===3 && holdFourth) await holdFourth();
        if(holdFourth && index===4){
          res.writeHead(400,{'Content-Type':'application/json'});
          return res.end(JSON.stringify({error:{message:'Mock refusal'}}));
        }
        const sse=holdFourth && index===5
          ? responses[1].replace('Approved in Chromium!', 'Partial in Chromium').replace('"stop"', '"length"')
          : index===3 && holdFourth
          ? responses[0].replace('call-web-1','call-held').replace('printf chrome_ok','printf unexpected > held-marker')
          : responses[Math.min(index,responses.length-1)];
        res.writeHead(200,{'Content-Type':'text/event-stream'});
        res.end(sse);
      } else {
        res.writeHead(404); res.end();
      }
    });
  });
  return new Promise(resolve=>srv.listen(0,'127.0.0.1',()=>resolve({srv,port:srv.address().port})));
}

function startMockGemini(){
  const seen=[];
  const sse=
    'data: {"candidates":[{"content":{"parts":[{"text":"Gemini routed from Chromium!"}],"role":"model"}}]}\n\n'+
    'data: {"candidates":[{"content":{"parts":[],"role":"model"},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":5,"totalTokenCount":10}}\n\n';
  const srv=http.createServer((req,res)=>{
    let body='';
    req.on('data',chunk=>{body+=chunk;});
    req.on('end',()=>{
      if(req.url.startsWith('/v1beta/models') && req.method==='GET'){
        res.writeHead(200,{'Content-Type':'application/json'});
        res.end(JSON.stringify({models:[{name:'models/gemini-2.5-flash'}]}));
      } else if(req.url.includes(':streamGenerateContent')){
        seen.push(req.url);
        res.writeHead(200,{'Content-Type':'text/event-stream'});
        res.end(sse);
      } else {
        res.writeHead(404); res.end();
      }
    });
  });
  return new Promise(resolve=>srv.listen(0,'127.0.0.1',()=>resolve({srv,port:srv.address().port,seen})));
}

async function assertViewportGeometry(page,label){
  const check=await page.evaluate(()=>{
    const sw=document.documentElement.scrollWidth;
    const iw=window.innerWidth;
    const brokenImgs=[...document.querySelectorAll('img')]
      .filter(img=>img.offsetParent!==null && (!img.complete || img.naturalWidth===0))
      .map(img=>img.src);
    const badButtons=[...document.querySelectorAll('nav button, #menu, #composer button')]
      .filter(el=>{
        const cs=getComputedStyle(el);
        const nav=el.closest('nav');
        if(nav && getComputedStyle(nav).display==='none') return false;
        if(el.hidden || el.closest('[hidden]')) return false;
        return cs.display!=='none' && cs.visibility!=='hidden';
      })
      .map(el=>{
        const r=el.getBoundingClientRect();
        return {id:el.id||el.className,w:r.width,h:r.height,left:r.left,right:r.right};
      })
      .filter(b=>b.w<=0 || b.h<=0 || b.left<-1 || b.right>iw+1);
    return {sw,iw,brokenImgs,badButtons};
  });
  assert(check.sw<=check.iw,`${label}: scrollWidth ${check.sw} > innerWidth ${check.iw}`);
  assert.deepEqual(check.brokenImgs,[],`${label}: broken images`);
  assert.deepEqual(check.badButtons,[],`${label}: clipped/zero buttons: ${JSON.stringify(check.badButtons)}`);
}

async function runFolderSmoke(browser){
  const base=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-folders-'));
  const alpha=path.join(base,'Alpha'), beta=path.join(base,'Beta');
  for(const p of [alpha,beta]) fs.mkdirSync(path.join(p,'.git'),{recursive:true});
  const web=spawn(eveBin,['web',base,'--port','0','--demo'],{stdio:['ignore','pipe','inherit'],env:demoEnv});
  try {
    const [line]=await once(web.stdout,'data');
    const page=await browser.newPage();
    const launches=[];
    page.on('request',r=>{if(r.url().includes('/api/v0/prompt?')) launches.push(r.url());});
    await page.goto(line.toString().match(/http:\/\/\S+/)[0]);
    await page.waitForSelector('#prompt:enabled');
    assert(await page.locator('#working-path, #working-policy, .notice, .destination, .harness-actions').count()===0,
      'no rows above the composer');
    await openComposerMenu(page);
    await page.waitForSelector('#menu-folder-name:has-text("Alpha")');
    assert(await page.locator('#work-mode, #proposal').count()===0,'draft controls are gone');
    await page.click('#more');
    await page.fill('#prompt','alpha draft');
    await openComposerMenu(page);
    await page.click('#menu-folder');
    await page.click('.project-start[title$="Beta"]');
    await page.fill('#prompt','beta draft');
    fs.renameSync(beta,path.join(base,'.offline'));
    await page.reload();
    await page.waitForSelector('#panel:has-text("Choose project")');
    assert(await page.isDisabled('#send'));
    assert(await page.isDisabled('#prompt'));
    fs.renameSync(path.join(base,'.offline'),beta);
    await page.click('#panel button:has-text("Retry")');
    await page.waitForSelector('#prompt:enabled');
    await openComposerMenu(page);
    assert.equal(await page.textContent('#menu-folder-name'),beta);
    await page.click('#more');
    assert.equal(await page.inputValue('#prompt'),'beta draft');
    await openComposerMenu(page);
    await page.click('#menu-folder');
    await page.click('.project-start[title$="Alpha"]');
    assert.equal(await page.inputValue('#prompt'),'alpha draft');
    // The start page offers what the folder needs: general starters outside
    // git, the unfinished work inside it, and never Eve's own journals.
    await page.fill('#prompt','');
    await page.waitForSelector('#welcome-project:has-text("Alpha")');
    assert.equal(await page.locator('#suggestions button:has-text("changed files")').count(),0);
    require('child_process').execFileSync('git',['init','-q','-b','trunk',alpha]);
    for(const name of ['one.txt','two words.txt']) fs.writeFileSync(path.join(alpha,name),'x');
    fs.mkdirSync(path.join(alpha,'.eve-chat-x'));
    fs.writeFileSync(path.join(alpha,'.eve-chat-x','j'),'x');
    await page.reload();
    await page.click('#suggestions button:has-text("Review 2 changed files")');
    fs.rmSync(path.join(alpha,'.eve-chat-x'),{recursive:true});
    assert.match(await page.textContent('#welcome-note'),/^trunk\s+·\s+2 files changed/);
    assert.match(await page.inputValue('#prompt'),/uncommitted changes/);
    await page.setViewportSize({width:390,height:844});
    assert(await page.evaluate(()=>Math.abs(document.querySelector('#send').getBoundingClientRect().top-document.querySelector('#more').getBoundingClientRect().top)<6),'send stays on the control row');
    assert.deepEqual(launches,[]);
    for(const p of [alpha,beta]) assert(!fs.readdirSync(p).some(n=>n.startsWith('.eve-chat')));
    await page.close();
  } finally {
    web.kill();
    fs.rmSync(base,{recursive:true,force:true});
  }
}

async function runMultiProviderGeminiSmoke(browser){
  const oa=await startMockOpenAI();
  const gm=await startMockGemini();
  const appDir=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-multi-'));
  const projDir=path.join(appDir,'repo');
  const sessionRoot=path.join(projDir,'.eve-chat');
  fs.mkdirSync(projDir,{recursive:true});
  const credsPath=path.join(appDir,'credentials.env');
  fs.writeFileSync(
    credsPath,
    `EVE_PROVIDER_OPENAI_API_KEY=sk-multi-oa\nEVE_PROVIDER_OPENAI_BASE_URL=http://127.0.0.1:${oa.port}/v1\n`+
    `EVE_PROVIDER_GEMINI_API_KEY=AIza-multi-gm\nEVE_PROVIDER_GEMINI_BASE_URL=http://127.0.0.1:${gm.port}\n`,
    {mode:0o600}
  );
  const now=Math.floor(Date.now()/1000);
  fs.writeFileSync(path.join(appDir,'catalog-openai.json'),JSON.stringify({ids:['gpt-4o-mini','gpt-4o'],fetched_at:now,source:'loopback'}));
  fs.writeFileSync(path.join(appDir,'catalog-gemini.json'),JSON.stringify({ids:['gemini-2.5-flash'],fetched_at:now,source:'loopback'}));
  const env={
    ...process.env,
    HOME:appDir,
    EVE_CONFIG_FILE:path.join(appDir,'config'),
    EVE_PROJECT_CONFIG_FILE:path.join(appDir,'project-config'),
    EVE_CREDENTIALS_FILE:credsPath,
    EVE_WEB_STATE_DIR:path.join(appDir,'web-state'),
    EVE_NO_OPEN:'1'
  };
  execFileSync(eveBin,['exec','--demo','--session-root',sessionRoot,'--','seed'],{cwd:projDir,env});
  const webSrv=spawn(eveBin,['web',appDir,'--port','0'],{stdio:['ignore','pipe','inherit'],env});
  try {
    const [line]=await once(webSrv.stdout,'data');
    const [origin,token]=line.toString().match(/http:\/\/\S+/)[0].split('/#');
    const page=await browser.newPage({viewport:{width:1280,height:800}});
    page.setDefaultTimeout(10000);
    await page.goto(origin+'/#'+token);
    await page.waitForSelector('#prompt:enabled');
    await page.waitForSelector('#model:has-text("Select model")');
    assert.equal(await page.locator('#model .state-dot.done').count(),0);
    await page.locator('#model').click();
    // The menu stays inside the window, however little room it has.
    for(const height of [560,700,900]){
      const size=page.viewportSize();
      await page.setViewportSize({width:size.width,height});
      const at=await page.locator('#dock-menu').boundingBox();
      assert(at.y>=0 && at.y+at.height<=height,`menu ${JSON.stringify(at)} in ${height}`);
      await page.setViewportSize(size);
    }
    // The popover offers connected providers only; the catalog has the rest.
    await page.waitForSelector('#dock-menu .dock-option:has-text("Gemini 2.5 Flash")');
    assert.equal(await page.locator('#dock-menu .dock-option:has-text("Claude")').count(),0);
    await page.click('#dock-menu button:has-text("Browse all models")');
    await page.waitForSelector('#panel-title:has-text("All models")');
    await page.waitForSelector('#panel .provider-title:has-text("OpenAI")');
    await page.waitForSelector('#panel .provider-title:has-text("Gemini")');
    await page.waitForSelector('#panel .provider-title:has-text("Anthropic (Claude)")');
    await page.locator('#panel button.model-chip:has-text("Gemini 2.5 Flash")').click();
    await page.waitForSelector('dialog:not([open])',{state:'attached'});
    await page.waitForSelector('#model:has-text("gemini-2.5-flash")');
    await page.fill('#prompt','Route to Gemini from Chrome');
    await page.press('#prompt','Enter');
    await page.waitForSelector('article.assistant:has-text("Gemini routed from Chromium!")');
    await page.waitForSelector('#composer[data-state="completed"]');
    // The chat still names the model it was sent with.
    await page.waitForTimeout(600);
    assert.match(await page.locator('#model').innerText(),/gemini-2\.5-flash/);
    assert(gm.seen.some(u=>u.includes('gemini-2.5-flash:streamGenerateContent')),`expected gemini route, saw ${gm.seen}`);
    fs.mkdirSync(path.join(appDir,'second','.git'),{recursive:true});
    await page.click('#settings');
    await page.fill('input[placeholder^="provider/model"]','gemini/gemini-2.5-flash');
    await page.keyboard.press('Tab');
    await page.waitForSelector('.profile-form [role=status]:has-text("Saved")');
    await page.waitForSelector('.profile-card.active:has-text("gemini-2.5-flash")');
    await page.reload();
    await openComposerMenu(page);
    await page.click('#menu-folder');
    await page.click('.project-start[title$="second"]');
    await page.reload();
    await page.waitForSelector('#model:has-text("gemini-2.5-flash") .done');
    // Choosing a model is not choosing a tool mode, so that is still asked.
    await page.click('#save-mode');
    await page.waitForSelector('dialog:not([open])',{state:'attached'});
    await page.click('#projects .row:has-text("second") button[aria-label^="Manage"]');
    await page.fill('input[placeholder^="provider/model (e.g."]','openai/gpt-4o-mini');
    await page.click('button:has-text("Save project settings")');
    await page.waitForSelector('#model:has-text("gpt-4o-mini") .done');
    await page.click('#projects .row:has-text("second") button[aria-label^="Manage"]');
    await page.fill('input[placeholder^="provider/model (e.g."]','');
    await page.click('button:has-text("Save project settings")');
    await page.waitForSelector('#model:has-text("gemini-2.5-flash") .done');
    const before=gm.seen.length;
    await page.fill('#prompt','Profile route after project switch');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert(gm.seen.slice(before).some(u=>u.includes('gemini-2.5-flash:streamGenerateContent')));
    await page.click('#timeline button:last-child');
    await page.waitForSelector('.turn-settings:has-text("gemini-2.5-flash")');
    await page.click('.trace-facts summary');
    await page.waitForSelector('.trace-fact:has-text("gemini · gemini-2.5-flash")');
    await page.close();
  } finally {
    webSrv.kill();
    oa.srv.close();
    gm.srv.close();
    fs.rmSync(appDir,{recursive:true,force:true});
  }
}

async function runSubqAndPiBridgeSmoke(browser){
  let turn=0;
  const seenModels=[];
  const srv=http.createServer((req,res)=>{
    let body='';
    req.on('data',chunk=>{body+=chunk;});
    req.on('end',()=>{
      if(req.url.startsWith('/v1/models')){
        const known=req.headers['x-api-key']==='sk-ant-smoke-only';
        res.writeHead(known?200:401,{'Content-Type':'application/json'});
        res.end(JSON.stringify(known?{data:[{id:'claude-smoke-1',type:'model'}],has_more:false}:{error:{message:'bad key'}}));
      } else if(req.url.startsWith('/v1/chat/completions')){
        try { seenModels.push(JSON.parse(body).model); } catch {}
        if(turn===0){
          turn+=1;
          const sse=
            'data: {"choices":[{"delta":{"content":"SubQ Savant routed from Chromium!"},"finish_reason":null}]}\n\n'+
            'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'+
            'data: {"choices":[],"usage":{"prompt_tokens":6,"completion_tokens":5,"total_tokens":11}}\n\n'+
            'data: [DONE]\n\n';
          res.writeHead(200,{'Content-Type':'text/event-stream'});
          res.end(sse);
        } else {
          res.writeHead(401,{'Content-Type':'application/json'});
          res.end(JSON.stringify({error:{message:'Invalid bridged token check'}}));
        }
      } else {
        res.writeHead(404); res.end();
      }
    });
  });
  const port=await new Promise(resolve=>srv.listen(0,'127.0.0.1',()=>resolve(srv.address().port)));
  const appDir=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-subq-'));
  const projDir=path.join(appDir,'repo');
  const sessionRoot=path.join(projDir,'.eve-chat');
  fs.mkdirSync(projDir,{recursive:true});
  const credsPath=path.join(appDir,'credentials.env');
  fs.writeFileSync(credsPath,'',{mode:0o600});
  const subqKeyPath=path.join(appDir,'subq-key');
  fs.writeFileSync(subqKeyPath,'sk-smoke-subq-only\n',{mode:0o600});
  const piAuthPath=path.join(appDir,'pi-auth.json');
  fs.writeFileSync(piAuthPath,JSON.stringify({openrouter:{type:'api_key',key:'sk-smoke-or-only'}}),{mode:0o600});
  const piModelsPath=path.join(appDir,'pi-models.json');
  fs.writeFileSync(piModelsPath,JSON.stringify({
    providers:{
      subq:{baseUrl:`http://127.0.0.1:${port}/v1`,api:'openai-completions',models:[{id:'subq-savant-latest',name:'SubQ Savant Latest',reasoning:true}]},
      openrouter:{baseUrl:`http://127.0.0.1:${port}/v1`,api:'openai-completions',models:[{id:'meta/muse-ember-1.1:free'}]}
    }
  }));
  const env={
    ...process.env,
    HOME:appDir,
    EVE_CONFIG_FILE:path.join(appDir,'config'),
    EVE_PROJECT_CONFIG_FILE:path.join(appDir,'project-config'),
    EVE_CREDENTIALS_FILE:credsPath,
    EVE_SUBQ_KEY_FILE:subqKeyPath,
    EVE_PI_AUTH_FILE:piAuthPath,
    EVE_PI_MODELS_FILE:piModelsPath,
    EVE_WEB_STATE_DIR:path.join(appDir,'web-state'),
    EVE_NO_OPEN:'1'
  };
  execFileSync(eveBin,['exec','--demo','--session-root',sessionRoot,'--','seed'],{cwd:projDir,env});
  const webSrv=spawn(eveBin,['web',appDir,'--port','0'],{stdio:['ignore','pipe','inherit'],env});
  try {
    const [line]=await once(webSrv.stdout,'data');
    const [origin,token]=line.toString().match(/http:\/\/\S+/)[0].split('/#');
    const page=await browser.newPage({viewport:{width:1280,height:800}});
    page.setDefaultTimeout(10000);
    await page.goto(origin+'/#'+token);
    await page.waitForSelector('#prompt:enabled');
    await page.locator('#model').click();
    await page.click('#dock-menu button:has-text("Browse all models")');
    await page.waitForSelector('#panel-title:has-text("All models")');
    await page.waitForSelector('#panel .provider-title:has-text("SubQ (Savant)")');
    await page.waitForSelector('#panel .provider-title:has-text("OpenRouter")');
    await page.waitForSelector('#panel .provider-title:has-text("Anthropic (Claude)")');
    await page.fill('#panel input.model-filter','savant');
    await page.locator('#panel button.model-chip:has-text("SubQ Savant Latest")').click();
    await page.waitForSelector('dialog:not([open])',{state:'attached'});
    await page.waitForSelector('#model:has-text("subq-savant-latest")');
    await page.fill('#prompt','Test SubQ Savant');
    await page.press('#prompt','Enter');
    await page.waitForSelector('article.assistant:has-text("SubQ Savant routed from Chromium!")');
    await page.waitForSelector('#composer[data-state="completed"]');
    await page.fill('#prompt','Trigger 401 failure card');
    await page.press('#prompt','Enter');
    await page.waitForSelector('.card.provider-error:has-text("Provider error · subq")');
    await page.waitForSelector('.card.provider-error button:has-text("Configure provider")');
    await page.waitForSelector('.card.provider-error button:has-text("Switch model")');
    await page.waitForFunction(()=>{
      const s=document.getElementById('scroll');
      return s.scrollHeight-s.scrollTop-s.clientHeight<=6;
    });
    const errStyle=await page.evaluate(()=>{
      const el=document.querySelector('.card.provider-error');
      const cs=getComputedStyle(el);
      return {radius:cs.borderRadius,leftWidth:cs.borderLeftWidth,leftColor:cs.borderLeftColor};
    });
    assert.equal(errStyle.radius,'0px');
    assert.equal(errStyle.leftWidth,'2px');
    assert.equal(errStyle.leftColor,'rgb(248, 113, 113)');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'error.png')});
    assert.deepEqual(seenModels,['subq-savant-latest','subq-savant-latest']);
    await page.locator('.card.provider-error button:has-text("Configure provider")').first().click();
    // The error card opens the provider that failed, not the whole catalog.
    await page.waitForSelector('#panel-title:has-text("SubQ (Savant)")');
    await page.click('.connect-actions button:has-text("Back")');
    await page.click('.connect-tile:has-text("Anthropic (Claude)")');
    // A refused key is named and never saved; an accepted one is.
    await page.click('.connect-form summary');
    await page.fill('input[aria-label="Anthropic (Claude) endpoint URL"]',`http://127.0.0.1:${port}`);
    await page.fill('input[aria-label="Anthropic (Claude) API key"]','sk-ant-smoke-bad');
    await page.click('.connect-actions .primary');
    await page.waitForSelector('.connect-status.bad:has-text("refused this key (HTTP 401). Nothing was saved.")');
    assert(!fs.readFileSync(credsPath,'utf8').includes('sk-ant-smoke'));
    await page.fill('input[aria-label="Anthropic (Claude) API key"]','sk-ant-smoke-only');
    await page.click('.connect-actions .primary');
    await page.waitForSelector('.connect-models button:has-text("claude-smoke-1")');
    assert.equal(await page.locator('.connect-models button').count(),1);
    assert(!(await page.content()).includes('sk-ant-smoke-only'));
    await page.click('#close');
    await page.click('#settings');
    await page.click('#providers');
    await page.click('button[aria-label="Manage Anthropic (Claude)"]');
    await page.click('.connect-actions .danger');
    await page.waitForSelector('.connect-status:has-text("disconnected")');
    assert(!fs.readFileSync(credsPath,'utf8').includes('sk-ant-smoke'));
    await page.close();
  } finally {
    webSrv.kill();
    srv.close();
    fs.rmSync(appDir,{recursive:true,force:true});
  }
}

async function checkComposer(page) {
  const style=await page.evaluate(()=>{
    const composer=getComputedStyle(document.querySelector('#composer'));
    return {radius:composer.borderRadius, colors:[composer.borderColor]};
  });
  assert.equal(style.radius,'0px');
  for(const color of style.colors) assert(!/rgba?\((248, 113, 113|251, 191, 36)/.test(color),color);
}

async function checkTimelineColor(page,state,color){
  const viewport=page.viewportSize();
  await page.setViewportSize({width:390,height:460});
  const mark=page.locator('#timeline button:last-child[data-state="'+state+'"]');
  await mark.waitFor();
  await page.waitForFunction(([state,color])=>{
    const el=document.querySelector('#timeline button:last-child');
    return el?.dataset.state===state && getComputedStyle(el).color===color;
  },[state,color]);
  assert((await page.locator('#scroll').evaluate(el=>getComputedStyle(el).scrollbarColor)).includes('rgb(20, 184, 196)'));
  await page.setViewportSize(viewport);
}

async function runApprovalSmoke(browser){
  let release, arrived;
  const ready=new Promise(resolve=>{arrived=resolve;});
  const hold=new Promise(resolve=>{release=resolve;});
  const {srv,port}=await startMockOpenAI(()=>{arrived();return hold;});
  const appDir=fs.mkdtempSync(path.join(os.tmpdir(),'eve-web-appr-'));
  const projDir=path.join(appDir,'repo');
  const sessionRoot=path.join(projDir,'.eve-chat');
  fs.mkdirSync(projDir,{recursive:true});
  const credsPath=path.join(appDir,'credentials.env');
  fs.writeFileSync(credsPath,`EVE_PROVIDER_OPENAI_API_KEY=sk-smoke\nEVE_PROVIDER_OPENAI_BASE_URL=http://127.0.0.1:${port}/v1\n`,{mode:0o600});
  fs.writeFileSync(path.join(appDir,'catalog-openai.json'),JSON.stringify({ids:['gpt-4o-mini'],fetched_at:Math.floor(Date.now()/1000),source:'loopback'}));
  const env={
    ...process.env,
    HOME:appDir,
    EVE_CONFIG_FILE:path.join(appDir,'config'),
    EVE_PROJECT_CONFIG_FILE:path.join(appDir,'project-config'),
    EVE_CREDENTIALS_FILE:credsPath,
    EVE_WEB_STATE_DIR:path.join(appDir,'web-state'),
    EVE_NO_OPEN:'1'
  };
  execFileSync(eveBin,['exec','--session-root',sessionRoot,'--','/policy ask'],{cwd:projDir,env});
  const webSrv=spawn(eveBin,['web',appDir,'--port','0'],{stdio:['ignore','pipe','inherit'],env});
  try {
    const [line]=await once(webSrv.stdout,'data');
    const [origin,token]=line.toString().match(/http:\/\/\S+/)[0].split('/#');
    const page=await browser.newPage({viewport:{width:1280,height:800}});
    page.setDefaultTimeout(10000);
    let holdQueued=false, releaseQueued;
    const queuedGate=new Promise(resolve=>{releaseQueued=resolve;});
    await page.route('**/api/v0/prompt?*',async route=>{
      if(holdQueued && route.request().postData()==='queue race') await queuedGate;
      await route.continue();
    });
    await page.goto(origin+'/#'+token);
    await page.waitForSelector('#prompt:enabled');
    await page.waitForSelector('#settings[data-policy="ask"]');
    await page.fill('#prompt','run shell check');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#approval:visible');
    assert.equal(await page.getAttribute('#composer','data-state'),'waiting');
    await checkComposer(page);
    await checkTimelineColor(page,'waiting','rgb(251, 191, 36)');
    assert.equal(await page.locator('#approval .approval-root').textContent(),'Working directory · '+fs.realpathSync(projDir));
    const allowOnce=await page.locator('#approval .approve:not(.yolo)').elementHandle();
    await allowOnce.focus();
    await page.waitForResponse(r=>r.url().includes('/api/v0/run?'));
    await page.waitForResponse(r=>r.url().includes('/api/v0/events?'));
    assert(await allowOnce.evaluate(b=>b.isConnected && document.activeElement===b),'polling replaced the focused approval');
    const cardText=await page.locator('#approval').textContent();
    assert(cardText.includes('Eve wants to run a command') && cardText.includes('chrome_ok'),cardText);
    assert.equal(await page.locator('#approval .approval-card b').getAttribute('title'),'tool/shell');
    const overlap=await page.evaluate(()=>{
      const dockRect=document.getElementById('dock').getBoundingClientRect();
      const scrollRect=document.getElementById('scroll').getBoundingClientRect();
      const jb=document.getElementById('jump-bottom');
      const jbRect=jb.hidden?null:jb.getBoundingClientRect();
      return {dockTop:dockRect.top,scrollBottom:scrollRect.bottom,jbRect};
    });
    assert(overlap.scrollBottom<=overlap.dockTop+1,`scroll overlaps dock: ${JSON.stringify(overlap)}`);
    if(overlap.jbRect) assert(overlap.jbRect.bottom<=overlap.dockTop+1,`jump-bottom overlaps dock: ${JSON.stringify(overlap)}`);
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'approval.png')});
    await page.click('#settings');
    await page.click('#board');
    const parentApproval=page.locator('#panel .activity-approval .approval-card');
    await parentApproval.waitFor();
    assert.match(await parentApproval.innerText(),/chrome_ok/);
    await page.click('#close');
    const writes=[];
    page.on('request',r=>{
      if(r.method()==='POST' && /\/api\/v0\/(policy|model)\?/.test(r.url())) writes.push(r.url());
    });
    const createProfile=async name=>{
      await page.click('#settings');
      await page.fill('input[placeholder^="New profile name"]',name);
      await page.click('button:has-text("New profile")');
      await page.waitForSelector('.profile-card.active:has-text("'+name+'")');
    };
    await createProfile('Held');
    await page.click('#tools');
    assert.equal(await page.locator('button:has-text("Apply policy to this chat")').count(),0);
    await page.click('#close');
    await page.reload();
    await page.waitForSelector('#approval:visible');
    assert.equal(await page.getAttribute('#settings','data-policy'),'ask');
    assert.deepEqual(writes,[]);
    await page.fill('#prompt','queue during approval');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#queued:has-text("queue during approval")');
    assert.equal(await page.getAttribute('#composer','data-state'),'waiting');
    await page.reload();
    await page.waitForSelector('#approval:visible');
    await page.click('#queued button:has-text("Recall")');
    assert.equal(await page.inputValue('#prompt'),'queue during approval');
    await page.fill('#prompt','edited queue');
    await openComposerMenu(page);
    await page.click('#queue-next');
    await page.click('#more');
    await page.click('#queued button:has-text("Remove")');
    await page.fill('#prompt','queue race');
    await openComposerMenu(page);
    await page.click('#queue-next');
    await page.click('#more');
    await page.fill('#prompt','unsent while waiting');
    await page.click('#timeline button:last-child');
    const panelApproval=page.locator('#panel .activity-approval .approval-card');
    await panelApproval.waitFor();
    assert((await panelApproval.textContent()).includes('chrome_ok'));
    const approve=await panelApproval.locator('.approve:not(.yolo)').elementHandle();
    await approve.focus();
    await page.waitForResponse(r=>r.url().includes('/api/v0/events?'));
    assert(await approve.evaluate(b=>b.isConnected && b===document.activeElement));
    assert.equal(await page.inputValue('#prompt'),'unsent while waiting');
    await page.click('#close');
    holdQueued=true;
    const queuedRequest=page.waitForRequest(r=>r.method()==='POST' && r.url().includes('/api/v0/prompt?') && r.postData()==='queue race');
    await page.fill('#prompt','');
    await page.locator('#approval button:has-text("Approve & enable YOLO")').click();
    await queuedRequest;
    await page.locator('#queued button:has-text("Remove")').click();
    holdQueued=false;
    releaseQueued();
    await page.waitForSelector('article.user:has-text("queue race")');
    await page.waitForSelector('article.assistant:has-text("Approved in Chromium!")');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert.equal(await page.locator('#queued').textContent(),'');
    await page.waitForSelector('#settings[data-policy="allow-explicit"]');
    await page.locator('#more').click();
    await page.locator('#open-settings').click();
    await page.locator('#tools').click();
    await page.waitForSelector('#panel .policy-card button.selected:has-text("YOLO")');
    await page.waitForSelector('#settings-nav #tools[aria-current="page"]');
    assert.equal(await page.locator('#settings-nav button[aria-current="page"]').getAttribute('id'),'tools');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'settings-tools.png')});
    await page.locator('#close').click();
    const summaries=await page.locator('#events details summary').allTextContents();
    assert(summaries.some(s=>s.startsWith('Ran')&&s.includes('chrome_ok')),summaries.join('\n'));

    await page.click('#timeline button:nth-last-child(2)');
    await page.click('.trace-facts summary');
    await page.waitForSelector('.trace-fact:has-text("chrome_ok")');
    const details=await page.locator('.trace-rows').innerText();
    assert.match(details,/tool\/shell · admitted/);
    assert.match(details,/output · .*chrome_ok/);
    assert.match(details,/call · tool\/shell · .*done · [0-9]+ ms/);
    assert.match(details,/approval · .*tool\/shell/);
    await page.click('#close');

    // Hold the provider before its first tool request in this turn.
    await page.fill('#prompt','hold until policy changes');
    await page.waitForSelector('#send:enabled[aria-label="Send message"]');
    await page.press('#prompt','Enter');
    let deadline;
    try {
      await Promise.race([ready,new Promise((_,reject)=>{
        deadline=setTimeout(()=>reject(new Error('Provider request missing')),15000);
      })]);
    } finally {clearTimeout(deadline);}
    await page.locator('#more').click();
    await page.locator('#open-settings').click();
    await page.locator('#tools').click();
    const change=page.waitForResponse(r=>r.url().includes('/api/v0/policy?'));
    await page.locator('#panel .policy-card button:has-text("Deny tools")').click();
    const receipt=await (await change).json();
    assert.equal(receipt.active_policy,'allow-explicit');
    assert.equal(receipt.next_policy,'deny');
    release();
    await page.waitForSelector('#composer[data-state="interrupted"]');
    await page.waitForSelector('#settings[data-policy="deny"]');
    await checkComposer(page);
    assert(!fs.existsSync(path.join(projDir,'held-marker')));
    await page.reload();
    await page.waitForSelector('#settings[data-policy="deny"]');
    await page.waitForSelector('#composer[data-state="interrupted"]');
    writes.length=0;
    const badge=await page.textContent('#model');
    await page.fill('#prompt','private draft');
    await createProfile('Idle');
    await page.fill('input[placeholder^="provider/model"]','gemini/gemini-2.5-flash');
    await page.keyboard.press('Tab');
    await page.waitForSelector('.profile-form [role=status]:has-text("Saved")');
    await page.waitForSelector('.profile-card.active:has-text("gemini-2.5-flash")');
    await page.click('.profile-card:has-text("Held") button:has-text("Switch")');
    await page.waitForSelector('.profile-card.active:has-text("Held")');
    await page.click('button:has-text("Delete profile")');
    await page.waitForSelector('.profile-card:has-text("Held")',{state:'detached'});
    await page.reload();
    await page.waitForSelector('#composer[data-state="interrupted"]');
    assert.equal(await page.getAttribute('#settings','data-policy'),'deny');
    assert.equal(await page.textContent('#model'),badge);
    assert.equal(await page.inputValue('#prompt'),'private draft');
    assert.deepEqual(writes,[]);
    await page.click('#settings');
    await page.click('#tools');
    await page.click('button:has-text("Apply policy to this chat · Deny → YOLO")');
    await page.waitForSelector('#settings[data-policy="allow-explicit"]');
    assert.equal(writes.length,1);
    const original='Historical failure '+ 'long prompt '.repeat(12)+'end';
    // The turn before this one was stopped, so it reads as failed too: wait
    // for the new marker, not for any failed one.
    const failureIndex=await page.locator('#timeline button').count()+1;
    const failureMark='#timeline button:nth-child('+failureIndex+')';
    await page.fill('#prompt',original);
    await page.press('#prompt','Enter');
    await page.waitForSelector(failureMark+'[data-state="failed"]');
    await page.waitForSelector('#composer[data-state="failed"]');
    await page.fill('#prompt','continue with partial reply');
    await page.press('#prompt','Enter');
    await page.waitForSelector('#composer[data-state="partial"]');
    await page.reload();
    await page.waitForSelector('#composer[data-state="partial"]');
    await page.click('#timeline button:last-child');
    const card=page.locator('.turn-trace-header');
    await card.getByText(/reply hit the output limit/).waitFor();
    await page.waitForSelector('article.assistant:has-text("Partial in Chromium")');
    await page.click('#close');
    await page.fill('#prompt','preserve this draft');
    // A trace that fails to load once offers another try.
    await page.route('**/api/v0/trace?*',route=>route.fulfill({status:500,contentType:'application/json',body:'{"error":"trace refused once"}'}),{times:1});
    await page.click(failureMark);
    const action=name=>card.getByRole('button',{name,exact:true});
    assert(await action('Retry prompt').isDisabled());
    assert(await action('Restore prompt').isDisabled());
    await page.click('.trace-facts summary');
    await card.getByText('trace refused once').waitFor();
    await action('Try again').click();
    await page.waitForSelector('.trace-fact:has-text("provider"):has-text("failing")').catch(async error=>{
      console.error('trace panel showed:',await card.textContent());
      throw error;
    });
    assert(!(await card.innerText()).includes('output limit'));
    await page.click('#close');
    assert.equal(await page.inputValue('#prompt'),'preserve this draft');
    await page.fill('#prompt','');
    await page.click(failureMark);
    await action('Restore prompt').click();
    assert.equal(await page.inputValue('#prompt'),original);
    await page.fill('#prompt','');
    await page.click(failureMark);
    await action('Retry prompt').click();
    await page.waitForSelector('#composer[data-state="completed"]');
    await page.reload();
    await page.waitForSelector('#timeline button:nth-child('+(failureIndex+2)+')');
    const prompts=await page.locator('article.user').allTextContents();
    assert.equal(prompts.filter(t=>t.includes(original)).length,2);
    await page.click(failureMark);
    const fork=page.waitForResponse(r=>r.url().includes('/api/v0/branch?'));
    await action('Branch here').click();
    const response=await fork;
    assert.equal((await response.json()).upto,Number(new URL(response.url()).searchParams.get('upto')));
    await page.waitForSelector('#timeline button:nth-child('+(failureIndex+1)+')',{state:'detached'});
    await page.waitForSelector(failureMark);
    assert.equal(await page.locator('#timeline button').count(),failureIndex);
    await page.close();
  } finally {
    release();
    webSrv.kill();
    srv.close();
    fs.rmSync(appDir,{recursive:true,force:true});
  }
}

async function runCodingSmoke(browser) {
  const capture=async(page,name)=>{if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,name+'.png')});};
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'eve-coding-web-'));
  const repo=path.join(home,'repo');
  fs.mkdirSync(repo);
  const creds=path.join(home,'credentials.env');
  const env={...process.env,HOME:home,EVE_NO_OPEN:'1',EVE_CREDENTIALS_FILE:creds,
    EVE_CONFIG_FILE:path.join(home,'config'),EVE_PROJECT_CONFIG_FILE:path.join(home,'project-config'),
    EVE_WEB_STATE_DIR:path.join(home,'web-state'),GIT_CONFIG_NOSYSTEM:'1'};
  const file=name=>path.join(repo,name);
  const write=(name,body)=>fs.writeFileSync(file(name),body);
  const read=name=>fs.readFileSync(file(name),'utf8');
  const git=(...args)=>execFileSync('git',args,{cwd:repo,env});
  const tool=(name,args)=>({tool_calls:[{index:0,id:'step-'+step,function:{name,arguments:JSON.stringify(args)}}]});
  const edit=name=>tool('fs/edit',{path:name,expected:'before',replacement:'after'});
  const check=()=>tool('bash/run',{command:'grep -qx after left.txt && grep -qx after right.txt && printf verified_pair'});
  let step=0, failure, workerStarted;
  const started=new Promise(resolve=>{workerStarted=resolve;});
  const plan=[
    ()=>tool('fs/read',{path:'left.txt'}),
    ()=>tool('fs/read',{path:'right.txt'}),
    ()=>edit('left.txt'),
    ()=>check(),
    messages=>{
      assert(messages.some(m=>m.role==='tool' && m.content.includes('exit-status(1)')),'missing failed check');
      return {content:'Right file still needs correction'};
    },
    ()=>edit('right.txt'),
    ()=>check(),
    messages=>{
      assert(messages.some(m=>m.role==='tool' && m.content.includes('verified_pair')),'missing successful verification');
      return {content:'Both files verified'};
    },
    messages=>{
      assert(messages.some(m=>m.role==='assistant' && m.content==='Both files verified'),'missing previous reply');
      return {content:'Resumed without editing'};
    }
  ];
  const srv=http.createServer((req,res)=>{
    let body='';
    req.on('data',chunk=>{body+=chunk;});
    req.on('end',()=>{
      if(req.url.startsWith('/v1/models')){
        res.writeHead(200,{'Content-Type':'application/json'});
        return res.end(JSON.stringify({object:'list',data:[{id:'gpt-4o-mini',object:'model'}]}));
      }
      try {
        if(step===plan.length){ step++; workerStarted(); return; } // Hold until Stop disconnects.
        const delta=step===plan.length+1 ? {content:'Worker evidence after resume'} : plan[step++](JSON.parse(body).messages);
        const frame=(delta,finish_reason)=>'data: '+JSON.stringify({choices:[{delta,finish_reason}]})+'\n\n';
        res.writeHead(200,{'Content-Type':'text/event-stream'});
        res.end(frame(delta,null)+frame({},delta.tool_calls?'tool_calls':'stop')+'data: [DONE]\n\n');
      } catch(err) { failure=err;res.writeHead(400);res.end('Fixture mismatch'); }
    });
  });
  let web;
  try {
    await new Promise(resolve=>srv.listen(0,'127.0.0.1',resolve));
    fs.writeFileSync(creds,'EVE_PROVIDER_OPENAI_API_KEY=sk-smoke\nEVE_PROVIDER_OPENAI_BASE_URL=http://127.0.0.1:'+srv.address().port+'/v1\n',{mode:0o600});
    fs.writeFileSync(path.join(home,'catalog-openai.json'),JSON.stringify({ids:['gpt-4o-mini'],fetched_at:Math.floor(Date.now()/1000),source:'loopback'}));
    git('init','-q');
    write('left.txt','before\n');write('right.txt','before\n');
    write('operator.txt','staged\n');git('add','operator.txt');write('operator.txt','unstaged\n');
    const index=fs.readFileSync(file('.git/index'));
    web=spawn(eveBin,['web',repo,'--port','0'],{env,cwd:repo,stdio:['ignore','pipe','inherit']});
    const [line]=await once(web.stdout,'data');
    const page=await browser.newPage();
    await page.goto(line.toString().match(/http:\/\/\S+/)[0]);
    const mode=page.locator('.setup-option input:checked');
    await mode.waitFor();
    assert.equal(await mode.inputValue(),'allow-explicit');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'setup.png')});
    await page.check('.setup-option input[value="ask"]');
    await page.click('#save-mode');
    await page.waitForSelector('#settings[data-policy="ask"]');
    await page.click('#more');
    await page.click('#open-settings');
    await page.click('#board');
    await page.waitForSelector('#panel:has-text("Durable handoff journal")');
    await page.waitForSelector('#panel:has-text("No worker tasks recorded")');
    await page.reload();
    await page.waitForSelector('#settings[data-policy="ask"]');
    assert.equal(await page.locator('dialog[open]').count(),0);
    const setup=async value=>{
      await page.click('#settings');
      await page.click('#tools');
      await page.click('button:has-text("Default for new chats")');
      await page.check('.setup-option input[value="'+value+'"]');
      await page.click('#save-mode');
      await page.waitForSelector('dialog[open]',{state:'detached'});
    };
    await setup('deny');
    await page.waitForSelector('#settings[data-policy="deny"]');
    await setup('allow-explicit');
    await page.waitForSelector('#settings[data-policy="allow-explicit"]');
    for(const [prompt,reply,state] of [
      ['Start the fix and run the check','Right file still needs correction','failed'],
      ['Correct the other file and verify','Both files verified','completed'],
      ['Resume the session','Resumed without editing','completed']
    ]){
      await page.waitForSelector('#prompt:enabled');
      await page.fill('#prompt',prompt);
      await page.waitForSelector('#send:enabled[aria-label="Send message"]');
      await page.press('#prompt','Enter');
      try {
        await page.waitForSelector('article.assistant:has-text("'+reply+'")');
        await page.waitForSelector('#composer[data-state="'+state+'"]');
      } catch(err) {
        throw failure || new Error('Step '+step+' · '+await page.locator('#status').textContent()+' · '+err.message);
      }
      if(state==='failed'){
        await checkComposer(page);
        await checkTimelineColor(page,'failed','rgb(248, 113, 113)');
        assert(await page.locator('#status-wrap').isHidden());
        await page.click('#settings');
        await page.click('#journal');
        await page.waitForSelector('#panel .provider-error');
        await page.click('#close');
      }
      assert.equal(read('left.txt'),'after\n');
      assert.equal(read('right.txt'),state==='failed'?'before\n':'after\n');
      assert.equal(read('operator.txt'),'unstaged\n');
      assert.deepEqual(fs.readFileSync(file('.git/index')),index);
      if(state==='failed'){
        const exited=once(web,'exit');
        web.kill();
        await exited;
        web=spawn(eveBin,['web',repo,'--port','0'],{env,cwd:repo,stdio:['ignore','pipe','inherit']});
        const [next]=await once(web.stdout,'data');
        await page.goto(next.toString().match(/http:\/\/\S+/)[0]);
        await page.waitForSelector('article.assistant:has-text("Right file still needs correction")');
      } else if(step===8) await page.reload();
    }
    assert.equal(step,plan.length);
    write('operator.txt','concurrent change\n');
    await page.reload();
    for (const [i,name] of ['left.txt','right.txt',null].entries()) {
      await page.click(`#timeline button:nth-child(${i+1})`);
      const receipts=page.locator('.turn-trace-header .edit-receipt');
      assert.equal(await receipts.count(),name?1:0);
      if(name){
        assert((await receipts.locator('summary').textContent()).includes(name));
        await receipts.locator('summary').click();
        assert.equal(await receipts.locator('pre').innerText(),'- before\n+ after');
      }
      await page.click('#close');
    }

    // DSH-003: the trace lens narrows one turn, keeps sequence numbers, and
    // counts what it hides instead of dropping it silently.
    await page.click('#timeline button:nth-child(2)');
    const trace=page.locator('.turn-trace-header .trace-facts');
    await trace.locator('summary').click();
    await page.waitForSelector('.turn-trace-header .trace-count:has-text("facts in You #2")');
    assert.equal(await trace.locator('.trace-count').textContent().then(t=>/facts in You #2$/.test(t.trim())),true,'unfiltered count names the turn and its scope');
    const allFacts=await trace.locator('.trace-fact').count();
    assert(allFacts>0,'turn 2 records facts');
    assert.equal(await trace.locator('.trace-fact').first().textContent().then(t=>/^#\d+ · [a-z]+ · /.test(t.trim())),true,'every frame keeps its sequence number');
    await capture(page,'trace-filter-all');
    await trace.locator('.trace-kind').selectOption('edit');
    await page.waitForSelector('.turn-trace-header .trace-count:has-text("hidden by the filter")');
    const editKinds=await trace.locator('.trace-fact').allTextContents();
    assert(editKinds.every(t=>t.includes(' · edit · ')),'kind filter shows only edits: '+editKinds.join('|'));
    assert((await trace.locator('.trace-count').textContent()).includes(`${allFacts-editKinds.length} hidden`),'hidden frames are counted');
    await capture(page,'trace-filter-kind');
    await trace.locator('.trace-text').fill('no-such-fact-anywhere');
    await page.waitForSelector('.turn-trace-header .trace-count:has-text("No facts in You #2 match")');
    assert((await trace.locator('.trace-count').textContent()).includes('hidden by it'),'an empty result still reports what it hid');
    assert.equal(await trace.locator('.trace-fact').count(),0);
    await capture(page,'trace-filter-empty');
    await trace.getByRole('button',{name:'Clear filter'}).click();
    // The empty message also mentions "facts in You #2", so wait for the
    // unfiltered shape rather than a substring of the filtered one.
    await page.waitForFunction(()=>/^\d+ facts in You #2$/.test(document.querySelector('.turn-trace-header .trace-count')?.textContent?.trim()||''));
    assert.equal(await trace.locator('.trace-fact').count(),allFacts,'clearing restores every frame');
    assert.equal(await trace.locator('.trace-kind').inputValue(),'');
    assert.equal(await trace.locator('.trace-text').inputValue(),'');
    await page.click('#close');
    const openTask=async()=>{
      await page.click('#timeline button:nth-child(2)');
      await page.getByRole('button',{name:'Workers & tasks',exact:true}).filter({visible:true}).last().click();
    };
    await openTask();
    await page.waitForSelector('#panel form:not([inert])');
    for(const name of ['brief','criteria']){
      const field=page.locator('#panel form [name='+name+']');
      assert(await field.evaluate(el=>parseFloat(getComputedStyle(el).borderTopWidth)>0),name+' needs a visible field boundary');
    }
    await capture(page,'board-task-controls');
    const task=page.locator('.board-task');
    const act=name=>task.getByRole('button',{name,exact:true}).click({timeout:5000});
    const settle=async state=>{
      for(let n=0;n<40;n++){
        await page.getByText('Refresh board',{exact:true}).click();
        await page.waitForSelector('#panel .board-task:not([inert] *)');
        if((await task.locator('b').first().innerText()).includes('· '+state+' ·')) return;
      }
      throw Error('Expected '+state+': '+await task.innerText());
    };
    await page.fill('#panel [name=brief]','Check the corrected pair');
    await page.fill('#panel [name=criteria]','Report findings');
    await page.click('#panel form button');
    await act('Start');
    let timer;
    try { await Promise.race([started,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error('Worker did not start')),10000);})]); }
    finally { clearTimeout(timer); }
    await act('Stop');
    await settle('interrupted');
    assert.equal(await task.getByText('Approve',{exact:true}).count(),0);
    await act('Resume');
    await settle('review');
    await task.locator('summary').click();
    await act('Inspect worker journal');
    await task.locator('.board-facts').getByText(/Board task 1 attempt 2/).waitFor({timeout:5000});
    await capture(page,'board-review-gate');
    await task.locator('[name=rationale]').fill('Checked worker evidence');
    await act('Approve');
    await settle('accepted');
    await capture(page,'board-accepted');
    await page.reload();
    await openTask();
    await task.locator('b').filter({hasText:/· accepted ·/}).waitFor();
    assert((await task.textContent()).includes('Checked worker evidence'));
    await page.click('#close');
    assert.equal(read('operator.txt'),'concurrent change\n');
    assert.deepEqual(fs.readFileSync(file('.git/index')),index);
    // About names the folder the session runs in and the build.
    await page.click('#settings');
    await page.click('#about');
    await page.waitForSelector('#panel .about-rows');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'about.png')});
    const aboutText=await page.locator('#panel').innerText();
    assert(aboutText.includes(fs.realpathSync(repo)) || aboutText.includes(repo),'about names the folder: '+aboutText);
    assert(/\bMIT\b/.test(aboutText),'about names the license');
    assert.equal(await page.locator('#panel .about-link').count(),3);
    assert.equal(await page.getAttribute('#about','aria-current'),'page');
    await page.click('#close');
    // Draft and Review proposal are not offered in the composer any more;
    // the host-side contract stays covered by crates/eve-cli/tests/web.rs.
    assert.equal(await page.locator('#proposal, #work-mode, [id="proposal-text"]').count(),0,
      'draft controls stay out of the composer');
    await setup('deny');
    assert.equal(await page.getAttribute('#settings','data-policy'),'allow-explicit');
    await page.click('#new-session');
    await page.waitForSelector('#settings[data-policy="deny"]');
    await page.close();
  } finally {
    if(web) web.kill();
    srv.close();
    fs.rmSync(home,{recursive:true,force:true});
  }
}


// A brand-new install: no key anywhere. The first screen has to say the
// one thing to do, and must not offer four starter prompts that cannot
// run — that was the old first run, a composer that silently did nothing.
// DSH-015: the composer's `@` picker offers project files and recent chats,
// inserts an explicit reference, and a reference the host cannot resolve is
// refused beside the composer instead of being sent as a guess.
async function runMentionSmoke(browser){
  const capture=async(page,name)=>{if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,name+'.png')});};
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'eve-mention-web-'));
  const repo=path.join(home,'repo');
  fs.mkdirSync(path.join(repo,'src'),{recursive:true});
  fs.writeFileSync(path.join(repo,'notes.txt'),'hello notes\n');
  fs.writeFileSync(path.join(repo,'src','lib.rs'),'fn main() {}\n');
  // A spaced directory, as a docs tree or a screenshot folder has: the
  // bare mention token stops at the gap, so the picker has to insert the
  // quoted spelling and the submit has to accept exactly that text.
  fs.mkdirSync(path.join(repo,'docs dir'),{recursive:true});
  fs.writeFileSync(path.join(repo,'docs dir','guide.md'),'quoted mentions work\n');
  const env={...process.env,HOME:home,EVE_NO_OPEN:'1',EVE_CREDENTIALS_FILE:path.join(home,'credentials.env'),
    EVE_CONFIG_FILE:path.join(home,'config'),EVE_PROJECT_CONFIG_FILE:path.join(home,'project-config'),
    EVE_WEB_STATE_DIR:path.join(home,'web-state'),GIT_CONFIG_NOSYSTEM:'1'};
  // Two chats, seeded through the same binary: the picker offers the one
  // that is not being written in.
  for(const key of ['.eve-chat','.eve-chat-2']){
    execFileSync(eveBin,['exec','--demo','--session-root',path.join(repo,key),'--','seed this chat'],{cwd:repo,env});
  }
  let web;
  try {
    web=spawn(eveBin,['web',repo,'--port','0','--demo'],{env,cwd:repo,stdio:['ignore','pipe','inherit']});
    const [line]=await once(web.stdout,'data');
    const page=await browser.newPage({viewport:{width:1280,height:900}});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    await page.goto(line.toString().match(/http:\/\/\S+/)[0]);
    // The workspace has to be the one with the chats on disk, so let the
    // picker answer for the project the page selected.
    await page.waitForSelector('#prompt:enabled');

    // 1. Both sources are offered, named by kind.
    await page.click('#prompt');
    await page.type('#prompt','@');
    await page.waitForSelector('#mentions');
    await page.waitForSelector('#mentions .mention-group:has-text("Files")');
    await page.waitForSelector('#mentions .mention-group:has-text("Chats")');
    await page.waitForSelector('#mentions .mention-option:has-text("@notes.txt")');
    // Either seeded chat can be most recent. Only its sibling is offered.
    const currentChat=await page.evaluate(()=>history.state.session);
    const sibling=currentChat==='.eve-chat-2'?'.eve-chat':'.eve-chat-2';
    assert((await page.locator('#mentions .mention-option').allTextContents()).some(t=>t.includes('@'+sibling)));
    await capture(page,'mentions-open');

    // Enter can come before the list has caught up with the typing: the
    // pick is one that fits the text, and replaces all of it.
    const hasty=await page.evaluate(()=>{
      const input=document.querySelector('#prompt');
      input.setRangeText('not',1,1,'end');
      input.dispatchEvent(new Event('input'));
      input.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',cancelable:true}));
      return input.value;
    });
    assert.equal(hasty,'@notes.txt ','a hasty pick leaves no letters behind');
    await page.fill('#prompt','');
    await page.type('#prompt','@');
    await page.waitForSelector('#mentions .mention-option:has-text("@notes.txt")');

    // 2. Typing narrows it, and picking inserts an explicit reference.
    await page.type('#prompt','not');
    // The list is fetched while typing, so wait for the narrowed answer
    // rather than for the previous one to disappear.
    await page.waitForFunction(()=>document.querySelectorAll('#mentions .mention-option').length===1);
    assert.equal(await page.locator('#mentions .mention-option:has-text("@notes.txt")').count(),1,'one file matches "not"');
    assert.equal(await page.locator('#mentions .mention-group').count(),1,'a filtered list names only the source it found');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#mentions',{state:'detached'});
    assert.equal(await page.inputValue('#prompt'),'@notes.txt ','picking inserts the reference and a separator');
    await capture(page,'mentions-picked');

    // 3. Submitting resolves it: the demo echo carries the fenced block,
    // so the transcript shows the reference having become content.
    await page.type('#prompt','summarize');
    await page.waitForSelector('#send:enabled[aria-label="Send message"]');
    await page.keyboard.press('Enter');
    // Both seed turns already contain "demo: echo". Wait for this file
    // and for Enter to mean Send again before starting the spaced pick.
    await page.waitForSelector('article.assistant:has-text("hello notes")',{timeout:20000});
    await page.waitForSelector('#composer[data-state="completed"]');
    await page.waitForSelector('#events :has-text("@notes.txt summarize")');
    await capture(page,'mentions-resolved');

    // 3b. A spaced path is offered and its picked text submits: the
    // insert is the grammar's own quoted spelling, not the display path.
    await page.fill('#prompt','');
    await page.type('#prompt','@docs');
    await page.waitForSelector('#mentions .mention-option:has-text("@docs dir/guide.md")');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#mentions',{state:'detached'});
    assert.equal(await page.inputValue('#prompt'),'@"docs dir/guide.md" ','the spaced pick inserts the quoted form');
    await capture(page,'mentions-spaced-picked');
    await page.type('#prompt','summarize');
    await page.waitForSelector('#send:enabled[aria-label="Send message"]');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#events :has-text("quoted mentions work")',{timeout:20000});
    await page.waitForFunction(()=>document.querySelector('#composer')?.dataset.state!=='running');
    await capture(page,'mentions-spaced-resolved');

    // 4. A reference the host cannot resolve is refused with its own name,
    // and the prompt is kept: nothing was sent, so nothing is lost.
    // Wait for the previous run to leave the composer first: Enter during
    // a live run is a stop request, not a new prompt.
    await page.waitForFunction(()=>document.querySelector('#composer')?.dataset.state!=='running');
    await page.fill('#prompt','recap @missing.txt');
    await page.keyboard.press('Enter');
    await page.waitForSelector('#status:has-text("@missing.txt: cannot read file")');
    assert.equal(await page.inputValue('#prompt'),'recap @missing.txt','a refused reference keeps the prompt');
    await capture(page,'mentions-refused');
    assert.deepEqual(errors,[]);
  } finally {
    if(web){web.kill('SIGKILL');await once(web,'exit').catch(()=>{});}
    fs.rmSync(home,{recursive:true,force:true});
  }
}

async function runFirstRunSmoke(browser){
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'eve-firstrun-'));
  const proj=path.join(home,'proj');
  fs.mkdirSync(proj);
  const piDir=path.join(home,'.pi','agent');
  fs.mkdirSync(piDir,{recursive:true});
  fs.writeFileSync(path.join(piDir,'auth.json'),JSON.stringify({openrouter:{type:'api_key',key:'sk-smoke-pi-home'}}),{mode:0o600});
  const ocDir=path.join(home,'.local','share','opencode');
  fs.mkdirSync(ocDir,{recursive:true});
  fs.writeFileSync(path.join(ocDir,'auth.json'),JSON.stringify({
    openrouter:{type:'api',key:'sk-smoke-oc-home'},'opencode-go':{type:'api',key:'sk-smoke-oc-home'},
    openai:{type:'oauth',access:'sk-smoke-oc-home',refresh:'x',expires:4102444800000}}),{mode:0o600});
  const env={...process.env,HOME:home,EVE_NO_OPEN:'1',EVE_CONFIG_FILE:path.join(home,'config'),
    EVE_PROJECT_CONFIG_FILE:path.join(home,'project-config'),
    EVE_WEB_STATE_DIR:path.join(home,'web-state')};
  delete env.EVE_CREDENTIALS_FILE;
  delete env.XDG_DATA_HOME;
  const srv=spawn(eveBin,['web',proj,'--port','0'],{env,stdio:['ignore','pipe','inherit']});
  try {
    const [line]=await once(srv.stdout,'data');
    const page=await browser.newPage({viewport:{width:1440,height:900}});
    page.setDefaultTimeout(15000);
    await page.goto(line.toString().match(/http:\/\/\S+/)[0]);
    await page.waitForSelector('#first-run:not([hidden])');
    const card=await page.locator('#first-run').innerText();
    assert.match(card,/Connect a provider to start/);
    assert.match(card,/leaves this machine/);
    assert.match(card,/credentials\.env/);
    // One voice, not two: the pill stays out of the card's way.
    assert.equal(await page.locator('#welcome-pill').isVisible(),false);
    // And no starter prompts that would fail on send.
    assert.equal(await page.locator('#suggestions').isVisible(),false);
    await page.locator('#first-run button:has-text("Connect a provider")').click();
    await page.waitForSelector('.connect-tile:has-text("Ollama")');
    // A login another tool keeps is offered, never taken: using it is one
    // click, its key never reaches the page, and it can be dropped again.
    // Two tools with a login for one provider share its row, and OpenCode's
    // ChatGPT sign-in is not offered.
    const shared=page.locator('button[aria-label="Use your Pi login for OpenRouter"]');
    assert.equal(await shared.count(),1);
    assert.equal(await page.locator('.shared-row').count(),2);
    assert.deepEqual(await page.locator('.shared-row:has-text("OpenRouter") button').allInnerTexts(),['Pi','OpenCode']);
    assert.equal(await page.locator('.connect-shared button:has-text("Use all 2")').count(),1);
    assert.equal(await page.locator('.connect-tile:has-text("OpenRouter")').count(),0);
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'shared-login.png')});
    await shared.click();
    await page.waitForSelector('.connect-status:has-text("Eve now uses your Pi login")');
    await page.click('#close');
    // Connected now, so the card asks for the one thing still missing.
    await page.waitForSelector('#first-run:has-text("Choose a model to start") button:has-text("Choose a model")');
    await page.click('#settings');
    await page.click('#providers');
    await page.click('.setting-row:has-text("Pi login") button:has-text("Stop using")');
    await page.waitForSelector('.setting-row:has-text("not used by Eve")');
    assert(!/sk-smoke-(pi|oc)-home/.test(await page.content()));
    await page.click('#close');
    await page.waitForSelector('#first-run:not([hidden])');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'first-run.png')});
    await page.close();
  } finally { srv.kill(); fs.rmSync(home,{recursive:true,force:true}); }
}

// The Rust board tests exercise live child ownership. These synthetic rows
// keep state, long identifiers and approval content reproducible on screen.
async function checkBusyBoard(page) {
  const tasks=Array.from({length:24},(_,i)=>{
    const state=i===22?'running':i%3===0?'blocked':'accepted';
    const row={id:i+1,turn:2,brief:'Review module '+(i+1),criteria:'Verify tests',state,
      gate:'human',attempt:1,revision:3,child_key:'.eve-chat-board-'+String(i).padStart(32,'0'),
      child_session:'chat',event_start:1,event_end:12,evidence:state==='accepted'?12:0};
    return {...row,history:[row],approval:i===22?{run:37,question:{
      qid:'question-23',tool:'tool/shell',scope:'Allow once',detail:'printf fixture',reason:'Ask policy'
    }}:null};
  });
  const route='**/api/v0/board?*';
  const decisions=[];
  await page.route(route,async r=>{
    if(r.request().method()==='POST') decisions.push(r.request().postDataJSON());
    await r.fulfill({json:{tasks,workers:[]}});
  });
  try {
    await page.click('#settings');
    await page.click('#board');
    await page.waitForSelector('[data-task="24"]');
    const filter=page.getByLabel('Filter by state');
    const search=page.getByLabel('Find tasks or workers');
    for(const width of [1440,390]){
      await page.setViewportSize({width,height:844});
      await filter.selectOption('blocked');
      await search.fill('module');
      assert.equal(await page.locator('.board-task:visible').count(),8);
      await search.press('ArrowDown');
      await page.keyboard.press('End');
      await page.keyboard.press('Enter');
      assert(await page.locator('[data-task="22"] details[open] summary:focus').count());
      await page.keyboard.press('Enter');
      await page.keyboard.press('Home');
      await page.keyboard.press('ArrowUp');
      assert(await search.evaluate(el=>el===document.activeElement));
      await page.getByText('Find approval',{exact:true}).click();
      const card=page.locator('[data-task="23"]');
      assert.equal(await page.locator('.board-task:visible').count(),1);
      assert.equal(await card.locator('.yolo').count(),0);
      await card.locator('.deny').focus();
      await card.locator('.approval-card').scrollIntoViewIfNeeded();
      const layout=await card.evaluate(el=>{
        const box=s=>document.querySelector(s).getBoundingClientRect();
        const approve=box('.board-task .approve'), deny=box('.board-task .deny');
        const panel=document.querySelector('#panel');
        return [panel.scrollWidth<=panel.clientWidth,approve.top>=box('.board-toolbar').bottom,
          deny.bottom<=innerHeight,approve.right<=deny.left || approve.bottom<=deny.top,
          getComputedStyle(el).borderLeftColor, getComputedStyle(el.querySelector('.approve')).backgroundColor];
      });
      assert.deepEqual(layout,[true,true,true,true,'rgb(251, 191, 36)','rgb(20, 184, 196)'],'approval layout at '+width);
      // Sample inside the fill, clear of text and border. This catches
      // clipping and overlays even when computed styles still look correct.
      const point=await card.locator('.approve').boundingBox();
      const png=await page.screenshot({clip:{x:Math.floor(point.x)+5,y:Math.floor(point.y)+5,width:2,height:2}});
      const pixel=await page.evaluate(async data=>{
        const bitmap=await createImageBitmap(new Blob([new Uint8Array(data)],{type:'image/png'}));
        const ctx=new OffscreenCanvas(2,2).getContext('2d');
        ctx.drawImage(bitmap,0,0);
        return [...ctx.getImageData(0,0,1,1).data];
      },[...png]);
      assert.deepEqual(pixel,[20,184,196,255],'visible approval fill at '+width);
      if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'board-'+width+'.png')});
    }
    await page.locator('.board-task .deny').click();
    await page.waitForSelector('#panel form:not([inert])',{state:'attached'});
    assert.deepEqual(decisions,[{action:'answer',id:23,revision:3,attempt:1,run:37,qid:'question-23',decision:'n'}]);
    await page.click('#close');
  } finally {
    await page.unroute(route);
    await page.setViewportSize({width:1440,height:900});
  }
}

async function main(){
  const [line]=await once(server.stdout,'data');
  const [origin,token]=line.toString().match(/http:\/\/\S+/)[0].split('/#');
  const headers={'X-Eve-Token':token};
  const route='/api/v0/prompt?project=.&key=new&session=new';
  assert.equal((await fetch(origin+'/api/v0/workspace')).status,403);
  assert.equal((await fetch(origin+route,{method:'POST',headers,body:'forbidden'})).status,403);
  assert.equal((await fetch(origin+route,{method:'POST',headers:{...headers,Origin:origin},body:'/command'})).status,400);
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM || 'chromium',headless:true});
  try {
    const page=await browser.newPage({viewport:{width:1440,height:900}});
    page.setDefaultTimeout(15000);
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    const screenshot=async name=>{if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,name+'.png')});};
    const click=sel=>page.locator(sel).click();
    await page.goto(origin+'/#'+token);
    await page.waitForSelector('#prompt:enabled');
    assert.equal(page.url(),origin+'/');
    await page.waitForSelector('#welcome-pill:visible');
    assert.equal(await page.locator('.setup-options').count(),0);
    assert.equal(await page.getByRole('textbox',{name:'Message Eve'}).getAttribute('placeholder'),'Message Eve · @ for files');
    const artBg=await page.evaluate(()=>getComputedStyle(document.getElementById('art')).backgroundImage);
    assert(artBg && artBg!=='none',`expected #art background image, got ${artBg}`);
    await assertViewportGeometry(page,'desktop-1440-welcome');
    assert.equal(await page.locator('#rail #extensions, #rail #journal, #rail #context').count(),0);
    await page.waitForSelector('#settings.rail-profile .profile-avatar');
    const bottomLeftRadii=await page.evaluate(()=>{
      const btn=document.getElementById('settings');
      const av=btn?.querySelector('.profile-avatar');
      return {
        btn:btn?getComputedStyle(btn).borderRadius:null,
        av:av?getComputedStyle(av).borderRadius:null
      };
    });
    assert.deepEqual(bottomLeftRadii,{btn:'0px',av:'0px'},`bottom-left profile should not be rounded: ${JSON.stringify(bottomLeftRadii)}`);
    await screenshot('welcome');
    assert(await page.locator('body.prism').count());
    assert.deepEqual(await page.locator('.composer-bar button:visible').evaluateAll(nodes=>nodes.map(n=>n.id)),['more','policy','model','send']);
    await page.click('#projects-toggle');
    assert(await page.locator('#projects').isHidden());
    await page.click('#projects-toggle');
    await page.click('#sessions-toggle');
    assert(await page.locator('#sessions').isHidden());
    await page.click('#sessions-toggle');
    const railPolish=await page.evaluate(()=>({
      newChat:getComputedStyle(document.querySelector('#new-session')).width,
      send:getComputedStyle(document.querySelector('#send')).backgroundColor,
      sendBorder:getComputedStyle(document.querySelector('#send')).borderColor
    }));
    assert.equal(railPolish.newChat,'30px');
    assert.match(railPolish.send,/rgba?\(0, 0, 0/);
    for(const theme of ['quiet','sunset','dusk','prism']){
      await click('#choose-art');
      await click('.art-options [data-theme="'+theme+'"]');
      await page.waitForSelector('body.'+theme+' #choose-art');
      await page.reload();
      await page.waitForSelector('body.'+theme+' #prompt:enabled');
      await page.waitForSelector('#settings[data-policy="allow-explicit"]');
      assert.equal(await page.locator('#art').isVisible(),theme!=='quiet');
      if(theme!=='quiet'){
        const asset='/signal.svg';
        assert.equal(await page.getAttribute('#hub .eve-mark','src'),'/signal.svg');
        assert(await page.locator('#art').evaluate(async (art,url)=>{
          const img=new Image();
          img.src=url;
          await img.decode();
          return img.naturalWidth>=1024 && getComputedStyle(art).backgroundImage.includes(url);
        },asset));
        await screenshot(theme);
      }
    }
    await click('#more');
    await page.keyboard.press('ArrowDown');
    assert(await page.locator('#attach:focus').count());
    await page.keyboard.press('ArrowDown');
    assert(await page.locator('#open-settings:focus').count());
    await page.keyboard.press('Escape');
    assert(await page.locator('#more:focus').count());
    await click('#more');
    const chooser=page.waitForEvent('filechooser');
    await click('#attach');
    await (await chooser).setFiles({name:'sample.txt',mimeType:'text/plain',buffer:Buffer.from('sample contents')});
    await page.waitForFunction(()=>document.querySelector('#prompt').value.includes('sample contents'));
    await page.fill('#prompt','');

    // Switchable user profiles with per-profile settings (artwork + policy)
    await click('#settings');
    await page.waitForSelector('#panel .profile-card:has-text("Default")');
    await page.waitForSelector('#panel .profile-card:has-text("Reviewer")');
    await page.locator('#panel .profile-card:has-text("Reviewer") button:has-text("Switch")').click();
    await page.waitForSelector('#profile-title:has-text("Reviewer")');
    await page.waitForSelector('#settings[data-policy="ask"]');
    assert(await page.evaluate(()=>document.body.classList.contains('quiet')),'expected quiet theme for Reviewer profile');
    await screenshot('profiles');
    await page.locator('#panel .profile-card:has-text("Default") button:has-text("Switch")').click();
    await page.waitForSelector('#profile-title:has-text("Default")');
    await page.waitForSelector('#settings[data-policy="allow-explicit"]');
    await click('#close');

    // Model picker truthful demo posture & ChatGPT/Gemini/Claude presence
    await click('#model');
    await page.waitForSelector('#panel-title:has-text("All models")');
    await page.waitForSelector('#panel .provider-title:has-text("OpenAI")');
    await page.waitForSelector('#panel .provider-title:has-text("Gemini")');
    await page.waitForSelector('#panel .provider-title:has-text("Anthropic (Claude)")');
    const pickerSize=await page.locator('dialog.palette').evaluate(el=>{
      const r=el.getBoundingClientRect();
      return {width:r.width,height:r.height,viewport:[window.innerWidth,window.innerHeight]};
    });
    assert(Math.abs(pickerSize.width-pickerSize.viewport[0])<=1,JSON.stringify(pickerSize));
    assert(Math.abs(pickerSize.height-pickerSize.viewport[1])<=1,JSON.stringify(pickerSize));
    const firstStar=page.locator('.model-star').first();
    const favoriteKey=await firstStar.getAttribute('data-key');
    await firstStar.click();
    await page.waitForSelector('.model-star[aria-pressed="true"]');
    await click('#close');
    await click('#model');
    await click('.favorite-tab');
    await page.waitForSelector('.model-star[aria-pressed="true"]');
    assert.equal(await firstStar.getAttribute('data-key'),favoriteKey);
    assert.equal(await page.locator('.model-chip').count(),1);
    await page.fill('.model-filter','no model exists with this name');
    assert.equal(await page.locator('.model-chip').count(),0);
    await page.fill('.model-filter','');
    await page.setViewportSize({width:390,height:844});
    assert(await page.locator('.picker-main').evaluate(el=>el.scrollWidth<=el.clientWidth));
    await firstStar.click();
    await page.waitForSelector('button:has-text("Browse all models")');
    await page.setViewportSize({width:1440,height:900});
    await click('button:has-text("Browse all models")');
    await page.locator('#panel button.model-chip').first().click();
    await page.waitForSelector('#panel:has-text("Demo mode (--demo) runs local echo only")');
    await screenshot('model-picker');
    await click('#close');

    await click('#new-session');
    const folder=page.locator('#menu-folder-name');
    await openComposerMenu(page);
    await folder.waitFor();
    assert.equal(await folder.textContent(),fs.realpathSync(root));
    await click('#menu-folder');
    await page.waitForSelector('dialog.hub[open]');
    await click('.hub-banner button');
    assert.deepEqual(fs.readdirSync(root),[]);
    const prompt='Explain this\n```js\nconst example = "<img src=x>";\n```\nDone';
    await page.fill('#prompt',prompt);
    await page.waitForSelector('#send:enabled[aria-label="Send message"]');
    await page.press('#prompt','Enter');
    await page.waitForSelector('.assistant figure');
    await page.waitForSelector('#send[aria-label="Send message"]');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert.equal(await page.locator('article.user').textContent(),prompt);
    assert.equal(await page.locator('article img').count(),0);
    // Demo echo supplies a real parent turn. Queue only; never start a worker.
    await click('#settings');
    await click('#board');
    const form=page.locator('#panel form');
    await page.waitForSelector('#panel form:not([inert])');
    assert.equal(await form.locator('[name=turn]').inputValue(),await page.locator('article.user').getAttribute('data-seq'));
    await form.locator('[name=brief]').fill('Inspect demo output');
    await form.locator('[name=criteria]').fill('Report the result');
    await form.locator('[name=gate]').selectOption('none');
    await form.getByText('Create task',{exact:true}).click();
    const task=page.locator('#panel .board-task').filter({hasText:'Inspect demo output'});
    await task.getByText('Start',{exact:true}).waitFor({timeout:5000});
    await click('#close');
    await click('#settings');
    await click('#board');
    await task.waitFor({timeout:5000});
    assert.match(await task.innerText(),/queued.*Inspect demo output[\s\S]*Gate: none[\s\S]*Report the result/);
    await click('#close');
    await checkBusyBoard(page);
    await assertViewportGeometry(page,'desktop-1440-chat');
    const rowRadii=await page.evaluate(()=>Array.from(document.querySelectorAll('#projects .row.active, #sessions .row.active')).map(el=>({tl:getComputedStyle(el).borderTopLeftRadius,bl:getComputedStyle(el).borderBottomLeftRadius,tr:getComputedStyle(el).borderTopRightRadius,br:getComputedStyle(el).borderBottomRightRadius})));
    assert(rowRadii.length>=1,`expected at least one active rail row, got ${JSON.stringify(rowRadii)}`);
    for(const r of rowRadii){
      assert(r.tl==='0px' && r.bl==='0px' && r.tr==='0px' && r.br==='0px',`active rail rows must be non-rounded, got ${JSON.stringify(r)}`);
    }
    const widthCheck=await page.evaluate(()=>({
      stage:document.getElementById('stage').getBoundingClientRect().width,
      dock:document.getElementById('dock').getBoundingClientRect().width,
      events:document.getElementById('events').getBoundingClientRect().width,
      userRadii:getComputedStyle(document.querySelector('article.user')).borderRadius,
      asstRadii:getComputedStyle(document.querySelector('article.assistant')).borderRadius
    }));
    assert(widthCheck.dock>=widthCheck.stage-2 && widthCheck.events>=widthCheck.stage-2,`chat should use full width, got ${JSON.stringify(widthCheck)}`);
    assert.equal(widthCheck.userRadii,'0px');
    assert.equal(widthCheck.asstRadii,'0px');
    assert.equal(await page.locator('.turn-model').count(),0,'provider labels are omitted from message headers');
    await page.setViewportSize({width:1920,height:900});
    for(const selector of ['article.user','article.assistant','#composer']){
      assert(await page.locator(selector).first().evaluate(el=>el.offsetWidth>=document.querySelector('#stage').clientWidth-80),selector);
    }
    assert(await page.evaluate(()=>{
      const rect=selector=>document.querySelector(selector).getBoundingClientRect();
      const stage=rect('#stage'), composer=rect('#composer'), message=rect('article.user');
      return composer.width===stage.width && composer.bottom===stage.bottom &&
        message.left-stage.left<=12 && message.right<=rect('#timeline').left;
    }),'Chat should fill the dock and keep messages clear of the timeline');
    await page.locator('#composer').click({position:{x:3,y:3}});
    assert(await page.locator('#prompt').evaluate(el=>el===document.activeElement));
    assert.equal(await folder.textContent(),fs.realpathSync(root));
    await screenshot('chat');
    await page.setViewportSize({width:1440,height:900});
    await page.fill('#prompt','keep this draft across the hub');
    await click('#hub');
    await page.waitForSelector('dialog.hub[open]');
    await page.waitForSelector('.hub-lists section button:has-text("Explain this")');
    await screenshot('hub');
    assert(await page.locator('dialog.hub').evaluate(el=>Math.abs(el.getBoundingClientRect().height-innerHeight)<1),'hub should use the full workspace height');
    await click('.hub-banner button');
    assert.equal(await page.inputValue('#prompt'),'keep this draft across the hub');
    assert(await page.locator('#prompt').evaluate(el=>el===document.activeElement));
    await click('#hub');
    await click('.hub-shortcuts button:has-text("Settings")');
    await page.waitForSelector('dialog:not(.hub) .profile-card');
    await click('#close');
    await click('#hub');
    await click('.hub-shortcuts button:has-text("Extensions")');
    await page.waitForSelector('dialog:not(.hub) #panel-title:has-text("Extensions")');
    await click('#close');
    await click('#hub');
    await click('.hub-shortcuts button:has-text("Search chats")');
    await page.waitForSelector('dialog:not(.hub) input[type=search]');
    await page.keyboard.press('Escape');
    await page.waitForSelector('dialog[open]',{state:'hidden'});

    // Side-by-side #canvas preview + Raw/Formatted toggle + prompt draft preservation
    await page.fill('#prompt','keep this draft across canvas');
    await page.locator('.turn-head .msg-more-trigger').first().click();
    await page.locator('.turn-head .msg-menu button:has-text("Preview")').first().click();
    await page.waitForSelector('#canvas:visible');
    assert.equal(await page.locator('#canvas-mode').textContent(),'Raw');
    await page.locator('#canvas-mode').click();
    assert.equal(await page.locator('#canvas-mode').textContent(),'Formatted');
    await screenshot('canvas');
    await page.locator('#canvas-close').click();
    await page.waitForSelector('#canvas[hidden]',{state:'attached'});
    assert.equal(await page.inputValue('#prompt'),'keep this draft across canvas');
    await page.fill('#prompt','');

    // The message menu's "Edit in composer" fills the prompt without
    // mutating session events.
    await page.locator('#events .msg-more-trigger').first().click();
    const menuColor=await page.locator('#events .msg-menu:visible').evaluate(el=>getComputedStyle(el).backgroundColor);
    assert.match(menuColor,/^rgb\(/,'message actions need an opaque background over the transcript');
    await page.locator('#events .msg-menu button:has-text("Edit in composer")').first().click();
    assert.equal(await page.inputValue('#prompt'),prompt);
    await page.fill('#prompt','');

    // Jump-to-bottom button visibility check at laptop viewport (1280x800)
    await page.setViewportSize({width:1280,height:800});
    await assertViewportGeometry(page,'desktop-1280-chat');
    await page.evaluate(()=>{const sc=document.getElementById('events');if(sc) sc.scrollTop=0;});
    await page.setViewportSize({width:1440,height:900});
    const query='?project=.&key=.eve-chat&session=chat';
    const replay=async cursor=>(await fetch(origin+'/api/v0/events'+query+cursor,{headers})).json();
    assert((await replay('')).events.length>=5);
    assert((await replay('&after=5')).events.every(e=>e.kind==='custom'),'post-turn metadata is custom');
    assert.equal((await fetch(origin+'/api/v0/stop'+query+'&run=99',{method:'POST',headers:{...headers,Origin:origin},body:''})).status,409);

    // WEB-004: polling preserves unsent text and focus.
    await page.focus('#prompt');
    await page.fill('#prompt','unsent across poll');
    await page.waitForTimeout(2600);
    assert.equal(await page.inputValue('#prompt'),'unsent across poll');
    assert.equal(await page.evaluate(()=>document.activeElement===document.getElementById('prompt')),true);

    // WEB-018: extension panels & status strip render deterministically without XSS.
    await click('#more');
    await page.waitForSelector('#contrib-strip .pill.ok:has-text("Lint: OK")');
    await page.waitForSelector('#more-menu:visible');
    if(process.env.EVE_SCREENSHOTS) await page.screenshot({path:path.join(process.env.EVE_SCREENSHOTS,'more-menu.png')});
    assert(await page.locator('#start-goal').isDisabled(),'demo mode has no goals');
    await click('#open-settings');
    // Tool servers: nothing is saved here, and a wrong command says why.
    await click('#servers');
    await page.waitForSelector('#panel h3:has-text("Saved")');
    await page.locator('.server-add summary').click();
    await page.getByLabel('Name').fill('broken');
    await page.getByLabel(/^Command, starting/).fill('/nonexistent/server');
    await page.getByRole('button',{name:'Add and turn on'}).click();
    await page.waitForSelector('#panel [role=alert]:has-text("did not start")');
    assert.equal(await page.locator('.server-tools').count(),0);
    await screenshot('servers');
    await click('#extensions');
    await page.waitForSelector('#panel .pill.ok:has-text("Available")');
    await page.waitForSelector('#panel .pill.off:has-text("Unavailable")');
    if(process.platform==='linux'){
      const probe=page.locator('.fixture');
      await probe.waitFor();
      assert.match(await probe.innerText(),/Native user permissions/);
      await probe.getByText('Start inert fixture').click();
      await probe.getByText('Resize to 100 × 32').click();
      await probe.getByText('Refresh fixture').click();
      await probe.getByText('Stop fixture').click();
      await probe.getByText(/interrupted · effects unknown/).waitFor();
    }
    assert.equal(await page.evaluate(()=>window.__eveXss),undefined);
    assert.equal(await page.locator('script').count(),1);
    await click('#close');

    // WEB-015: save excerpt durably, remember fact, inspect instructions & source file.
    fs.writeFileSync(path.join(root,'AGENTS.md'),'Stay offline and concise\n');
    fs.writeFileSync(path.join(root,'readme.txt'),'Source preview text\n');
    await page.locator('.turn-head .msg-more-trigger').first().click();
    await page.locator('.turn-head .msg-menu button:has-text("Save excerpt")').first().click();
    await page.waitForSelector('#status:has-text("Saved to project")');
    // The next look at the chat must not wipe the answer to a click.
    assert.match(await page.evaluate(()=>{showState(view);return document.querySelector('#status').textContent;}),/Saved to project/);
    await click('#more');
    await click('#open-settings');
    await click('#context');
    await page.waitForSelector('#context[aria-current=page]');
    await page.waitForSelector('#panel h3:has-text("Saved summaries & excerpts")');
    await page.waitForSelector('#panel summary:has-text("AGENTS.md")');
    assert(await page.locator('dialog.settings-page').evaluate(el=>el.offsetWidth===innerWidth && el.offsetHeight===innerHeight));
    await screenshot('settings-context');
    await page.fill('#panel input[placeholder*="Remember"]','Durable smoke fact');
    await page.locator('#panel button:has-text("Remember")').click();
    await page.waitForSelector('#panel p:has-text("Durable smoke fact")');
    await page.locator('#panel button:has-text("readme.txt")').click();
    await page.waitForSelector('#panel pre:has-text("Source preview text")');
    await click('#close');

    // WEB-016: branch from turn without mutating source, and search across journals.
    const beforeBranch=await replay('');
    await page.locator('.turn-head .msg-more-trigger').first().click();
    await page.locator('.turn-head .msg-menu button:has-text("Branch here")').first().click();
    await page.waitForSelector('#status:has-text("Branched through")');
    assert.equal((await replay('')).events.length,beforeBranch.events.length);
    await page.locator('#sessions .row:has-text("Explain this") button').first().click();
    await page.waitForSelector('article.user');
    await click('#search-all');
    await page.fill('#panel input[type="search"]','Explain this');
    await page.locator('#panel button:has-text("Search")').click();
    await page.waitForSelector('#panel button:has-text("Open in conversation")');
    await page.locator('#panel button:has-text("Open in conversation")').first().click();
    await page.waitForSelector('article.hit');

    await page.fill('#prompt','first draft');
    await click('#new-session');
    assert.equal(await page.inputValue('#prompt'),'');
    await page.fill('#prompt','second draft');
    await page.goBack();
    await page.waitForSelector('article.user');
    assert.equal(await page.inputValue('#prompt'),'first draft');
    await page.goForward();
    await page.waitForSelector('.empty');
    assert.equal(await page.inputValue('#prompt'),'second draft');
    await page.reload();
    await page.waitForSelector('#prompt:enabled');
    assert.equal(await page.inputValue('#prompt'),'second draft');
    await page.setViewportSize({width:390,height:844});
    await page.fill('#prompt','');
    await assertViewportGeometry(page,'mobile-390-empty');
    assert((await page.textContent('#menu-project')).trim().length > 0,
      'closed mobile rail should retain the active project identity');
    await screenshot('mobile');
    await click('#more');
    await assertViewportGeometry(page,'mobile-menu');
    assert(await page.locator('#more-menu').evaluate(el=>el.getBoundingClientRect().top>=0));
    await page.keyboard.press('Escape');
    await click('#menu');
    await page.locator('#sessions .row:has-text("Explain this") button').first().click();
    await page.waitForSelector('article.user');
    assert(await page.locator('nav').isHidden());
    await assertViewportGeometry(page,'mobile-390-chat');
    assert.equal(await page.locator('.workspace-context').count(),0);
    await click('#more');
    await click('#open-settings');
    await click('#context');
    await page.waitForSelector('#panel:has-text("Runtime & trust")');
    assert(await page.locator('#panel').evaluate(el=>el.scrollWidth<=el.clientWidth));
    await screenshot('mobile-settings');
    await click('#close');
    await screenshot('mobile-chat');
    await click('#menu');
    await click('#hub');
    await page.waitForSelector('dialog.hub[open]');
    assert(await page.locator('#panel').evaluate(el=>el.scrollWidth<=el.clientWidth));
    await screenshot('mobile-hub');
    await page.locator('.hub-lists button:has-text("Explain this")').first().click();
    await page.waitForSelector('article.user');
    assert(await page.locator('nav').isHidden());
    assert.equal(await page.inputValue('#prompt'),'first draft');
    await page.context().setOffline(true);
    await page.waitForSelector('#retry:visible');
    await page.context().setOffline(false);
    await click('#retry');
    await page.waitForSelector('#retry[hidden]',{state:'attached'});
    assert.equal(await page.inputValue('#prompt'),'first draft');
    await page.waitForSelector('#send:enabled[aria-label="Send message"]');
    await page.press('#prompt','Control+Enter');
    await page.waitForSelector('article.assistant:has-text("first draft")');
    await page.waitForSelector('#composer[data-state="completed"]');
    assert((await replay('&after=5')).events.length>=5);
    for(let i=1;i<=3;i++){
      await page.fill('#prompt','Waypoint '+i+'\n'+'Example line\n'.repeat(6));
      await page.waitForSelector('#send:enabled[aria-label="Send message"]');
      await page.press('#prompt','Enter');
      await page.waitForSelector('article.assistant:has-text("Waypoint '+i+'")');
      await page.waitForSelector('#composer[data-state="completed"]');
    }
    await page.waitForSelector('#timeline button:nth-child(5)[aria-current][data-state="completed"]');
    assert.equal(await page.locator('#timeline button').count(),await page.locator('article.user').count());
    assert.deepEqual(await page.locator('#timeline .timeline-index').allTextContents(),['1','2','3','4','5']);
    const timelineStart=await page.evaluate(()=>{
      const rail=document.querySelector('#timeline').getBoundingClientRect();
      const first=document.querySelector('#timeline button').getBoundingClientRect();
      return {gap:first.top-rail.top, scroll:document.querySelector('#timeline').scrollTop};
    });
    assert(timelineStart.gap<20 && timelineStart.scroll===0,`timeline should begin at top: ${JSON.stringify(timelineStart)}`);
    const firstMarkerLabel=await page.locator('#timeline button:first-child').getAttribute('aria-label');
    assert.match(firstMarkerLabel,/^You #1 · .* · Explain this/);
    assert.equal(await page.locator('.turn-meta .prompt-number').count(),0);
    const promptMetaHeights=await page.locator('.turn-meta').evaluateAll(nodes=>nodes.map(node=>Math.round(node.getBoundingClientRect().height)));
    assert(promptMetaHeights.every(height=>height===0),`prompt metadata should not reserve transcript space: ${promptMetaHeights}`);
    await page.hover('#timeline button:nth-child(3)');
    await page.waitForSelector('#prompt-preview:has-text("Waypoint 1")');
    await page.mouse.move(10,200);
    assert(await page.evaluate(()=>document.querySelector('#menu').getBoundingClientRect().bottom<=document.querySelector('#scroll').getBoundingClientRect().top));
    await screenshot('mobile-timeline');
    await click('#timeline button:first-child');
    await page.waitForSelector('dialog.settings-page[open]');
    await page.waitForSelector('#panel-title:has-text("Activity")');
    await page.waitForSelector('.turn-trace-header:has-text("You #1")');
    await click('#close');
    await page.waitForSelector('#jump-bottom:visible');
    await page.waitForResponse(r=>r.url().includes('/api/v0/events?'));
    await page.locator('#timeline button:first-child').focus();
    await page.keyboard.press('ArrowDown');
    await page.waitForSelector('#prompt-preview:has-text("first draft")');
    await page.keyboard.press('Enter');
    await page.waitForSelector('dialog.settings-page[open]');
    await click('#close');
    await page.waitForSelector('#timeline button:nth-child(2)[aria-current]');
    await page.setViewportSize({width:1440,height:900});
    await screenshot('timeline');
    await click('#jump-bottom');
    await page.waitForSelector('#timeline button:last-child[aria-current]');
    await page.setViewportSize({width:390,height:844});
    await click('#menu');
    await click('#add');
    await page.fill('#panel input','Sample');
    await click('#panel button');
    await page.waitForSelector('#subtitle:text("Sample")',{state:'attached'});
    assert(fs.existsSync(path.join(root,'Sample','.eve-chat')));
    await openComposerMenu(page);
    await folder.waitFor();
    assert.equal(await folder.textContent(),fs.realpathSync(path.join(root,'Sample')));
    assert(await folder.evaluate(el=>el.getBoundingClientRect().right<=innerWidth));
    await click('#more');

    // WEB-019: project color + settings persist across page reload.
    await click('#menu');
    await page.locator('#projects .row:has-text("Sample") button[aria-label^="Manage"]').click();
    await page.locator('#panel button:has-text("Teal")').click();
    await click('#menu');
    await page.waitForSelector('#projects .row:has-text("Sample") .dot');
    await page.reload();
    await page.waitForSelector('#prompt:enabled');
    await click('#menu');
    await page.waitForSelector('#projects .row:has-text("Sample") .dot');

    assert.deepEqual(errors,[]);
    await runFolderSmoke(browser);
    await runFirstRunSmoke(browser);
    await runApprovalSmoke(browser);
    await runCodingSmoke(browser);
    await runMentionSmoke(browser);
    await runMultiProviderGeminiSmoke(browser);
    await runSubqAndPiBridgeSmoke(browser);
    await runReadingSmoke(browser,eveBin);
    await runAwaySmoke({browser,spawn,eveBin,stateRoot});
    console.log('Eve browser smoke passed');
  } finally {await browser.close();}
}
main().catch(error=>{console.error(error);process.exitCode=1;}).finally(()=>{
  server.kill();
  fs.rmSync(root,{recursive:true,force:true});
  fs.rmSync(stateRoot,{recursive:true,force:true});
});
