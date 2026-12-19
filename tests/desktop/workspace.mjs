// Exercise only our own freshly launched WebView2 and loopback gateway.
import {spawn,spawnSync} from 'node:child_process'
import {randomUUID} from 'node:crypto'
import {readFile, readdir, mkdir, mkdtemp, rm} from 'node:fs/promises'
import {tmpdir} from 'node:os'
import {join,resolve} from 'node:path'
import {fileURLToPath} from 'node:url'
import {setTimeout as wait} from 'node:timers/promises'
import {chromium} from 'playwright'
import assert from 'node:assert/strict'

const root=fileURLToPath(new URL('../../', import.meta.url))
const bin=resolve(process.argv[2]||join(root,'release/Nyoru-0.1.0-windows-x64'))
const out=join(root,'target','ui')
const home=await mkdtemp(join(tmpdir(),'nyoru-workspace-'))
const env={...process.env,NYORU_HOME:home}
delete env.NYORU_TOKEN
delete env.WEBVIEW2_USER_DATA_FOLDER
delete env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
const processes=[]
let stage='initializing',webview,browser,gate,desktop,failed=false
await mkdir(out,{recursive:true})
function launch(path,args,extra={}){
  const proc=spawn(path,args,{env:{...env,...extra},cwd:home,windowsHide:true,stdio:['pipe','ignore','ignore']})
  processes.push(proc)
  return proc
}
async function until(f,timeout=15000){
  const end=Date.now()+timeout
  while(Date.now()<end){
    try{const r=await f();if(r)return r}catch{}
    await wait(100)
  }
  throw new Error('timed out')
}
function cli(op,params={},token,ok=true){
  const input=JSON.stringify({op,request_id:randomUUID(),...params})
  const result=spawnSync(join(bin,'nyoru.exe'),['--data-dir',home,'rpc','--stdin'],{env:token?{...env,NYORU_TOKEN:token}:env,windowsHide:true,cwd:home,encoding:'utf-8',input,timeout:10000})
  const reply=JSON.parse(result.stdout)
  if(reply.ok!==ok)throw new Error('unexpected CLI status')
  return ok?reply.data:reply.code
}
const btn=(page,name)=>page.getByRole('button',{name,exact:true}).first()
const click=async(page,name)=>btn(page,name).click({timeout:6500})
const settle=()=>wait(360)
async function shot(page,name){
  await settle()
  await page.screenshot({path:join(out,name+'.png'),animations:'disabled'})
}
async function textVisible(page,value){
  await page.getByText(value,{exact:true}).first().waitFor({timeout:7000})
}
async function openDesktop(dir=home){
  desktop=launch(join(bin,'Nyoru Desktop.exe'),[],{NYORU_HOME:dir,WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:'--remote-debugging-port=0 --remote-debugging-address=127.0.0.1 --lang=zh-CN'})
  const endpoint=await until(async()=>{
    const paths=await readdir(join(dir,'webview'),{recursive:true})
    const path=paths.find(p=>p.endsWith('DevToolsActivePort'))
    if(!path)return
    const port=Number((await readFile(join(dir,'webview',path),'utf8')).split('\n')[0])
    if(!Number.isInteger(port)||port<=0||port>65535)return
    return 'http://127.0.0.1:'+port
  })
  webview=await chromium.connectOverCDP(endpoint)
  const page=await until(()=>webview.contexts()[0]?.pages().find(p=>p.url().startsWith('http://tauri.localhost')))
  page.setDefaultTimeout(6500)
  await page.locator('.shell').waitFor()
  if(await page.locator('[title="Change language"]').count())await page.locator('[title="Change language"]').click()
  return page
}
async function run(){
  stage='desktop WebView2 startup'
  const page=await openDesktop()
  await page.locator('.welcome').waitFor()
  assert.equal(await page.locator('img:not([src$="icon.png"])').count(),0)
  await shot(page,'desktop-home')
  const problems=[]
  page.on('pageerror',()=>problems.push('desktop'))
  stage='demo starts in main workspace'
  await click(page,'体验交接')
  await page.locator('.xterm-rows').waitFor()
  const original=cli('sessions')[0]
  assert.ok(original.demo)
  assert.equal(await page.locator('.details').count(),0)
  assert.ok(await page.locator('.studio').evaluate(el=>parseFloat(getComputedStyle(el).borderRadius)>=18))
  await shot(page,'desktop-demo')
  await click(page,'会话详情')
  await textVisible(page,'当前控制者')
  assert.equal(await page.locator('.details img').count(),0)
  await shot(page,'desktop-details')
  await click(page,'收起详情')
  const observe=()=>cli('observe',{session_id:original.session_id})
  for(const [index,name] of ['接管终端','回复 first','交给 Codex','模拟领取','读取现场','确认接手','回复 second'].entries()){
    stage='guided handoff step '+(index+1)
    await click(page,name)
    if(index===0)await until(()=>observe().controller?.startsWith('owner@')&&observe().stage===0)
    if(index===1)await until(()=>observe().stage===1)
    if(index===2)await until(()=>observe().recipient==='codex')
    if(index===3)await until(()=>observe().claimed_by==='codex')
    if(index===5)await until(()=>observe().controller==='codex')
  }
  stage='check counts in the rendered terminal'
  await textVisible(page,'交接完成')
  await until(()=>observe().screen.includes('first=1  second=1'))
  await until(async()=>(await page.locator('.xterm-rows').innerText()).includes('second=1'))
  await shot(page,'desktop-complete')
  stage='theme and language'
  await click(page,'专业主题')
  assert.equal(await page.locator('.professional').count(),1)
  await click(page,'夜猫主题')
  await page.locator('[title="切换语言"]').click()
  await textVisible(page,'Handoff complete')
  await page.locator('[title="Change language"]').click()
  stage='end demo'
  await click(page,'结束演示')
  await click(page,'清理会话')
  await page.locator('.welcome').waitFor()
  console.log('PASS  Native window, seven handoff steps, terminal output, language and theme')

  stage='loopback SSH test fixture'
  const file=join(home,'fixture.json')
  launch(join(root,'target/ssh-fixture-venv/Scripts/python.exe'),['-I',join(root,'tests/fixtures/ssh_server.py'),'--ready-file',file,'--exit-on-stdin-close'])
  const fixture=await until(async()=>JSON.parse(await readFile(file,'utf8')))
  assert.equal(fixture.host,'127.0.0.1')
  stage='pin before credential input'
  await click(page,'添加 SSH 主机')
  const dialog=page.locator('dialog[open]')
  await dialog.locator('[name=host]').fill('127.0.0.1')
  await dialog.locator('input[type=number]').fill(String(fixture.port))
  await click(page,'读取指纹')
  await textVisible(page,fixture.host_fingerprint)
  assert.equal(await dialog.locator('input[name=secret]').count(),0)
  await dialog.locator('.verify input[type=checkbox]').check()
  await dialog.locator('[name=name]').fill('Local test')
  await dialog.locator('[name=username]').fill(fixture.username)
  await dialog.locator('[name=secret]').fill(fixture['pass'+'word'])
  await click(page,'保存主机')
  stage='genuine PTY prompt in WebView'
  await page.locator('.xterm-rows').waitFor()
  await until(async()=>(await page.locator('.xterm-rows').innerText()).includes('PROMPT'))
  const server=cli('hosts')[0]
  const live=cli('sessions')[0]
  const snapshot=()=>cli('observe',{session_id:live.session_id})
  const start=snapshot()
  assert.ok(!live.demo&&start.screen.includes('PROMPT 1'))
  await click(page,'关闭标签 Local test')
  await page.locator('.welcome').waitFor()
  assert.ok(snapshot().screen.includes('PROMPT 1'))
  await page.locator('.rail .tree-entry').first().click()
  await page.locator('.xterm-rows').waitFor()
  assert.equal(cli('sessions').length,1)
  stage='grant read-only access'
  await click(page,'访问与授权')
  await click(page,'添加授权')
  await dialog.locator('[name=id]').fill('ui-test')
  await dialog.locator('[name=host]').first().check()
  await click(page,'生成令牌')
  await textVisible(page,'授权已生成')
  await click(page,'我已保存')
  assert.equal(cli('agents')[0].mode,'observe')
  await click(page,'关闭')
  stage='desktop web controls'
  await click(page,'访问与授权')
  await click(page,'Web')
  await click(page,'开启入口')
  await click(page,'生成浏览器令牌')
  await textVisible(page,'授权已生成')
  const webToken=await dialog.locator('.well code').first().innerText()
  gate=cli('web_status').url
  assert.ok(gate.startsWith('http://127.0.0.1:'))
  await click(page,'我已保存');await click(page,'关闭')
  console.log('PASS  Native host pinning, real PTY, close/reopen view, agent grant and opt-in HTTP')

  stage='web entry and shared session'
  browser=await chromium.launch({headless:true})
  const mobile=await browser.newPage({locale:'zh-CN',viewport:{width:390,height:844}})
  mobile.setDefaultTimeout(6500)
  mobile.on('pageerror',()=>problems.push('web'))
  await mobile.goto(gate)
  assert.equal(await mobile.locator('img:not([src$="icon.png"])').count(),0)
  await shot(mobile,'web-entry')
  await mobile.locator('.entry input').fill(webToken)
  await click(mobile,'连接')
  await mobile.locator('.xterm-rows').waitFor()
  assert.ok(!await mobile.evaluate(()=>JSON.stringify(localStorage).includes('token')||JSON.stringify(sessionStorage).includes('token')))
  await until(async()=>(await mobile.locator('.xterm-rows').innerText()).includes('PROMPT'))
  await click(mobile,'切换侧栏')
  await mobile.locator('.rail').waitFor({state:'visible'})
  await click(mobile,'收起侧栏')
  await click(mobile,'会话详情')
  await click(mobile,'收起详情')
  assert.equal(await mobile.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true)
  stage='web take over then enter a real answer via xterm'
  await click(mobile,'接管终端')
  await textVisible(mobile,'可输入')
  await until(()=>snapshot().controller?.startsWith('owner@web-'))
  await settle()
  await mobile.locator('.xterm').click({position:{x:10,y:15}})
  await mobile.keyboard.type('first',{delay:80})
  await mobile.keyboard.press('Enter')
  await until(()=>snapshot().screen.includes('PROMPT 2'))
  await until(async()=>(await page.locator('.xterm-rows').innerText()).includes('PROMPT 2'))
  stage='return control to the native desktop'
  await click(page,'接管终端')
  await textVisible(page,'可输入')
  await settle()
  await page.locator('.xterm').click({position:{x:10,y:15}})
  await page.keyboard.type('second',{delay:80})
  await page.keyboard.press('Enter')
  await until(()=>snapshot().screen.includes('DONE'))
  const completed=snapshot().screen
  const compact=s=>s.replaceAll(/\s/g,'')
  assert.ok(compact(completed).endsWith('first=1second=1'))
  const identity=compact(start.screen).split('PROMPT')[0].replace(/^START/,'')
  assert.ok(identity.includes('marker=')&&identity.includes('pid='))
  assert.ok(compact(completed).includes('START'+identity))
  assert.ok(compact(completed).includes('DONE'+identity))
  stage='write maintenance notes'
  await click(page,'主机记忆')
  await dialog.locator('textarea').fill('Fixture maintenance note')
  await click(page,'保存笔记')
  await textVisible(page,'Fixture maintenance note')
  const notes=cli('memory',{host_id:server.id})
  assert.ok(notes[0].confirmed && notes[0].session_id===live.session_id)
  await click(page,'关闭')
  console.log('PASS  Mobile browser and desktop shared one SSH process, answers counted once, session-linked note')
  stage='responsive layouts'
  await page.getByRole('button',{name:'Nyoru',exact:true}).click()
  await click(page,'体验交接')
  await page.locator('.guide').waitFor()
  await mobile.locator('.rail').waitFor({state:'hidden'})
  await click(mobile,'切换侧栏')
  await mobile.locator('.tree-entry').filter({hasText:'Night Lab'}).first().click()
  await mobile.locator('.guide').waitFor()
  for (const [width,height] of [[390,844],[900,600],[1160,760],[1440,900]]){
    await mobile.setViewportSize({width,height})
    await settle()
    if(width>=900&&!await mobile.locator('.rail').count())await click(mobile,'切换侧栏')
    if(width>=1160&&!await mobile.locator('.details').count())await click(mobile,'会话详情')
    await shot(mobile,'web-'+width)
    assert.ok(await mobile.locator('.tablist').evaluate(list=>{
      const tab=list.querySelector('.selected').getBoundingClientRect()
      const box=list.getBoundingClientRect()
      return tab.left>=box.left-1&&tab.right<=box.right+1
    }))
    assert.equal(await mobile.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true)
    assert.ok(await btn(mobile,'接管终端').isVisible())
  }
  assert.equal(problems.length,0)
  stage='web sign-out and shutdown'
  await click(mobile,'退出登录')
  await mobile.locator('.entry').waitFor()
  await click(page,'设置')
  await click(page,'退出后台')
  await click(page,'退出后台')
  await textVisible(page,'后台已退出')
  await wait(1000)
  console.log('PASS  Layouts at 390, 900, 1160 and 1440 px, sign out and stop services')
}
try{await run()}catch(e){
  // Never print DOM, terminal data, tokens, page traces or browser errors.
  console.error('FAIL  '+stage+' ('+e.name+') at '+String(e.stack).split('\n').filter(l=>l.includes('workspace.mjs:')).map(l=>l.split('workspace.mjs:').pop()).join(' '))
  failed=true
}finally{
  try{
    // Only the private test workspace. Never leave a running PTY holding its files open.
    for (const session of cli('sessions')) {
      if(!session.demo&&session.status==='live'){
        const {session_id,epoch}=session
        const lease=cli('takeover',{session_id,epoch})
        cli('close',{session_id,epoch:lease.epoch})
      }
    }
  }catch{}
  await browser?.close().catch(()=>{})
  await webview?.close().catch(()=>{})
  if(desktop&&desktop.exitCode===null)desktop.kill()
  for(const proc of processes){if(proc!==desktop&&proc.stdin.writable)proc.stdin.end()}
  await wait(450)
  try{cli('shutdown')}catch{await wait(800);try{cli('shutdown')}catch{}}
  for(const proc of processes)if(proc.exitCode===null)proc.kill()
  await wait(900)
  try{await rm(home,{recursive:true,force:true,maxRetries:12,retryDelay:200})}catch{console.error('FAIL  temporary files still busy');failed=true}
  if(failed)process.exitCode=1
}
