<script setup lang="ts">
import {computed,ref,watch,onMounted} from 'vue'
import {CalendarDays,Medal,UserRound,ListFilter,BellRing,Flame,Trophy,ChevronRight,ChevronUp,ChevronLeft,X,Settings2} from 'lucide-vue-next'
import {icon,tier,typeIcon,hull,num} from './game'
import ShipId from './ShipId.vue'
const props=defineProps<{rows:any[],date:string,post:Function,initial:string,externalError:string}>()
const emit=defineEmits(['open','settings','back'])
const fields={dmg:'伤害',kills:'击沉',xp:'基础经验'}
const selectedUser=ref(props.initial), mode=ref('全部模式'),metric=ref<keyof typeof fields>('dmg')
const hover=ref<any>(),shipFilter=ref<string|null>(null),showAll=ref(false),notice=ref('')
const users=computed(()=>{
 const totals=new Map<string,number>(),local=new Map<string,number>()
 for(const r of props.rows){
   const u=r.info.owner;if(!u)continue
   totals.set(u,(totals.get(u)||0)+1)
   if(r.sources)local.set(u,(local.get(u)||0)+1)
 }
 return [...totals.keys()].sort((a,b)=>(local.get(b)||0)-(local.get(a)||0)||totals.get(b)!-totals.get(a)!)
})
const user=computed(()=>users.value.includes(selectedUser.value)?selectedUser.value:users.value[0]||'')
watch(user,v=>{selectedUser.value=v;mode.value='全部模式'},{immediate:true})
let chosen=false
onMounted(async()=>{
 if(!props.initial){
  const saved=await props.post('action',{action:'dailyAccount'}).catch(()=>'')
  if(!chosen&&users.value.includes(saved))selectedUser.value=saved
 }
})
async function remember(){chosen=true;try{await props.post('action',{action:'dailyAccount',owner:selectedUser.value})}catch(e){notice.value=String(e)}}
const account=computed(()=>props.rows.filter(r=>r.info.owner===user.value&&r.info.stamp).map(r=>({...r.info,hash:r.hash,time:r.info.stamp.slice(11,16),row:r})).sort((a,b)=>a.stamp.localeCompare(b.stamp)||a.hash.localeCompare(b.hash)))
const modes=computed(()=>['全部模式',...new Set<string>(account.value.map(g=>g.mode).filter(Boolean))])
const filtered=computed(()=>account.value.filter(g=>mode.value==='全部模式'||mode.value===g.mode))
const rows=computed(()=>filtered.value.filter(g=>g.stamp.startsWith(props.date)))
const settled=(g:any)=>g.state==='战报可用'&&['胜利','失败','平局'].includes(g.result)
const result=(g:any)=>settled(g)?g.result:'未结算'
const color=(g:any)=>!settled(g)?'unknown':g.result==='胜利'?'won':g.result==='失败'?'lost':'draw'
const valid=computed(()=>rows.value.filter(settled)),missing=computed(()=>rows.value.length-valid.value.length)
const wins=computed(()=>valid.value.filter(g=>g.result==='胜利').length),draws=computed(()=>valid.value.filter(g=>g.result==='平局').length)
const losses=computed(()=>valid.value.length-wins.value-draws.value)
const baseline=computed(()=>filtered.value.filter(g=>g.stamp.slice(0,10)<props.date&&settled(g)).slice(-30))
const baselineTitle=computed(()=>baseline.value.length?'对比该记录者在所选模式下此前 '+baseline.value.length+' 场有效结算':'仅统计所选记录者，未结算对局不计入均值')
const latest=computed(()=>[...rows.value].reverse().find(settled)||[...rows.value].reverse().find(g=>g.state==='无结算')||baseline.value.at(-1))
function series(list:any[],k:string):number[]{return list.map(g=>k==='win'?Number(g.result==='胜利')*100:g[k]).filter(Number.isFinite)}
function avg(list:any[],k:string){const a=series(list,k);return a.length?a.reduce((s,v)=>s+v,0)/a.length:null}
const runs=computed(()=>{let n=0,max=0;for(const g of rows.value){n=result(g)==='胜利'?n+1:0;max=Math.max(max,n)}return [n,max]})
const streak=computed(()=>runs.value[0]),longest=computed(()=>runs.value[1])
function fmt(k:string,n:number){return k==='win'?n.toFixed(1)+'%':k==='rank'?n.toFixed(1):k==='kills'?n.toFixed(2):num(Math.round(n))}
const metrics=computed(()=>[{title:'今日场次',value:rows.value.length,img:'',diff:null,better:false},...[
 ['win','胜率','icon_stat_achievement'],['dmg','场均伤害','damage'],['kills','场均击沉','icon_stat_frag'],['xp','场均基础经验','icon_stat_exp'],['rank','场均排名','']
].map(([k,title,img])=>{
 const n=avg(valid.value,k),base=avg(baseline.value,k),delta=n==null||base==null?null:n-base
 const better=delta!=null&&(k==='rank'?delta<0:delta>0)
 const diff=delta==null?null:fmt(k,Math.abs(delta))===fmt(k,0)?'持平':(better?'↑ ':'↓ ')+(k==='win'?Math.abs(delta).toFixed(1)+' 个百分点':fmt(k,Math.abs(delta)))
 return {title,img,better,diff,value:n==null?'—':fmt(k,n)}
})])
const recent=computed(()=>rows.value.filter(g=>!shipFilter.value||g.ship?.key===shipFilter.value).slice(showAll.value?0:-5).reverse())
const shipStats=computed(()=>{
 const map=new Map<string,any[]>()
 for(const g of valid.value){const key=g.ship?.key;if(!key)continue;if(!map.has(key))map.set(key,[]);map.get(key)!.push(g)}
 return [...map.values()].map(a=>({g:a[0],count:a.length,rate:avg(a,'win')!,damage:avg(a,'dmg'),kills:avg(a,'kills')})).sort((a,b)=>b.count-a.count||(b.damage||0)-(a.damage||0))
})
const shipLabel=computed(()=>shipStats.value.find(s=>s.g.ship.key===shipFilter.value)?.g.ship.name)
const maxDmg=computed(()=>Math.max(1,...shipStats.value.map(s=>s.damage||0)))
const leaders=computed(()=>[['dmg','最高伤害','damage'],['kills','最多击沉','icon_stat_frag'],['xp','最高基础经验','icon_stat_exp']].map(([key,label,img])=>{
 const g=valid.value.filter(r=>Number.isFinite(r[key])).reduce((a,b)=>a&&a[key]>b[key]?a:b,null)
 return {key,label,img,g}
}).filter(r=>r.g))
const values=computed(()=>series(valid.value,metric.value))
const peak=computed(()=>values.value.length?num(Math.max(...values.value)):'—')
const ceiling=computed(()=>{const step={dmg:40000,kills:4,xp:400}[metric.value];return Math.max(step,Math.ceil(Math.max(0,...values.value)/step)*step)})
const average=(k:string)=>avg(valid.value,k)
const mean=computed(()=>{const v=average(metric.value);return v==null?'—':fmt(metric.value,v)})
const axis=(n:number)=>metric.value==='dmg'&&n?n*ceiling.value/40000+'万':num(n*ceiling.value/4)
const pct=(n:number|null)=>Math.min(100,Math.max(0,(n||0)*100/ceiling.value))+'%'
function choose(id:string){shipFilter.value=shipFilter.value===id?null:id;showAll.value=!!shipFilter.value}
watch([user,mode,()=>props.date],()=>{shipFilter.value=null;showAll.value=false;hover.value=null;notice.value=''})
function open(g:any){hover.value=null;emit('open',g.row)}
async function preview(){
 if(!latest.value)return
 try{await props.post('action',{action:'previewBattle',hash:latest.value.hash});notice.value='正在预览 '+latest.value.stamp.slice(0,16)+' 的对局，实际提醒仅针对新回放。'}
 catch(e){notice.value=String(e)}
}
</script>
<template><div class="todayPage">
  <header>
    <button class="backLibrary" @click="emit('back')"><ChevronLeft :size="16"/>返回回放库</button><h1>今日战绩</h1><span class="date">{{date}}</span>
    <div class="right"><label class="select"><UserRound :size="16"/><select v-model="selectedUser" @change="remember" aria-label="统计账号"><option v-if="!users.length" value="">暂无记录者</option><option v-for="u in users" :key="u">{{u}}</option></select></label>
      <label class="select"><ListFilter :size="16"/><select v-model="mode" aria-label="战斗模式"><option v-for="m in modes">{{m}}</option></select></label>
      <button class="primary" @click="preview" :disabled="!latest"><BellRing :size="16"/>预览赛后弹窗</button><button title="赛后提醒设置" @click="emit('settings')"><Settings2 :size="17"/></button>
    </div>
  </header>
  <p v-if="notice||externalError" class="noticeLine">{{externalError||notice}}</p>
  <section class="stats">
    <div v-for="(item,i) in metrics" :key="i">
      <label><img v-if="item.img" :src="icon(item.img)"><component v-else :is="i===0?CalendarDays:Medal" :size="17"/>{{item.title}}</label>
      <strong :class="{mint:i===1}">{{item.value}}</strong>
      <small v-if="i===0"><b class="mint">{{wins}} 胜</b>　<b class="red">{{losses}} 负</b><span v-if="draws"> {{draws}} 平</span><span v-if="missing">　{{missing}} 未结算</span></small>
      <small v-else-if="item.diff!=null" :title="baselineTitle">比前 {{baseline.length}} 场 <b :class="item.diff==='持平'?'':item.better?'mint':'red'">{{item.diff}}</b></small>
      <small v-else>{{valid.length?'暂无历史对照':'暂无有效结算'}}</small>
    </div>
  </section>
  <div class="upper">
    <section class="journey">
      <div class="heading"><h2>战斗历程</h2>
        <span v-if="streak>1" class="streak"><Flame :size="14"/>{{streak}} 连胜{{streak===longest?"，今日最高":""}}</span><small v-if="longest>1&&longest!==streak">最高 {{longest}} 连胜</small>
        <div class="switch right"><button v-for="(v,k) in fields" :class="{on:metric===k}" @click="metric=k">{{v}}</button></div>
      </div>
      <div class="legend"><span><b></b>胜利</span><span><b></b>失败</span><span v-if="missing"><b></b>未结算</span><span v-if="draws">平局</span><small class="right">场均 {{mean}}　/　最高 {{peak}}</small></div>
      <div class="chart" v-if="rows.length" :style="{'--count':rows.length}">
        <div v-for="n in [0,1,2,3,4]" class="rule" :style="{bottom:n*25+'%'}"><small>{{axis(n)}}</small></div>
        <div v-if="average(metric)!=null" class="mean" :style="{bottom:pct(average(metric))}"></div>
        <button class="battle" v-for="(g,i) in rows" :key="g.hash" :class="color(g)" @click="open(g)" :aria-label="g.time+(g.ship?.name||'')+result(g)" @mouseenter="hover=g" @focus="hover=g" @blur="hover=null" @mouseleave="hover=null">
          <div class="bar" :style="{height:!settled(g)?'10px':pct(g[metric])}"><img v-if="g.ship?.kind" :src="typeIcon(g.ship)" alt=""></div>
          <small v-if="i%Math.max(1,Math.ceil(rows.length/9))===0">{{g.time}}</small>
          <div class="tip" v-if="hover?.hash===g.hash" :class="{first:i<3,last:i>=3&&i>rows.length-4}">
            <b>{{tier(g.ship?.tier)}} {{g.ship?.name}}</b> <em>{{result(g)}}</em><p>{{g.time}}　{{g.map}}　{{g.mode}}</p>
            <p v-if="settled(g)">伤害 {{num(g.dmg)}}　击沉 {{num(g.kills)}}　经验 {{num(g.xp)}}</p><p v-else>缺少结算，不计入均值</p>
          </div>
        </button>
      </div>
      <p class="empty" v-else>今天暂无符合条件的对局，回放入库后会自动显示。</p>
      <div class="hint"><span>点击柱形查看战报，虚线为场均值</span><span>已结算 {{valid.length}} / {{rows.length}} 场</span></div>
    </section>
    <section class="best"><div class="heading"><h2>今日最佳</h2><Trophy class="gold right" :size="17"/></div>
      <button v-for="item in leaders" class="record" :key="item.key" @click="open(item.g)">
        <img :src="icon(item.img)" class="statIcon">
        <div><small>{{item.label}}</small><strong>{{num(item.g[item.key])}}</strong></div>
        <div class="hull"><img v-if="item.g.ship?.key" :src="hull(item.g.ship)" alt=""><span><img v-if="item.g.ship?.kind" :src="typeIcon(item.g.ship)">{{tier(item.g.ship?.tier)}} {{item.g.ship?.name}}</span></div>
        <ChevronRight :size="15"/>
      </button>
      <p class="empty" v-if="!valid.length">等待今日首场结算</p>
    </section>
  </div>
  <div class="lower">
    <section id="ships"><div class="heading"><h2>舰船表现</h2><small class="right">点舰船筛选对局</small></div>
      <table><thead><tr><th>舰船</th><th>场次</th><th>胜率</th><th>场均伤害</th><th>场均击沉</th></tr></thead>
        <tbody><tr v-for="s in shipStats" :key="s.g.ship.key" @click="choose(s.g.ship.key)" :class="{selected:shipFilter===s.g.ship.key}">
          <td><button class="plain"><ship-id :ship="s.g.ship"/></button></td><td>{{s.count}}</td><td><b :class="s.rate>=50?'mint':'red'">{{s.rate.toFixed(1)}}%</b></td>
          <td>{{s.damage==null?'—':num(Math.round(s.damage))}}<div class="meter"><b :style="{width:(s.damage||0)/maxDmg*100+'%'}"></b></div></td><td>{{s.kills?.toFixed(2)??'—'}}</td>
        </tr></tbody></table>
      <p v-if="!shipStats.length" class="empty">暂无舰船成绩</p>
    </section>
    <section id="recent"><div class="heading"><h2>{{showAll?'今日对局':'最近对局'}}</h2><button v-if="shipFilter!=null" class="pill" @click="shipFilter=null">{{shipLabel}} <X :size="12"/></button>
      <button class="right link" @click="showAll=!showAll">{{showAll?'收起':'查看全部'}}<component :is="showAll?ChevronUp:ChevronRight" :size="15"/></button></div>
      <table><thead><tr><th>时间</th><th>舰船</th><th>地图</th><th>结果</th><th>伤害</th><th>操作</th></tr></thead>
      <tbody><tr v-for="g in recent" :key="g.hash" @click="open(g)"><td><button class="plain">{{g.time}}</button></td><td><ship-id :ship="g.ship"/></td><td :title="g.map">{{g.map}}</td>
        <td><span class="outcome" :class="color(g)">{{result(g)}}</span></td><td>{{num(g.dmg)}}</td>
        <td @click.stop><div class="matchActions"><slot name="actions" :row="g.row"/></div></td></tr></tbody></table>
      <p v-if="!recent.length" class="empty">暂无对局</p>
    </section>
  </div>
  <footer class="foot"><span>统计账号　{{user}}　 /　{{mode}}</span><span>{{baselineTitle}}</span></footer>
</div></template>
<style scoped src="./today.css"></style>
