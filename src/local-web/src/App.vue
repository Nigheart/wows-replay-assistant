<script setup lang="ts">
import {productName,buildLabel} from './product'
import { ref, computed, onMounted, watch, nextTick } from 'vue'
type Pref = {source:string|null,target:string,mode:'all'|'new'|'custom'|'off',groups:string[],popup:{position:string,scale:number,seconds:number,opacity:number,partial:boolean},battle_notify:boolean,summary:boolean,full:boolean,startup:boolean,notify:boolean}
type Data = {active:boolean,sources:string[],root:string,defaultTarget:string,saved:Pref|null}
type Scan = {existing:boolean,reopening:boolean,count:number,bytes:number,required:number,free:number,skipped:number,groups:Record<string,number>}
const token=document.querySelector<HTMLMetaElement>('meta[name=session]')!.content
const data=ref<Data>(),draft=ref<Pref>(),scan=ref<Scan>()
const editing=ref(true),busy=ref(false),problem=ref(''),message=ref('')
const choices=[
 ['all','全部备份','已有与新增回放'],['new','仅新增','启用后新产生的回放'],
 ['custom','自选范围','选择根目录或版本目录'],['off','关闭备份','原件被清理后无法找回']
] as const
const options=[
 ['battle_notify','赛后战绩提醒','新回放生成摘要后弹出战绩卡片。关闭浏览器仍可提醒，鼠标悬停暂停倒计时。'],
 ['summary','自动生成快速摘要','读取胜负、组队和主要战绩，无需完整游戏包。'],
 ['full','自动完整解析','生成战术复盘，需要匹配的游戏包，建议按需开启。'],
 ['startup','随 Windows 启动','以后登录时静默驻留托盘，避免错过新增回放。'],
 ['notify','备份异常提醒','空间不足或备份失败时通知你检查存储位置。']
] as const
const insufficient=computed(()=>scan.value&&scan.value.required>scan.value.free)
const invalid=computed(()=>!!problem.value||busy.value||!scan.value||insufficient.value||
 (draft.value?.source&&draft.value.mode==='custom'&&!draft.value.groups.length))
const fmt=(n:number)=>n>=1073741824?(n/1073741824).toFixed(2)+' GB':n>=1048576?(n/1048576).toFixed(1)+' MB':n>=1024?(n/1024).toFixed(1)+' KB':n+' B'
async function post<T>(name:string,body:unknown=null):Promise<T>{
 let res:Response
 try{res=await fetch('/api/'+name,{method:'POST',headers:{'Content-Type':'application/json','X-Session':token},body:JSON.stringify(body)})}
 catch{throw Error('本地服务不可用，请重新打开应用。')}
 if(!res.ok)throw Error(res.status===403?'会话已失效，请刷新页面。':await res.text()||'请求失败')
 return res.json()
}
function defaults(d:Data):Pref{return {source:d.sources[0]??null,target:d.defaultTarget,mode:'all',groups:[],popup:{position:"br",scale:100,seconds:10,opacity:98,partial:false},battle_notify:true,summary:true,full:false,startup:false,notify:true}}
async function perform(fn:()=>Promise<void>){
 if(busy.value)return
 busy.value=true;problem.value='';message.value=''
 try{await fn()}catch(e){problem.value=(e as Error).message}finally{busy.value=false}
}
async function previewBattle(){
 const rows=(await post<Library>('library')).rows as any[]
 const r=rows.filter(r=>!r.trash&&(r.info.state==='战报可用'||(draft.value!.popup.partial&&r.info.state==='无结算'))).sort((a,b)=>b.info.stamp.localeCompare(a.info.stamp))[0]
 if(!r)throw Error('还没有可预览的战报，请先生成快速摘要。')
 await post('action',{action:'previewBattle',hash:r.hash,popup:draft.value!.popup})
}
async function preview(){scan.value=undefined;scan.value=await post<Scan>('preview',draft.value)}
function load(){return perform(async()=>{
 const d=await post<Data>('state')
 data.value=d;draft.value=structuredClone(d.saved??defaults(d))
 editing.value=!d.active||!d.saved||location.hash==='#settings'
 await preview()
})}
function resetSource(){draft.value!.groups=[];perform(preview)}
function pick(kind:'source'|'target'){perform(async()=>{
 const path=await post<string|null>('pick',kind)
 if(path){
 draft.value![kind]=path
 if(kind==='source'){
 if(!data.value!.sources.includes(path))data.value!.sources.push(path)
 draft.value!.groups=[]
 }
 }
 await preview()
})}
watch(()=>[draft.value?.mode,draft.value?.groups],()=>{if(!busy.value&&editing.value)perform(preview)},{deep:true})
function save(skip=false){perform(async()=>{
 const d=data.value!
 if(skip)draft.value={...defaults(d),source:null}
 scan.value=await post<Scan>('save',draft.value)
 if(scan.value?.reopening){appInfo.value.restarting=true;appInfo.value.message='正在打开独立回放库。重启后请在新页面继续。';return}
 d.active=true;d.saved=JSON.parse(JSON.stringify(draft.value))
 history.replaceState(null,'','/')
 editing.value=false;setTimeout(()=>message.value='',6000)
 message.value=skip?'已跳过目录配置。':'设置已保存到本机。'
})}
function cancel(){
 if(data.value?.saved&&JSON.stringify(draft.value)!==JSON.stringify(data.value.saved)&&!confirm("放弃未保存的设置并返回？"))return
 history.replaceState(null,'','/');load()}
function edit(){editing.value=true;message.value=''}
import LibraryView from './Library.vue'
type Library=Record<string,any>
const lib=ref<Library>(),offline=ref('')
let refreshing=false
async function refresh(){
 if(refreshing||editing.value)return
 refreshing=true
 try{lib.value=await post<Library>('library');offline.value=''}
 catch(e){offline.value=(e as Error).message}
 finally{refreshing=false}
}
function control(action:string){perform(async()=>{await post('control',action);await refresh()})}
watch(editing,()=>refresh())
const appInfo=ref<any>({}),choosing=ref(false),updateError=ref(''),dismissed=ref(false)
const requesting=ref(false)
const checking=computed(()=>requesting.value||appInfo.value.checking)
const updateText=computed(()=>{
 const v=appInfo.value
 if(checking.value)return '正在检查更新…'
 if(v.offline&&!v.busy)return '离线模式下无法检查更新'
 if(v.busy&&v.percent!=null)return '正在下载 '+v.percent+'%'
 if(v.version&&!v.busy)return '发现新版本 D'+v.version
 if(v.message==='已是最新公开版 '+buildLabel)return '已是最新版本'
 return v.message||''
})
async function checkUpdate(){
 if(requesting.value||appInfo.value.busy)return
 requesting.value=true
 dismissed.value=false
 updateError.value=''
 try{await versionStatus('check')}finally{requesting.value=false}
}
async function versionStatus(action='status',extra={}){
 if(appInfo.value.restarting)return
 try{appInfo.value=await post('upgrade',{action,...extra})}
 catch(e){updateError.value=(e as Error).message}
}
type Choice={version:number,path:string,count?:number,size?:number,ticket?:string,digest?:string}
const previous=ref<Choice[]>([]),selection=ref<Choice>(),review=ref<HTMLDialogElement>(),submitting=ref(false)
const isLibrary=computed(()=>selection.value?.count!=null)
async function switchTo(kind:'download'|'data'|'local'|'previous'|'zip',candidate?:Choice){
 const v=appInfo.value
 if(editing.value&&data.value?.saved&&JSON.stringify(draft.value)!==JSON.stringify(data.value.saved)){
    updateError.value='请先保存或放弃当前设置，再切换版本或回放库。';return
 }
 updateError.value='';choosing.value=true
 try{
    const p=kind==='download'?{version:v.version,digest:v.digest,size:v.size,path:''}:await post<Choice|null>('upgrade',{action:kind,version:candidate?.version,path:candidate?.path})
    if(!p)return
    selection.value=p
    await nextTick()
    review.value?.showModal()
 }catch(e){updateError.value=(e as Error).message}
 finally{choosing.value=false}
}
async function applySelected(){
 const p=selection.value
 if(!p||submitting.value)return
 dismissed.value=false;submitting.value=true;updateError.value=''
 await versionStatus(p.ticket?'apply':'download',p.ticket?{ticket:p.ticket}:{version:p.version,digest:p.digest})
 submitting.value=false
 if(!updateError.value)review.value?.close()
}
onMounted(async()=>{
 setInterval(()=>{if(!appInfo.value.restarting)refresh()},2500)
 setInterval(()=>{if((appInfo.value.busy||review.value?.open)&&!choosing.value&&!submitting.value)versionStatus()},600)
 await Promise.all([load(),versionStatus()])
 if(data.value&&!data.value.saved&&!appInfo.value.custom){
   try{previous.value=await post<Choice[]>('upgrade',{action:'libraries'})}catch{previous.value=[]}
 }
})
async function exportMarks(){
 const rows=(await post<Library>("library")).rows as any[]
 const entries=rows.filter((r:any)=>r.note||r.fav||r.tags).map(({hash,note,fav,tags}:any)=>({hash,note,fav,tags}))
 const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([JSON.stringify({format:'wbr-marks-v1',entries})],{type:'application/json'}));a.download='wbr-marks.json';a.click();setTimeout(()=>URL.revokeObjectURL(a.href),30000)
}
async function restoreMarks(file:File){
 try{
 if(file.size>16777216)throw Error('标记文件超过 16 MB')
 const data=JSON.parse(await file.text())
 if(data.format!=='wbr-marks-v1'||!Array.isArray(data.entries))throw Error('文件格式不匹配')
 const known=new Set((await post<Library>("library")).rows.map((r:any)=>r.hash))
 const items=data.entries.filter((r:any)=>known.has(r.hash)&&typeof r.note==='string'&&typeof r.tags==='string'&&typeof r.fav==='boolean'&&r.tags.length<=300&&r.note.length<=2000)
 if(!confirm('将覆盖 '+items.length+' 场匹配记录的收藏、标签和备注，跳过 '+(data.entries.length-items.length)+' 条。继续吗？'))return
 for(const r of items)await post("action",{action:"save",hash:r.hash,fav:r.fav,note:r.note,tags:r.tags});message.value="已恢复 "+items.length+" 场记录的收藏、标签和备注。"
 }catch(e){problem.value=String(e)}
}
function files(id:string){const f=document.getElementById(id) as HTMLInputElement;f.value='';f.click()}
</script>
<template>
<header v-if="editing"><div class="brand"><img width="36" src="/brand.svg" alt="">{{productName}} <small>本地版 {{buildLabel}}</small></div><div class="live">{{offline?"连接中断":"本机服务运行中"}}</div></header>
<main v-if="draft&&data">
<div class="lead" v-if="editing"><div><h1>{{editing?(data.saved?'回放设置':'欢迎使用'+productName):'回放库'}}</h1>
<p>{{editing?'选择游戏的回放目录，确认备份范围和启动偏好。':'按文件内容合并重复来源。关闭浏览器后，托盘服务仍会继续工作。'}}</p></div>
<button v-if="!editing" @click="edit">回放设置</button><div v-else-if="data.active" class="actions"><button @click="cancel" :disabled="busy">返回回放库</button><button class="primary" :disabled="!!invalid||busy" @click="save()">保存设置</button></div></div>
<section v-if="editing&&!data.saved&&!appInfo.custom" class="inherit">
<div><h2>{{previous.length?'发现旧版回放库':'已有回放库？'}}</h2>
<p>沿用已有的回放、战报、收藏和备注。第一次使用可直接在下方设置。</p></div>
<div class="choices"><button v-for="v in previous" :key="v.path" :title="v.path" class="previous" :disabled="choosing||appInfo.busy" @click="switchTo('previous',v)">沿用 D{{v.version}} <b>{{v.count}} 场</b></button>
<button :disabled="choosing||appInfo.busy" @click="switchTo('data')">选择备份或旧版目录</button></div></section>
<div v-if="editing&&scan?.existing" class="notice"><b>发现独立回放库</b>保存后会重启并沿用该库原来的设置、回放与解析结果。</div>
<div v-else-if="editing" class="notice"><b>回放保护</b>保存后按所选策略扫描真实文件并创建副本。仅新增以首次启用时的目录为界，关闭备份仍会索引。已有副本不会自动删除。</div>
<div role="alert" v-if="problem||insufficient" class="warn">{{problem||'目标磁盘空间不足。请更换备份位置或选择仅新增。'}}</div>
<div v-if="message" class="success" :class="{toast:!editing}">{{message}}</div>
<fieldset :disabled="busy||appInfo.restarting" v-if="editing">
<div class="column">
<section><h2><em>01</em>回放在哪里？</h2>
<p>选择 replays 根目录即可，插件创建的版本子目录也会扫描。</p>
<div class="row"><select aria-label="回放来源" v-model="draft.source" @change="resetSource"><option :value="null">暂不选择目录</option><option v-for="v in data.sources" :key="v">{{v}}</option></select>
<button @click="pick('source')">选择文件夹</button></div>
<div v-if="draft.source&&scan" class="facts"><b>发现 {{scan.count}} 个文件</b><span>{{fmt(scan.bytes)}}</span><small v-if="scan.skipped">跳过 {{scan.skipped}} 项</small><button class="link" @click="perform(preview)">重新扫描</button></div>
<p v-else-if="!draft.source">没有安装游戏也可以跳过，稍后在设置中添加。</p>
</section>
<section><h2><em>02</em>哪些回放要留副本？</h2>
<p>游戏和插件会定期清理旧回放。备份功能启用后会将文件复制到独立目录，即使原件被移除，也能从副本复盘。</p>
<div class="modes"><button v-for="[id,label,help] in choices" :key="id" :aria-pressed="draft.mode===id" @click="draft.mode=id"><b>{{label}} <i v-if="id==='all'">推荐</i></b><small>{{help}}</small></button></div>
<div class="groups" v-if="draft.mode==='custom'"><p>按一级目录选择，包含其下全部子目录。</p><label v-for="(size,k) in scan?.groups" :key="k"><input type="checkbox" v-model="draft.groups" :value="k">{{k==='.'?'直接放在根目录的文件':k}}　{{fmt(size)}}</label></div>
<div class="row path"><span>备份位置</span><code>{{draft.target}}</code><button class="link" @click="pick('target')">更改</button></div>
<div v-if="scan" class="row"><span>预计待复制（上限）</span><b>{{fmt(scan.required)}}</b><small>可用 {{fmt(scan.free)}}</small></div>
</section></div>
<div class="column">
<section><h2><em>03</em>启动后自动做什么？</h2><p>推荐自动生成战报，完整复盘按需解析。登录自启只对当前用户生效，移动程序前请先关闭。</p>
<label class="option" v-for="[id,label,help] in options" :key="id"><span>{{label}}<small>{{help}}</small></span><input type="checkbox" role="switch" v-model="draft[id]"></label>
<div v-if="draft.battle_notify" class="notifyControls">
<p v-if="!draft.summary">启用自动生成快速摘要后，才能自动提醒。</p>
<label>提醒范围<select v-model="draft.popup.partial"><option :value="false">仅完整结算</option><option :value="true">包括无结算对局</option></select></label>
<label>显示位置<select v-model="draft.popup.position"><option value="br">右下角</option><option value="bl">左下角</option><option value="tr">右上角</option><option value="tl">左上角</option></select></label>
<label>窗口大小<select v-model="draft.popup.scale"><option :value="86">紧凑</option><option :value="100">标准</option><option :value="114">宽松</option></select></label>
<label>显示时间<select v-model="draft.popup.seconds"><option v-for="n in [5,10,15,30]" :value="n">{{n}} 秒</option></select></label>
<label>不透明度 {{draft.popup.opacity}}%<input type="range" min="65" max="100" v-model.number="draft.popup.opacity"></label>
<button v-if="data.active" @click="perform(previewBattle)">预览赛后弹窗</button>
</div>
</section>
<section v-if="data.active"><h2>收藏、标签与备注</h2><p>换电脑或重建回放库前，保存一份个人整理记录。恢复时仅更新库里能匹配的对局，回放文件需要单独备份。</p><input id="marks" type="file" hidden accept=".json" @change="restoreMarks(($event.target as HTMLInputElement).files![0])"><div class="actions"><button @click="exportMarks">备份个人记录</button><button @click="files('marks')">从备份恢复</button></div></section>
<section v-if="data.saved" class="updates">
<div class="checkLine"><h2>程序更新 <b>{{buildLabel}}</b></h2>
<button :disabled="checking||choosing||appInfo.busy||appInfo.offline" @click="checkUpdate">检查更新</button></div>
<div class="checkLine" v-if="updateText" role="status">
<span :class="{checkFailed:appInfo.failed&&!checking}">{{updateText}}</span>
<button class="primary" v-if="appInfo.version&&!checking&&!appInfo.busy" :disabled="choosing" @click="switchTo('download')">查看更新</button></div>
<progress v-if="appInfo.busy&&appInfo.percent!=null" :value="appInfo.percent" max="100" aria-label="下载进度"></progress>
<details v-if="data.saved" class="localInstall"><summary>离线安装</summary><div class="actions">
<button :disabled="choosing||appInfo.busy" @click="switchTo('zip')">选择 ZIP 更新包</button>
<button :disabled="choosing||appInfo.busy" @click="switchTo('local')">选择已解压目录</button></div></details>
</section>
<section><h2>托盘与退出</h2><p>关闭浏览器后，本机服务仍在运行。双击任务栏右下角的托盘图标可重新打开，右键选择「退出本地服务」可结束应用。</p>
<div class="actions"><button v-if="!data.active" @click="save(true)">暂时跳过</button><button v-if="problem" @click="perform(preview)">重试</button><button class="primary" :disabled="!!invalid" @click="save()">{{busy?'处理中…':draft.source&&draft.mode!=='off'?'保存并启用备份':'保存并进入回放库'}}</button></div></section>
</div></fieldset>
<LibraryView v-if="lib" v-show="!editing" :lib="lib" :post="post" :pref="draft" @settings="edit" @refresh="refresh" @control="control"/>
<div class="warn" v-if="offline">{{offline}}</div>
<section v-if="editing" class="updates">
<div><h2>当前回放库</h2><p>{{data.root}}</p>
<p>{{appInfo.custom?'数据位置由 WBR_DATA_DIR 指定。':'选择备份根目录即可沿用独立回放库。更改备份位置不会移动当前索引和已有副本。'}}</p>
<button v-if="data.saved&&!appInfo.custom" :disabled="choosing||appInfo.busy" @click="switchTo('data')">切换回放库</button></div>
</section>
<dialog class="review" ref="review" aria-labelledby="reviewTitle" @close="selection=undefined;updateError=''">
<template v-if="selection">
<h2 id="reviewTitle">{{isLibrary?'沿用这个回放库？':'安装程序更新？'}}</h2>
<div class="reviewValue">{{isLibrary?selection.count?.toLocaleString()+' 场回放':buildLabel+' → D'+selection.version}} <small v-if="selection.size">{{fmt(selection.size)}}</small></div>
<div v-if="selection.path" class="reviewPath">{{selection.path}}</div>
<p v-else-if="appInfo.notes" class="notes">{{appInfo.notes}}</p>
<p v-if="isLibrary">重启后沿用所选回放库。首次建立独立库会合并使用同一备份目录的旧库，原有文件会保留。</p>
<p v-else>确认后校验文件并重启，保留当前回放库和旧程序。请只安装可信来源的更新包。</p>
<p v-if="appInfo.gameBusy" role="status">游戏数据正在更新，完成后即可继续。</p>
<p v-if="updateError" class="warn">{{updateError}}</p>
<div class="actions"><button autofocus :disabled="submitting" @click="review?.close()">取消</button>
<button class="primary" :disabled="appInfo.gameBusy||appInfo.busy||submitting" @click="applySelected">{{isLibrary?'沿用并重启':'安装并重启'}}</button></div>
</template></dialog>
<div v-if="updateError&&!selection" role="alert" class="versionToast" @click="updateError=''">{{updateError}}　关闭</div>
<div v-if="appInfo.busy&&!appInfo.restarting&&!review?.open&&!appInfo.checking&&!(editing&&data?.saved)" class="versionToast" role="status">{{appInfo.message}}</div>
<div v-if="appInfo.restarting" class="versionToast">{{appInfo.message}}</div>
<div v-else-if="!(editing&&data?.saved)&&!dismissed&&!appInfo.busy&&!selection&&!updateError&&appInfo.failed" class="versionToast" role="alert">{{appInfo.message}}<button @click="dismissed=true">关闭</button></div>
<div v-else-if="!editing&&!dismissed&&!selection&&!updateError&&!appInfo.busy&&appInfo.version" class="versionToast" >可更新至 D{{appInfo.version}}<button @click="switchTo('download')">查看更新</button><button @click="dismissed=true">稍后</button></div>
</main><main v-else><p>{{problem||'正在读取本机设置…'}}</p><button v-if="problem" @click="load">重试</button></main>
</template>
<style>.toast{position:fixed;bottom:34px;right:20px;z-index:30;pointer-events:none;animation:disappear .25s 1.6s forwards}@keyframes disappear{to{opacity:0}}</style>

<style scoped>
.review{padding:24px;background:#102731;border:1px solid #39616c;border-radius:12px;color:#edf7ff;width:min(470px,90vw);margin:auto;box-shadow:0 20px 64px #0009}
.review::backdrop{background:#030c14bb}
.reviewValue{font-size:24px;margin:18px 0 10px;color:#68dccc;font-weight:700}
.reviewValue small{font-size:13px;color:#aac1cc;margin-left:10px}
.reviewPath{padding:12px;background:#0a1d26;border-radius:6px;overflow-wrap:anywhere;color:#b8d4e2}
.review p,.inherit p{line-height:1.65;margin:10px 0 0}
.review .actions{margin-top:18px}
.choices{display:flex;justify-content:flex-end;flex-wrap:wrap;gap:8px}
.previous{border-color:#398d87;background:#113835}
.previous b{margin-left:8px;color:#6ee4cb}

.updates,.inherit,.versionToast{display:flex;gap:20px;align-items:center;justify-content:space-between;border:1px solid #264652;border-radius:10px;background:#102731;padding:16px 20px;margin:16px 0;color:#d7ecf3}
.updates .checkLine{display:flex;align-items:center;justify-content:space-between;gap:10px;margin-bottom:10px}.checkLine h2{margin:0}.checkLine span{font-size:14px;color:#b7d6dc}.checkLine .checkFailed{color:#ffc087}.updates progress{width:100%;height:6px;accent-color:#64dac8}
.localInstall summary{cursor:pointer;color:#9fbcc8}.localInstall .actions{justify-content:flex-start}.updates{align-items:flex-start}.updates>div{flex:1;min-width:0;overflow-wrap:anywhere}.updates h2{display:flex;gap:12px;align-items:center}.updates b{font-size:13px;color:#64dac8}.updates .actions{justify-content:flex-start;flex-wrap:wrap}.notes{white-space:pre-line;max-height:180px;overflow:auto}.versionToast{position:fixed;bottom:10px;right:24px;z-index:1000;box-shadow:0 8px 30px #0007}
</style>

<style scoped>
.notifyControls{display:grid;grid-template-columns:repeat(auto-fit,minmax(155px,1fr));gap:12px;background:#0b1f29;padding:14px;border-radius:8px;align-items:end}
.notifyControls label{display:grid;gap:6px;color:#abc6cf;font-size:13px}.notifyControls select,.notifyControls input{width:100%;min-width:0}.notifyControls p{grid-column:1/-1;color:#ffcc7d}
</style>
