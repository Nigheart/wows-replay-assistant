<script setup lang="ts">
import {computed} from 'vue'
import {Database,HardDrive,Download,CheckCircle2,AlertCircle,FolderOpen,ShieldCheck,Trash2,RefreshCw} from 'lucide-vue-next'
const props=defineProps<{audit:any,paused:boolean,packs:any,versions:{id:number,version:string,count:number}[]}>()
const emit=defineEmits<{verify:[],pack:[kind:string,id?:number]}>()
const task=computed(()=>props.packs.progress||{})
const percent=computed(()=>task.value.total?Math.floor(task.value.done*100/task.value.total):0)
const items=computed(()=>{
 const ids=new Set<number>(props.versions.map(v=>v.id))
 for(const p of props.packs.installed)ids.add(p.build)
 return [...ids].map(id=>{
  const row=props.versions.find(v=>v.id===id)
  const local=props.packs.installed.find((p:any)=>p.build===id)
  const version=row?.version||local?.version||String(id)
  const unavailable=props.packs.missing?.includes(id)?"上游缺字段表":props.packs.listed&&!props.packs.listed.includes(id)?"上游未收录":""
  return {unavailable,id,version,count:row?.count||0,local,game:props.packs.game.includes(id),old:parseInt(version,10)<12}
 }).sort((a,b)=>b.version.localeCompare(a.version,'en',{numeric:true})||b.id-a.id)
})
const need=computed(()=>items.value.filter(v=>!v.old&&!v.unavailable&&!v.game&&!v.local).reduce((n,v)=>n+v.count,0))
const size=computed(()=>props.packs.installed.reduce((n:number,p:any)=>n+(p.size||0),0))
const mb=(n:number)=>(n/1048576).toFixed(1)+' MB'
</script>
<template>
<div class="dataPage">
<section class="transfer" v-if="audit">
<div class="actionsRow"><ShieldCheck/><div>
<h2>回放备份</h2>
<p v-if="audit.running">正在核验已有文件 {{audit.checked}} / {{audit.total}}，不会重复复制。</p>
<p v-else-if="audit.total">上次核验 {{audit.checked}} 份，发现 {{audit.failed}} 份异常。缺失时自动尝试从原件补回，损坏的副本保留。</p>
<p v-else>已沿用 {{audit.reused}} 份备份。日常只处理新增或变化的回放。</p></div>
<button :disabled="paused||audit.running" @click="emit('verify')">{{paused?'已暂停扫描':audit.running?'校验中':'完整性检查'}}</button></div>
</section>
<section class="source">
<div class="intro"><Database/><div><h2>完整复盘数据</h2><p>快速战报使用内置数据。完整解析优先使用独立数据包，也能直接读取版本匹配的本机游戏。</p></div></div>
<div class="stats"><div>本机游戏可用<b>{{items.filter(v=>v.game&&!v.old).length}} 个版本</b></div><div>缺少版本数据<b :class="{amber:need}">{{need}} 场回放</b></div><div>独立包占用<b>{{mb(size)}}</b></div></div>
</section>
<section class="transfer" :class="{failed:task.failed}">
<div class="actionsRow">
<component :is="packs.busy?RefreshCw:task.failed?AlertCircle:packs.offline?HardDrive:CheckCircle2"/>
<div><h2>{{task.failed?'操作未完成':packs.busy?(task.cancelling?'正在取消':task.kind==='verify'?'校验独立包':task.kind==='import'?'导入独立包':task.total?'下载独立包':'检查版本'):packs.offline?'当前为离线模式':packs.message?'数据包状态':'启动时自动更新'}}</h2>
<p>{{task.cancelling&&packs.busy?'等待当前文件传输结束，已完成的资源会保留。':packs.message||(packs.offline?'联网下载已关闭，仍可使用本机游戏和已安装的独立包。':'启动后检查并下载最新版，旧版由你决定是否保留。')}}</p></div>
<button v-if="packs.busy&&task.kind==='download'" :disabled="task.cancelling" @click="emit('pack','cancel')">取消下载</button>
<template v-else-if="!packs.busy">
<button v-if="task.failed" class="primary" @click="emit('pack',task.kind,task.build)"><RefreshCw/>重试</button>
<button v-if="!packs.offline&&(!task.failed||task.build||task.kind!=='download')" :class="{primary:!task.failed}" @click="emit('pack','download')"><Download/>检查并下载最新版</button>
</template></div>
<div v-if="packs.busy||task.failed&&task.total" class="progress">
<div v-if="task.total"><span>{{task.version}}　已校验 {{task.done}} / {{task.total}} 个资源</span><b>{{percent}}%</b></div>
<progress max="100" :value="task.total?percent:undefined"></progress></div>
</section>
<section class="list"><div class="actionsRow"><div><h2>按游戏版本管理</h2><p>无需安装游戏即可下载。独立包来自 GitHub 的 landaire/wows-replay-data，游戏更新后仍可保留旧版。</p><p>已核对的 12.0 至 13.9 构建缺少字段表，13.10 起可尝试下载。以回放的具体构建号为准。</p></div></div>
<div class="version headings"><span>版本</span><span>关联回放</span><span>完整解析来源</span><span>独立包大小</span><span>操作</span></div>
<div class="version" v-for="v in items" :key="v.id"><b :title="'构建号 '+v.id">{{v.version}}</b><span>{{v.count}} 场</span><span :class="v.old?'':v.local||v.game?'ok':'amber'">{{v.old?'版本过于久远':v.local?'独立数据包':v.game?'本机游戏':v.unavailable||'缺少数据'}}</span><span>{{v.local?.size!=null?mb(v.local.size):'—'}}</span>
<div class="buttons"><template v-if="v.local"><button :disabled="packs.busy" @click="emit('pack','verify',v.id)"><ShieldCheck/>校验</button><button :disabled="packs.busy||packs.offline||!!v.unavailable" @click="emit('pack','download',v.id)">修复</button><button :disabled="packs.busy" @click="emit('pack','remove',v.id)" title="删除独立数据包"><Trash2/></button></template>
<button v-else-if="!v.old&&!v.unavailable" :disabled="packs.busy||packs.offline" @click="emit('pack','download',v.id)"><Download/>{{v.game?'下载独立包':'下载此版本'}}</button></div></div>
<p v-if="!items.length">导入回放后，这里会列出每场完整解析需要的版本。</p>
<div class="actionsRow local"><FolderOpen/><div><h3>已有游戏数据目录？</h3><p>选择包含 metadata.toml 和 constants.json 的目录，同级需有 common 文件夹。</p></div><button :disabled="packs.busy" @click="emit('pack','import')">从文件夹导入</button></div>
</section></div>
</template>
<style scoped>
.dataPage{max-width:1190px;margin:auto;color:#e2eef0}
.dataPage section{padding:19px 24px;background:#102630;border:1px solid #264650;border-radius:9px;margin:0 0 14px}
.dataPage h2,.dataPage h3,.dataPage p{margin:0}
h2{font-size:17px}h3{font-size:14px}.dataPage p{font-size:13px;color:#a3bdc4;margin-top:5px}
.intro,.actionsRow,.buttons{display:flex;align-items:center;gap:14px}
.intro>svg,.actionsRow>svg{width:22px;height:22px;color:#70d4c5;flex:none}
.actionsRow>div:first-of-type{flex:1}.actionsRow button,.buttons button{white-space:nowrap;display:inline-flex;align-items:center;gap:6px}
.dataPage .source{background:linear-gradient(112deg,#153a43,#0e2632)}
.stats{display:grid;grid-template-columns:repeat(3,1fr);margin:20px 0 0;color:#a3bdc4;font-size:13px}
.stats div{padding-left:20px;border-left:1px solid #335361}.stats div:first-child{padding:0;border:0}
.stats b{display:block;font-size:22px;color:#e5f7f6;margin-top:4px}
.dataPage .failed{border-color:#94583f}.failed svg,.amber,.stats .amber{color:#f0be79}.ok{color:#71d8c4}
.progress{margin-top:14px}.progress div{display:flex;justify-content:space-between}
.progress progress{width:100%;height:8px;accent-color:#61cfbd}
.version{display:grid;align-items:center;grid-template-columns:1fr 1fr 1.35fr 1fr 195px;gap:8px;padding:12px;border-bottom:1px solid #25434f;font-size:14px}
.headings{margin-top:16px;background:#173640;font-size:12px;color:#a8c2c9}.headings span:last-child{text-align:right}
.buttons{gap:6px;justify-content:flex-end}.buttons button{font-size:13px}
.local{margin-top:18px}
@media(max-width:980px){.version{grid-template-columns:1fr 1fr 1.4fr 170px}.version>:nth-child(4){display:none}.actionsRow{flex-wrap:wrap}}
</style>
