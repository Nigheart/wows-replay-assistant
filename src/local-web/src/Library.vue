<script setup lang="ts">
import {replaySearch} from './replaySearch'
import FinalFrame,{type Frame} from './FinalFrame.vue'
import {productName,buildLabel} from './product'
import {nextTick,ref,computed,watch,onMounted,onUnmounted} from 'vue'
import {Gamepad2,CalendarDays,Maximize2,Star,FolderClosed,CheckCircle2,Users,User,ChartColumnIncreasing,Play,HardDrive,ListChecks,Search,RefreshCw,ChevronRight,X,ChevronLeft,Download,FolderOpen,Pause,Trash2,Clock,RotateCcw,SlidersHorizontal,Columns3,Timer,ChevronDown,ChevronsUp,ChevronsDown,Minus,Zap,ArrowDown,ArrowUp,Ellipsis,CircleAlert,MapPin,Database,Tag,Plus,CirclePlay,ListFilter,FileText,ShieldCheck} from 'lucide-vue-next'
import {versionUnavailable,party,catalog,classes,nations,tier,num,clock,flag,hull,typeIcon,terrain,icon,modes} from './game'
import Today from './Today.vue'
import DataPage from './DataPage.vue'
import Report from './Report.vue'
const props=defineProps<{lib:any,post:Function,pref:any}>()
const emit=defineEmits(['settings','control','refresh'])
const tab=ref(0),q=ref(''),filter=ref<Record<string,string>>({}),order=ref('时间'),page=ref(0),scope=ref("全部回放"),tag=ref(""),ascending=ref(false),more=ref(false),columns=ref(false),menu=ref(false),hidden=ref<string[]>([]),start=ref(''),end=ref('')
const hash=ref(''),report=ref<any>(),playing=ref(''),checked=ref<string[]>([]),note=ref(''),tags=ref(''),err=ref(''),batch=ref('')
const trash=ref(false),uploading=ref('')
const localDay=()=>{const d=new Date();return new Date(d.getTime()-d.getTimezoneOffset()*60000).toISOString().slice(0,10)}
const today=ref(localDay()),daily=computed(()=>scope.value==='今日战绩')
const refreshDay=()=>{today.value=localDay()}
const rollover=window.setInterval(refreshDay,15000)
window.addEventListener('focus',refreshDay)
onUnmounted(()=>window.removeEventListener('focus',refreshDay))
watch(today,()=>{if(daily.value){const previousTab=tab.value;go('今日战绩');tab.value=previousTab}})
onUnmounted(()=>clearInterval(rollover))
const rows=computed<any[]>(()=>props.lib.rows.filter((r:any)=>!!r.trash===trash.value))

async function remove(items:any[]){
 if(!trash.value&&!confirm('将 '+items.length+' 场移到回收站？原件、备份、解析结果及备注都保留，可随时还原。'))return
 for(const r of items)if(!await act('trash',r,{restore:trash.value}))break
 checked.value=[];select()
}
function files(id:string){const f=document.getElementById(id) as HTMLInputElement;f.value='';f.click()}
async function upload(items:FileList|null){
 if(!items||uploading.value)return
 err.value=''
 try{let i=0;for(const f of Array.from(items)){
 uploading.value='导入 '+(++i)+' / '+items.length
 if(!/\.wowsreplay$/i.test(f.name)||f.size>128*1024*1024)throw Error('仅支持 128 MB 以内的回放文件')
 const res=await fetch('/api/replay',{method:'POST',headers:{'X-Session':document.querySelector<HTMLMetaElement>('meta[name=session]')!.content},body:f})
 if(!res.ok)throw Error(await res.text())
 }}catch(e){err.value=String(e)}finally{uploading.value='';trash.value=false;emit('refresh')}
}
const val=(r:any,k:string)=>String(({舰种:classes[r.info.ship?.kind],等级:r.info.ship?.tier,版本:r.info.version,组队:party(r.info.party),胜负:r.info.result,模式:r.info.mode,状态:r.ready?'复盘可用':r.info.state} as any)[k]??'')
const lists=computed(()=>['胜负','组队','舰种','等级','模式','版本','状态'].map(k=>({k,items:[...new Set(rows.value.map(r=>val(r,k)).filter(Boolean))].sort(k==='版本'?(a,b)=>b.localeCompare(a,'en',{numeric:true}):undefined)})))
const matches=computed(()=>replaySearch(q.value,catalog.value.ships))
const list=computed(()=>rows.value.filter(r=>{
 const a=r.info,t=a.stamp?.slice(0,10)
 return (inScope(r,scope.value)&&(!tag.value||tagsOf(r).includes(tag.value)))&&(!start.value||t>=start.value)&&(!end.value||t<=end.value)&&Object.entries(filter.value).every(([k,v])=>!v||val(r,k)===v)&&
 (!q.value.trim()||matches.value(a.ship,[r.name,r.note,r.tags,a.owner,a.map,a.ship?.nation,nations[a.ship?.nation],classes[a.ship?.kind],a.mode,...(a.mates||[]),a.build,a.version]))
}).sort((a,b)=>(ascending.value?-1:1)*(order.value==='时间'?String(b.info.stamp??'').localeCompare(a.info.stamp??''):(b.info[order.value]??-1)-(a.info[order.value]??-1))))
watch(list,items=>{page.value=Math.min(page.value,Math.max(0,Math.ceil(items.length/25)-1))})
const size=25,visible=computed(()=>list.value.slice(page.value*size,(page.value+1)*size))
watch([q,filter,order,scope,tag,start,end,ascending],()=>page.value=0,{deep:true})
const current=computed(()=>rows.value.find(r=>r.hash===hash.value))

const editingTags=ref(false)
const drafts=new Map<string,{note:string,tags:string}>()
function select(r?:any){
 const old=current.value
 if(old){
  if(note.value!==old.note||tags.value!==old.tags)drafts.set(old.hash,{note:note.value,tags:tags.value})
  else drafts.delete(old.hash)
 }
 editingTags.value=false;menu.value=false;hash.value=r?.hash||''
 const draft=drafts.get(hash.value)
 tags.value=draft?.tags??r?.tags??'';note.value=draft?.note??r?.note??''
}
function move(n:number){const i=list.value.findIndex(r=>r.hash===hash.value)+n;if(list.value[i]){page.value=Math.floor(i/size);select(list.value[i]);requestAnimationFrame(()=>document.querySelector("tr.selected")?.scrollIntoView({block:"nearest"}))}}
async function act(action:string,r?:any,extras:any={}){
 err.value=''
 try{const result=await props.post('action',{action,hash:r?.hash,...extras})
 if(action==='detail')report.value=result
 else emit('refresh')
 return true
 }catch(e){err.value=(e as Error).message;return false}
}
const save=(r:any,fav=r.fav,n=r.note,t=r.tags)=>act('save',r,{fav,note:n,tags:t})
async function mark(){for(const r of rows.value.filter(r=>checked.value.includes(r.hash))){
 if(!await save(r,r.fav,r.note,[...new Set((r.tags+' '+batch.value).trim().split(/\s+/))].join(' ')))return
}checked.value=[];batch.value='';select()}
const active=(r:any)=>r.task==='等待数据包'||r.task==='排队中'||r.task?.startsWith('解析中')
const tasks=computed(()=>(props.lib.rows as any[]).filter(r=>r.task).sort((a,b)=>Number(!!active(b))-Number(!!active(a))))
const versions=computed(()=>{
 const groups=new Map<number,{id:number,version:string,count:number}>()
 for(const {info} of library.value){
  if(!info.build)continue
  const v=groups.get(info.build)||{id:info.build,version:info.version,count:0}
  v.count++;groups.set(info.build,v)
 }
 return [...groups.values()].sort((a,b)=>b.id-a.id)
})
const packs=computed(()=>props.lib.packages)
const launching=ref('')
function canWatch(r:any){
 return !launching.value && !!packs.value.playbackBuild && packs.value.playbackBuild===r.info.build
}
function gameHint(r:any){
 if(launching.value)return '游戏正在启动'
 if(!packs.value.playbackBuild)return '未找到游戏，请选择游戏安装目录下的 replays 文件夹'
 return canWatch(r)?'在游戏中观看':'仅支持在游戏中观看当前版本的回放'
}
async function watchGame(r:any){
 if(!canWatch(r))return
 launching.value=r.hash
 if(await act('playGame',r))setTimeout(()=>{launching.value=''},4000)
 else launching.value=''
}
function pack(kind:string,id=0){
 if(kind==='remove'&&!confirm('删除 '+(packs.value.installed.find((p:any)=>p.build===id)?.version||id)+' 的独立数据包？库中有 '+rows.value.filter(r=>r.info.build===id).length+' 场关联回放。原档和已有复盘会保留。'))return
 act('packages',null,{kind,build:id})
}
const exporting=ref(false),deskReady=ref(false)
watch(playing,()=>{deskReady.value=false})
async function download(r:any){
 if(exporting.value)return
 exporting.value=true;err.value=''
 try{
 const read=async(kind:string)=>{
 const res=await fetch('/api/result',{method:'POST',headers:{'Content-Type':'application/json','X-Session':document.querySelector<HTMLMetaElement>('meta[name=session]')!.content},body:JSON.stringify({kind,hash:r.hash})})
 if(!res.ok)throw Error(await res.text())
 return res.blob()
 }
 const output=await read("original")
 const a=document.createElement('a');a.href=URL.createObjectURL(output);a.download=r.hash.slice(0,14)+'.wowsreplay';a.click();setTimeout(()=>URL.revokeObjectURL(a.href),60000)
 }catch(e){err.value=String(e);select()}finally{exporting.value=false}
}
function tooOld(r:any){return r.info.state==='版本过于久远'||parseInt(r.info.version,10)<12}
const eligible=computed(()=>rows.value.filter(r=>checked.value.includes(r.hash)&&!active(r)&&!r.ready&&!blocked(r)))
const promptBox=ref<HTMLDialogElement>(),pending=ref<any[]>([]),batchFull=ref(false)
function source(r:any){
 const id=r.info.build,p=packs.value
 const installed=p.installed.some((v:any)=>v.build===id),game=p.game.includes(id)
 const reason=!id?'未识别版本':versionUnavailable(p,id)||(p.offline?'离线缺包':'')
 return {installed,game,reason}
}
function blocked(r:any){
 if(tooOld(r))return '版本过于久远'
 if(active(r))return ''
 const x=source(r)
 return x.installed||x.game?'':x.reason
}
const needed=computed(()=>pending.value.filter(r=>!source(r).installed&&!source(r).reason))
const localOnly=computed(()=>needed.value.every(r=>source(r).game))
function queue(row?:any){
 batchFull.value=!row
 pending.value=row?[row]:[...eligible.value]
 if(needed.value.length)nextTick(()=>promptBox.value?.showModal())
 else submitFull(false)
}
async function submitFull(download:boolean){
 const entries=pending.value
 promptBox.value?.close()
 pending.value=[]
 for(const r of entries){
  const x=source(r)
  if(blocked(r)||active(r)||(!download&&!x.installed&&!x.game))continue
  if(!await act('full',r,{download:download&&!x.installed&&!x.reason}))return
 }
 if(batchFull.value){checked.value=[];tab.value=1;select()}
}
function downloadPercent(r:any){
 const t=packs.value.progress
 if(r.task==='等待数据包'&&packs.value.busy&&t?.build===r.info.build&&t.total)return Math.floor(t.done*100/t.total)
}
function back(e:MessageEvent){if(e.origin!==location.origin||e.source!==document.querySelector<HTMLIFrameElement>('.work iframe')?.contentWindow)return;if(e.data==='desk-ready')deskReady.value=true;if(e.data==='desk-back')playing.value=''}
function keys(e:KeyboardEvent){if(chart.value?.open||promptBox.value?.open)return;if(!document.querySelector(".work")?.getClientRects().length)return;if(['INPUT','TEXTAREA','SELECT'].includes((e.target as HTMLElement)?.tagName))return
 if(e.key==='Escape'){if(more.value||columns.value||menu.value){more.value=columns.value=menu.value=false;return}if(playing.value)playing.value='';else if(report.value)report.value=null;else if(tab.value||trash.value||daily.value)returnToLibrary();else select()}
 else if(!daily.value&&!tab.value&&current.value&&!report.value&&['ArrowDown','ArrowUp'].includes(e.key)){e.preventDefault();move(e.key==='ArrowDown'?1:-1)}}
onMounted(()=>{window.addEventListener('message',back);window.addEventListener('keydown',keys)})
onUnmounted(()=>{window.removeEventListener('message',back);window.removeEventListener('keydown',keys)})

const scopes=['全部回放','最近战斗','我的收藏','已完整解析','待处理','今日战绩']
const colors=['#53dfc5','#ab95f1','#ffa868','#84baf8']
const recentCutoff=Date.now()-7*86400000
const tagsOf=(r:any):string[]=>[...new Set<string>(r.tags.trim().split(/[，,\s]+/).filter(Boolean))]
function inScope(r:any,s:string){
 if(s==='今日战绩')return r.info.stamp?.slice(0,10)===today.value
 if(s==='最近战斗')return Date.parse(r.info.stamp?.replace(' ','T'))>=recentCutoff
 if(s==='我的收藏')return r.fav
 if(s==='已完整解析')return r.ready
 if(s==='待处理')return r.lost||(!r.ready&&r.task&&r.task!=='已取消')||['解析异常','无法读取','无结算','待适配'].includes(r.info.state)
 return true
}
const library=computed<any[]>(()=>props.lib.rows.filter((r:any)=>!r.trash))
const counts=computed(()=>scopes.map(s=>library.value.filter(r=>inScope(r,s)).length))
const tagList=computed(()=>{
 const entries=new Map<string,number>()
 for(const r of library.value)for(const v of tagsOf(r))entries.set(v,(entries.get(v)||0)+1)
 return [...entries].sort((a,b)=>b[1]-a[1])
})
const activeCount=computed(()=>tasks.value.filter(active).length)
const backupBytes=computed(()=>library.value.reduce((n,r)=>n+(r.backup?r.bytes:0),0))
const backupN=computed(()=>library.value.filter(r=>r.backup).length)
const title=computed(()=>tab.value===1?'任务中心':tab.value===2?'数据管理':trash.value?'回收站':tag.value||scope.value)
const metrics=computed(()=>{
 const data=list.value.map(r=>r.info)
 return ['总数','result','dmg','kills','xp'].map((k,i)=>{
  const valid=data.filter(a=>i===0||a[k]!=null)
  const value=(a:any)=>i===1?Number(a.result==='胜利')*100:a[k]
  const mean=valid.reduce((sum,a)=>sum+value(a),0)/valid.length
  const days=new Map<string,number[]>()
  if(i)for(const a of valid){if(!a.stamp)continue;const day=a.stamp.slice(0,10);if(!days.has(day))days.set(day,[]);days.get(day)!.push(value(a))}
  const avgs=[...days].sort().slice(-12).map(([,v])=>v.reduce((a,b)=>a+b,0)/v.length)
  const low=Math.min(...avgs),span=Math.max(...avgs)-low
  const points=avgs.length>1?avgs.map((v,j)=>(2+80*j/(avgs.length-1))+','+(span?30-25*(v-low)/span:17)).join(' '):''
  return {name:['回放总数','胜率','场均伤害','场均击沉','场均基础经验'][i],n:!i?num(data.length):!valid.length?'—':i===1?mean.toFixed(1)+'%':i===3?mean.toFixed(2):num(Math.round(mean)),sub:i?'有效 '+num(valid.length)+' 场':daily.value?'未结算 '+num(data.filter(a=>a.result==null).length)+' 场':'已备份 '+num(list.value.filter(r=>r.backup).length)+' 场',points,color:['#86bcf9','#55e1c8','#72bafa','#ffb265','#bb9afa'][i],img:['','icon_stat_achievement','damage','icon_stat_frag','icon_stat_exp'][i]}
 })
})
const chart=ref<HTMLDialogElement>()
const loadedMap=ref('')
const frame=ref<Frame>()
watch(()=>current.value?.ready && terrain(details.value) ? current.value.hash : '',(key,_,cleanup)=>{
 frame.value=undefined
 if(!key)return
 let active=true
 const timer=setTimeout(async()=>{
  try{
   const result:Frame=await props.post('result',{hash:key,kind:'preview'})
   if(active&&(result.paths.some(path=>path.length)||result.kills.length))frame.value=result
  }catch{ /* 旧解析缺少坐标时保留地形 */ }
 },140)
 cleanup(()=>{active=false;clearTimeout(timer)})
},{immediate:true})
const fullMap=ref({src:'',name:'',mode:''})
function openChart(){
 const info=details.value
 if(!info||!loadedMap.value||loadedMap.value!==terrain(info))return
 fullMap.value={src:loadedMap.value,name:info.map||'完整海图',mode:info.mode}
 chart.value?.showModal()
}
const details=computed(()=>current.value?.info)
const maxDamage=computed(()=>list.value.reduce((v,r)=>Math.max(v,r.info.dmg||0),1))
const pages=computed(()=>Math.max(1,Math.ceil(list.value.length/size)))
const numbers=computed(()=>Array.from({length:Math.min(5,pages.value)},(_,i)=>i+Math.max(0,Math.min(page.value-2,pages.value-5))))
const pageSelected=computed(()=>visible.value.length>0&&visible.value.every(r=>checked.value.includes(r.hash)))
function toggleAll(){checked.value=pageSelected.value?checked.value.filter(h=>!visible.value.some(r=>r.hash===h)):[...new Set([...checked.value,...visible.value.map(r=>r.hash)])]}
function reset(){filter.value={};q.value='';start.value=end.value='';order.value='时间';ascending.value=false;more.value=columns.value=false}
function go(s='全部回放',t='',index=0){
 if(index){tab.value=index;return}
 if(s!=='今日战绩')initialUser.value=''
 tab.value=index;scope.value=s;tag.value=t;trash.value=s==='回收站';reset();page.value=0;checked.value=[];select()
 if(!index&&!daily.value&&innerWidth>1220)select(visible.value[0])
}
function returnToLibrary(){if(tab.value)tab.value=0;else go()}
function sortBy(k:string){ascending.value=order.value===k?!ascending.value:false;order.value=k}
function state(r:any){if(!r.ready&&blocked(r))return blocked(r);if(r.task?.startsWith("数据包下载失败"))return "下载失败";if(active(r))return r.task.replace('解析中','解析中 ');if(r.task&&r.task!=='已完成'&&r.task!=='已取消')return '解析失败';if(r.ready)return '已解析';return !r.info.state?'读取中':r.info.state==='战报可用'?'未解析':r.info.state}
const available=['地图','组队','击沉','基础经验','解析状态']
const shown=(s:string)=>!hidden.value.includes(s)
const mainFilters=['模式','舰种','胜负','组队']
const filtersOn=computed(()=>!!(start.value||end.value||Object.keys(filter.value).some(k=>filter.value[k]&&!mainFilters.includes(k))))
const status=computed(()=>props.lib.paused?'已暂停扫描与备份':!props.pref.source?'尚未选择回放目录':props.lib.audit?.running?'正在校验已有备份':props.lib.progress.scanning?'正在增量入库':props.pref.mode==='off'?'仅索引，备份已关':'正在监听')
const notes=ref<HTMLInputElement>()
function focusTags(){if(!current.value)select(visible.value[0]);editingTags.value=true;requestAnimationFrame(()=>notes.value?.focus())}
watch(page,()=>requestAnimationFrame(()=>{if(grid.value)grid.value.scrollTop=0}))
const grid=ref<HTMLElement>()
let first=true
watch(visible,v=>{
 if(v.length&&first){first=false;if(innerWidth>1220)select(v[0])}
 else if(current.value&&!v.some(r=>r.hash===hash.value))select(innerWidth>1220?v[0]:null)
},{immediate:true})
watch([page,order,ascending,q,filter],()=>{if(grid.value)grid.value.scrollTop=0},{deep:true})
onMounted(async()=>{try{catalog.value=await props.post('action',{action:'catalog'})}catch(e){err.value=String(e)}})

const initialUser=ref('')
function openDaily(r:any){
 if(r.info.state==='战报可用')return act('detail',r)
 go();select(r)
}
function followLink(){
 const match=location.hash.match(/^#(today|report)\/([a-f0-9]{64})$/)
 if(!match)return
 const row=library.value.find(r=>r.hash===match[2])
 initialUser.value=row?.info.owner||''
 go('今日战绩')
 if(!row)err.value='这场战斗已不在回放库中'
 else if(match[1]==='report')openDaily(row)
 history.replaceState(null,'',location.pathname)
}
onMounted(()=>{followLink();window.addEventListener('hashchange',followLink)})
onUnmounted(()=>window.removeEventListener('hashchange',followLink))
</script>

<template>
<div class="work" @dragover.prevent @drop.prevent="upload($event.dataTransfer?.files||null)" @click="menu=more=columns=false">
<nav>
<div class="logo"><img src="/brand.svg" alt=""><b>{{productName}}<small>本地版 <span>{{buildLabel}}</span></small></b></div>
<div class="navgroup">回放库</div>
<button v-for="(s,i) in scopes" :key="s" :title="i===1?'最近七天':i===4?'排队、进行中或需关注的记录':s" :class="{chosen:!tab&&!tag&&scope===s}" @click="go(s)">
<component :is="[FolderClosed,Clock,Star,CirclePlay,ListFilter,CalendarDays][i]"/>{{s}}<small>{{counts[i]}}</small></button>
<div class="navgroup tags">我的标签<button title="给选中回放添加标签" @click="go();focusTags()" :disabled="!rows.length"><Plus/></button></div>
<div class="taglist"><button v-for="([name,n],i) in tagList" :key="name" :class="{chosen:tag===name&&!tab}" @click="go('全部回放',name)"><i :style="{background:colors[i%4]}"></i><span>{{name}}</span><small>{{n}}</small></button>
<small v-if="!tagList.length">在对局详情里添加标签</small></div>
<div class="bottom"><button :class="{chosen:tab===1}" @click="go('', '',1)"><ListChecks/>任务中心<small v-if="activeCount">{{activeCount}}</small></button>
<button :class="{chosen:tab===2}" @click="go('','',2)"><Database/>数据管理</button>
<button :class="{chosen:trash}" @click="go(trash?'全部回放':'回收站')"><Trash2/>{{trash?'返回库':'回收站'}}<small>{{lib.rows.length-library.length}}</small></button>
<button @click="emit('settings')" aria-label="回放设置"><img :src="icon('button_settings')" alt="">设置</button></div>
<div class="storage"><div>回放备份 <small>{{(backupBytes/1073741824).toFixed(2)}} GB</small></div>
<progress :value="backupN" :max="library.length||1"></progress><small>{{backupN}} / {{library.length}} 场已备份</small></div>
</nav>
<Today v-if="daily" :external-error="err" v-show="!tab" :rows="library" :date="today" :post="post" :initial="initialUser" @open="openDaily" @settings="emit('settings')" @back="go()">
  <template #actions="{row:r}">
    <button :title="r.fav?'取消收藏':'收藏'" :aria-pressed="r.fav" @click="save(r,!r.fav)"><Star :fill="r.fav?'currentColor':'none'"/></button>
    <button :title="r.info.state==='战报可用'?'快速战报':r.info.state" :disabled="r.info.state!=='战报可用'" @click="openDaily(r)"><ChartColumnIncreasing/></button>
    <button title="导出回放原档" :disabled="exporting" @click="download(r)"><Download/></button>
    <button class="gameWatch" :title="gameHint(r)" aria-label="在游戏中观看" :disabled="!canWatch(r)" @click.stop="watchGame(r)"><Gamepad2/></button>
    <button v-if="r.ready" class="replay" title="查看复盘" @click="playing=r.hash"><Play fill="currentColor"/>复盘</button>
    <button v-else-if="active(r)" class="progressAction" :title="r.task+'，查看任务'" @click="tab=1"><Clock/>{{downloadPercent(r)!=null?downloadPercent(r)+'%':r.task==='等待数据包'?'等数据包':r.task.replace('解析中','')||'解析中'}}</button>
    <button v-else :title="blocked(r)||r.task||'完整解析'" :disabled="!!blocked(r)" @click="queue(r)"><Zap/>{{blocked(r)?'不可用':r.task?'重试':'解析'}}</button>
  </template>
</Today>
<div v-show="!daily||tab" class="workspace">
<div class="top bar"><button v-if="tab||trash||tag||scope!=='全部回放'" @click="returnToLibrary"><ChevronLeft/>{{daily?'返回今日战绩':'返回回放库'}}</button><h1>{{title}}</h1>
<input id="replays" type="file" hidden multiple accept=".wowsreplay" @change="upload(($event.target as HTMLInputElement).files)">

<template v-if="!tab"><small class="push light" :class="{muted:lib.paused||!pref.source}" :title="pref.source">{{status}}</small>
<button v-if="pref.source" class="ghost" @click="emit('control',lib.paused?'resume':'pause')" :title="lib.paused?'恢复':'暂停'" :aria-label="lib.paused?'恢复':'暂停'"><component :is="lib.paused?Play:Pause"/></button>

<button v-if="!pref.source" @click="emit('settings')">选择回放目录</button>
<button class="primary" @click="files('replays')" title="也可以拖入回放文件"><Download/>{{uploading||'导入回放'}}</button></template><small v-else class="push">{{tab===1?'进行中或等待解析 '+activeCount+' 场':'独立数据包 '+packs.installed.length+' 个'}}</small></div>
<div class="warn" v-if="err" @click="err=''">{{err}}</div>
<div class="warn" v-if="lib.progress.failed"><button v-if="!lib.paused" @click="emit('control','retry')"><RefreshCw/>重新扫描</button> 有 {{lib.progress.failed}} 项异常，将自动重试。{{lib.progress.errors.join('，')}}</div>
<template v-if="!tab">
<div class="meters"><div class="meter" v-for="(m,i) in metrics" :key="m.name" :style="{'--accent':m.color}">
<span><img v-if="m.img" :src="icon(m.img)" alt=""><FolderClosed v-else/>{{m.name}}</span><strong>{{m.n}}</strong><small>{{m.sub}}</small>
<svg v-if="!daily&&m.points" class="spark" viewBox="0 0 84 36"><title>最近有战斗记录的日期，按日统计</title><defs><linearGradient :id="'line'+i" x1="0" y1="0" x2="0" y2="1"><stop :stop-color="m.color" stop-opacity=".28"/><stop offset="1" :stop-color="m.color" stop-opacity="0"/></linearGradient></defs><polygon :points="'2,36 '+m.points+' 82,36'" :fill="'url(#line'+i+')'"/><polyline :points="m.points" :stroke="m.color" stroke-width="1.6" fill="none"/></svg></div></div>
<div class="split" :class="{opened:current}">
<div class="center">
<div class="tools bar">
<label><Search/><input type="search" v-model="q" aria-label="搜索回放" placeholder="舰名、别称、地图、玩家…" title="支持中英文舰名、别称和备注，可用空格组合搜索，如 让巴尔 排位战" @keydown.esc="q=''"></label>
<select v-for="k in mainFilters" :key="k" v-model="filter[k]" :aria-label="k"><option :value="undefined">全部{{k==='胜负'?'结果':k}}</option><option v-for="v in lists.find(s=>s.k===k)?.items" :key="v">{{v}}</option></select>
<button :class="{chosen:more||filtersOn}" @click.stop="more=!more;columns=false"><SlidersHorizontal/>更多筛选</button>
<button class="ghost" @click="reset" title="重置" aria-label="重置"><RotateCcw/></button>
<button class="ghost" @click.stop="columns=!columns;more=false" title="显示列"><Columns3/></button>
<div class="popover" v-if="more" @click.stop>
<select v-for="k in ['版本','等级','状态']" :key="k" v-model="filter[k]" :aria-label="k"><option :value="undefined">全部{{k}}</option><option v-for="v in lists.find(s=>s.k===k)?.items" :key="v">{{v}}</option></select>
<div v-if="!daily"><input type="date" v-model="start"> 至 <input type="date" v-model="end"></div><button @click="reset">清除</button><button class="primary" @click="more=false">查看 {{list.length}} 场</button></div>
<div class="popover cols" v-if="columns" @click.stop><label v-for="k in available" :key="k"><input type="checkbox" :checked="shown(k)" @change="hidden=shown(k)?[...hidden,k]:hidden.filter(x=>x!==k)">{{k}}</label></div>
</div>
<div class="bar multi" v-if="checked.length">已选 {{checked.length}} 场<button @click="remove(rows.filter(r=>checked.includes(r.hash)))">{{trash?'还原':'移到回收站'}}</button><button v-if="!trash" :disabled="!eligible.length" @click="queue()">批量解析</button><input v-model="batch" placeholder="标签用空格分隔"><button @click="mark" :disabled="!batch.trim()">追加标签</button><button @click="checked=[]">取消</button></div>
<div class="tablebox"><div class="grid" ref="grid"><table><thead><tr>
<th class="check"><input type="checkbox" :checked="pageSelected" aria-label="选择本页" @change="toggleAll"></th>
<th class="time" @click="sortBy('时间')" :class="{mint:order==='时间'}">时间<component v-if="order==='时间'" :is="ascending?ArrowUp:ArrowDown"/></th>
<th class="ship">舰船</th><th v-if="shown('地图')" class="map">地图</th><th class="result">结果</th><th class="crew" v-if="shown('组队')">组队</th>
<th v-for="[k,name] in [['dmg','伤害'],['kills','击沉'],['xp','基础经验']].filter(([,n])=>shown(n))" :key="k" :class="[k,{mint:order===k}]" @click="sortBy(k)">{{name}}<component v-if="order===k" :is="ascending?ArrowUp:ArrowDown"/></th>
<th v-if="shown('解析状态')" class="phase">解析状态</th><th class="ops">操作</th></tr></thead>
<tbody><tr v-for="r in visible" :key="r.hash" @click="select(r)" :class="{selected:hash===r.hash}" @dblclick="r.info.state==='战报可用'&&act('detail',r)">
<td><input type="checkbox" v-model="checked" :value="r.hash" @click.stop><button title="收藏" :class="{gold:r.fav}" @click.stop="save(r,!r.fav)"><img :src="icon(r.fav?'star_24':'star_24_non')" alt=""></button></td>
<td><b>{{r.info.stamp?.slice(11,16)||'—'}}</b><small :title="r.info.stamp">{{r.info.stamp?.slice(0,10)||'—'}}</small></td>
<td class="ship" :title="r.info.ship?.name||r.name"><b><img v-if="r.info.ship?.nation" class="flag" :src="flag(r.info.ship)" :title="nations[r.info.ship.nation]" alt="">{{r.info.ship?.name||r.name}}</b><small v-if="r.info.ship?.kind"><img class="type" :src="typeIcon(r.info.ship)" alt=""><span class="grade">{{tier(r.info.ship.tier)}}</span> {{val(r,'舰种')}}</small></td>
<td class="map" v-if="shown('地图')" :title="r.info.map">{{r.info.map||'—'}}<small><img v-if="modes[r.info.mode]" :src="icon(modes[r.info.mode]+'_tiny')" alt="">{{r.info.mode}}</small></td>
<td class="result"><span class="outcome" :class="r.info.result"><component :is="r.info.result==='胜利'?ChevronsUp:r.info.result==='失败'?ChevronsDown:Minus"/>{{r.info.result||'未知'}}</span></td>
<td class="crew" v-if="shown('组队')" :title="r.info.party===1?'单人':r.info.mates?.join('、')">{{party(r.info.party)}}</td>
<td class="dmg"><b>{{num(r.info.dmg)}}</b><div class="damage" v-if="r.info.dmg!=null"><span :style="{width:r.info.dmg*100/maxDamage+'%'}"></span></div></td>
<td v-if="shown('击沉')" class="kills" :class="{gold:r.info.kills>=3}"><img :src="icon('icon_stat_frag')" alt="">{{num(r.info.kills)}}</td>
<td v-if="shown('基础经验')" class="xp"><b>{{num(r.info.xp)}}</b><small v-if="r.info.rank" :class="{gold:r.info.rank<=3}"><img :src="icon('icon_stat_achievement')" alt="">第 {{r.info.rank}} 名</small></td>
<td v-if="shown('解析状态')" :title="(!r.ready&&blocked(r))||r.task||r.info.reason||r.info.state"><span v-if="!r.ready&&blocked(r)" class="phase" style="white-space:normal;margin-inline:-3px;text-wrap:balance">{{blocked(r)}}</span><span v-else class="phase" :class="{mint:r.ready,bad:state(r)==='解析失败'}"><component :is="r.ready?CheckCircle2:state(r)==='解析失败'?CircleAlert:Clock"/>{{state(r)}}</span></td>
<td class="ops"><button title="快速战报" :disabled="r.info.state!=='战报可用'" @click.stop="act('detail',r)"><ChartColumnIncreasing/></button>
<button v-if="r.ready" title="查看复盘" class="play" @click.stop="playing=r.hash"><Play fill="currentColor"/></button><button v-else :disabled="!!blocked(r)" :title="blocked(r)|| (active(r)?'查看任务':'完整解析')" @click.stop="active(r)?tab=1:queue(r)"><component :is="active(r)?Clock:Zap"/></button><button class="gameWatch" :title="gameHint(r)" aria-label="在游戏中观看" :disabled="!canWatch(r)" @click.stop="watchGame(r)"><Gamepad2/></button></td></tr></tbody></table>
<div class="empty" v-if="!list.length"><h2>{{daily&&!counts[5]?'今天还没有战斗':rows.length?'没有匹配的对局':'这里还没有回放'}}</h2><p>{{daily&&!counts[5]?'按本地开战时间统计，新回放会自动出现在这里。':rows.length?'试试其他筛选条件。':'选择游戏的回放目录，或将回放文件拖到这里。'}}</p><button @click="rows.length?go():files('replays')">{{rows.length?'显示全部回放':'选择回放文件'}}</button></div>
</div>
<div class="paging bar"><small>{{list.length?page*size+1:0}}–{{Math.min((page+1)*size,list.length)}} / 共 {{list.length}} 场</small><div class="bar"><button :disabled="!page" @click="page--"><ChevronLeft/></button><button v-for="i in numbers" :key="i" :class="{chosen:page===i}" @click="page=i">{{i+1}}</button><button :disabled="page+1>=pages" @click="page++"><ChevronRight/></button></div><small>每页 25 场</small></div>
</div></div>
<aside v-if="current">
<div class="detail">
<div class="bar heading"><img v-if="details.ship?.kind" class="type" :src="typeIcon(details.ship)" alt=""><h2>{{details.ship?.name||'回放详情'}}</h2>
<button title="收藏本场" :class="{gold:current.fav}" @click="save(current,!current.fav)"><img :src="icon(current.fav?'star_24':'star_24_non')" alt=""></button>
<button class="push" title="更多操作" @click.stop="menu=!menu"><Ellipsis/></button><button title="关闭详情" @click="select()"><X/></button></div>
<div v-if="menu" class="popover cols"><button @click="act('retry',current)">重新生成摘要</button><button v-if="current.ready" :disabled="!!active(current)||!!blocked(current)" @click="queue(current)">重新解析</button>
<button :disabled="exporting" @click="download(current)">导出原档</button><button @click="remove([current])">{{trash?'还原回放':'移到回收站'}}</button></div>
<small v-if="details.ship"><span class="grade">{{tier(details.ship.tier)}}</span>　{{nations[details.ship.nation]}}　{{classes[details.ship.kind]}}</small>
<div class="terrain"><img v-if="terrain(details)" :key="terrain(details)" :src="terrain(details)" alt="" @load="loadedMap=terrain(details)" @error="loadedMap='';($event.target as HTMLImageElement).hidden=true"><FinalFrame v-if="frame" :frame="frame"/><div><b><MapPin/> {{details.map||'地图未知'}}</b><span>{{details.mode}}</span></div>
<button v-if="loadedMap&&loadedMap===terrain(details)" class="openChart" @click="openChart" title="查看完整海图" aria-label="查看完整海图"><Maximize2/></button></div>
<div class="bar summary"><b :class="details.result">{{details.result||'暂无结算'}}</b><small class="push">{{details.stamp?.slice(0,16)}}</small></div>
<p v-if="details.dmg==null&&details.xp==null&&!details.reason">暂无结算数据，可在下方添加标签和备注。</p><div v-else-if="details.dmg!=null||details.xp!=null" class="scores"><div v-for="[label,n] in [['造成伤害',num(details.dmg)],['击沉',num(details.kills)],['基础经验',num(details.xp)],['队内排名',details.rank?details.rank+' / '+details.teamSize:'—']]" :key="label"><small>{{label}}</small><strong>{{n}}</strong></div></div>
<div class="factsheet"><div>记录者<span>{{details.owner||'—'}}</span></div>
<div>组队<span>{{party(details.party) + (details.mates?.length?'　'+details.mates.join('、'):'')}}</span></div>
<div>时长 / 版本<span>{{clock(details.duration)}}　{{details.version||'—'}}</span></div>
<div>备份 / 解析<span>{{current.backup?'已备份':current.lost?'副本异常':'未备份'}}　<b :class="{mint:current.ready}">{{state(current)}}</b></span></div></div>
<p v-if="details.reason||state(current)==='解析失败'">{{details.reason||current.task}}</p>
<div class="bar chips"><button v-for="(t,i) in tagsOf(current)" :key="t" @click="go('全部回放',t)" :style="{color:colors[i%4]}">{{t}}</button>
<button title="编辑标签" @click="editingTags?editingTags=false:focusTags()"><Plus/>{{current.tags?'':'标签'}}</button></div>
<input ref="notes" v-if="editingTags" placeholder="标签用空格分隔" v-model="tags" maxlength="300">
<label><textarea aria-label="备注" rows="2" placeholder="备注　写下值得复盘的时刻…" maxlength="2000" v-model="note"></textarea></label>
<button v-if="note!==current.note||tags!==current.tags" @click="save(current,current.fav,note,tags).then(ok=>{if(ok)editingTags=false})">保存备注</button>
</div>
<div class="detailActions"><button :disabled="details.state!=='战报可用'" @click="act('detail',current)"><FileText/>查看战报</button>
<button class="primary" v-if="current.ready" @click="playing=hash"><CirclePlay/>战术复盘</button>
<button v-else-if="blocked(current)" disabled>{{blocked(current)}}</button><button v-else class="primary" @click="active(current)?tab=1:queue(current)"><Zap/>{{active(current)?'查看任务':'完整解析'}}</button>
<button class="gameWatch" :title="gameHint(current)" :disabled="!canWatch(current)" @click="watchGame(current)"><Gamepad2/>{{launching===current.hash?'正在启动游戏…':'在游戏中观看'}}</button></div></aside>
</div>
<div class="foot bar"><ShieldCheck/>{{pref.mode==='off'?'自动备份已关闭':'自动备份已开启'}}<span v-if="lib.progress.scanning||lib.progress.waiting">已处理 {{lib.progress.done}} / {{lib.progress.total}}　等待稳定 {{lib.progress.waiting}}</span><span v-if="pref.source&&!lib.progress.scanning">{{details?.version?'游戏版本 '+details.version:''}}</span><span class="push">{{exporting?'正在准备导出…':'↑ ↓ 切换对局　双击查看战报'}}</span></div>
</template>
<div v-else class="pane">
<section v-if="tab===1"><div class="bar"><h2>完整解析队列</h2><button class="push" @click="act('pause',null,{paused:!lib.stopped})">{{lib.stopped?'恢复解析':'暂停新解析'}}</button></div>
<p>{{pref.summary?'快速摘要自动处理。':'自动摘要已关闭，可在详情中手动生成。'}}暂停后，正在解析的对局会继续，扫描和备份独立运行。</p>
<p v-if="!tasks.length">暂无任务。在回放库中点击闪电图标即可生成战术复盘。</p>
<div class="job" v-for="r in tasks" :key="r.hash"><img v-if="r.info.ship?.kind" :src="typeIcon(r.info.ship)" alt=""><div><b><span class="grade">{{tier(r.info.ship?.tier)}}</span> {{r.info.ship?.name}}　{{r.info.map}}</b><small>{{r.info.stamp}}　{{r.info.mode}}　{{r.info.version}}</small></div>
<div><span>{{r.info.result}}　伤害 {{num(r.info.dmg)}}</span><small>{{r.info.owner}}　击沉 {{num(r.info.kills)}}　基础经验 {{num(r.info.xp)}}</small></div>
<div>{{downloadPercent(r)!=null?'下载中 '+downloadPercent(r)+'%':r.task}}<progress v-if="active(r)" max="100" :value="r.task.includes('%')?parseInt(r.task.slice(3)):downloadPercent(r)"></progress></div>
<button v-if="active(r)" @click="act('cancel',r)">取消</button><button v-else-if="r.ready" @click="playing=r.hash"><Play/>查看复盘</button><button v-else :disabled="!!blocked(r)" @click="queue(r)">重试</button></div></section>
<DataPage v-if="tab===2" :audit="lib.audit" :paused="lib.paused" @verify="emit('control','verify')" :packs="packs" :versions="versions" @pack="pack"/>
</div></div>
<dialog ref="chart" class="fullChart" aria-labelledby="chartName" @click.self="chart?.close()" @close="fullMap.src=''">
<div class="chartTitle bar"><MapPin/><h2 id="chartName">{{fullMap.name}}</h2><small>{{fullMap.mode}}</small>
<button class="push" aria-label="关闭海图" title="关闭海图 (Esc)" @click="chart?.close()"><X/></button></div>
<div v-if="fullMap.src" class="chartGrid">
<img :src="fullMap.src" :alt="fullMap.name+'完整地形'">
<svg viewBox="-30 -30 1040 1040" aria-hidden="true">
<path v-for="i in 9" :key="i" :d="'M'+i*100+' 0v1000 M0 '+i*100+'h1000'" stroke="#c5ebff" stroke-opacity=".28" stroke-width="1.5"/>
<g v-for="(letter,i) in 'ABCDEFGHIJ'" :key="letter" fill="#b3dce5" text-anchor="middle" font-size="18">
<text :x="50+i*100" y="-8">{{letter}}</text><text x="-16" :y="56+i*100">{{i+1}}</text></g>
</svg><FinalFrame v-if="frame" :frame="frame" large/></div>
</dialog>
<dialog v-if="pending.length" ref="promptBox" class="downloadAsk" aria-labelledby="askTitle" @cancel="pending=[]">
<h2 id="askTitle">下载数据包并继续解析？</h2>
<p>缺少 {{[...new Set(needed.map(r=>r.info.version))].join('、')}} 的独立数据包。确认后按构建号下载，校验通过后自动继续完整解析。</p>
<p v-if="localOnly">已找到匹配的游戏文件，也可以直接在本机解析。</p>
<div class="bar"><button @click="pending=[]">取消</button><button v-if="localOnly" @click="submitFull(false)">使用本机游戏</button><button class="primary push" @click="submitFull(true)"><Download/>下载并解析</button></div>
</dialog>
<Report v-if="report" :d="report" @back="report=null"/>
<iframe v-if="playing" :src="(daily?'/desk?from=today#':'/desk#')+playing" title="战术复盘"/><button class="exit" v-if="playing&&!deskReady" @click="playing=''">退出复盘</button>
</div></template>

<style scoped src="./library.css"></style>
